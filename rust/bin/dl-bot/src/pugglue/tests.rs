use std::collections::VecDeque;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{TimeZone, Utc};
use serde_json::{json, Map, Value};

use super::api::{AnchorWrite, ApiError, PugClient, SyncSnapshot, Tournament};
use super::handler::{parse_start, preset_menu_reply, PugHandler};
use super::render::{self, Slot, MIRROR_CHANNEL_ID};
use super::sync::{AnchorStore, DiscordPort, PortError, Syncer};

fn tournament(value: Value) -> Tournament {
    serde_json::from_value(tournament_value(value)).expect("tournament fixture")
}

fn tournament_value(value: Value) -> Value {
    let mut base = json!({
        "id": 501,
        "name": "Ranked PUG",
        "status": "registration",
        "phase": "signup",
        "team_formation": "captain_pick",
        "match_format": "single_match",
        "start_at": "2026-12-05T19:00:00Z",
        "checkin_opens_at": "2026-12-05T18:45:00Z",
        "team_size": 6,
        "invite_mode": "solo_only",
        "signup_mode": "solo",
        "web_url": "https://deutsche-deadlock-community.de/turnier/501",
        "team_signup_url": null,
        "actions": { "signup": true, "withdraw": true, "checkin": false, "pick": false },
        "signups": { "count": 0, "checked_in": 0, "capacity": 12, "waitlist": 0, "teams": null },
        "players": [],
        "captain_pick": null,
        "teams": [],
        "match": null,
        "render_hash": "x",
        "terminal": false
    });
    if let (Some(target), Some(patch)) = (base.as_object_mut(), value.as_object()) {
        for (key, item) in patch {
            target.insert(key.clone(), item.clone());
        }
    }
    base
}

fn snapshot_value(value: Value) -> Value {
    let mut base = json!({ "requests": [], "tournaments": [], "anchors": [], "gone": [] });
    if let (Some(target), Some(patch)) = (base.as_object_mut(), value.as_object()) {
        target.extend(patch.clone());
    }
    base
}

fn snapshot(value: Value) -> SyncSnapshot {
    serde_json::from_value(snapshot_value(value)).expect("snapshot fixture")
}

fn all_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(all_text).collect::<Vec<_>>().join("\n"),
        Value::Object(map) => map.values().map(all_text).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn custom_ids(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| custom_ids(item, out)),
        Value::Object(map) => {
            if let Some(id) = map.get("custom_id").and_then(Value::as_str) {
                out.push(id.to_string());
            }
            map.values().for_each(|item| custom_ids(item, out));
        }
        _ => {}
    }
}

fn component_count(value: &Value) -> usize {
    match value {
        Value::Array(items) => items.iter().map(component_count).sum(),
        Value::Object(map) => {
            let own = usize::from(map.contains_key("type"));
            own + map
                .get("components")
                .map(component_count)
                .unwrap_or_default()
        }
        _ => 0,
    }
}

#[derive(Default)]
struct FakeState {
    snapshots: VecDeque<SyncSnapshot>,
    anchors: Vec<AnchorWrite>,
    fail_anchor: bool,
    sends: Vec<(u64, Map<String, Value>)>,
    edits: Vec<(u64, Map<String, Value>)>,
    deletes: Vec<u64>,
    edit_not_found: bool,
    send_error: bool,
    send_fail_marker: Option<String>,
    send_attempts: usize,
    marker_hit: Option<u64>,
    marker_queries: Vec<String>,
    next_id: u64,
}

#[derive(Clone, Default)]
struct Fake(Arc<StdMutex<FakeState>>);

impl Fake {
    fn with<R>(&self, f: impl FnOnce(&mut FakeState) -> R) -> R {
        let mut guard = self.0.lock().expect("fake lock");
        f(&mut guard)
    }
}

#[async_trait::async_trait]
impl AnchorStore for Fake {
    async fn snapshot(&self) -> Result<SyncSnapshot, ApiError> {
        self.with(|state| state.snapshots.pop_front())
            .ok_or_else(|| ApiError {
                status: Some(500),
                code: "internal".into(),
                message: String::new(),
                web_url: None,
            })
    }

    async fn write_anchor(&self, anchor: &AnchorWrite) -> Result<(), ApiError> {
        self.with(|state| {
            if state.fail_anchor {
                return Err(ApiError {
                    status: Some(500),
                    code: "internal".into(),
                    message: String::new(),
                    web_url: None,
                });
            }
            state.anchors.push(anchor.clone());
            Ok(())
        })
    }
}

#[async_trait::async_trait]
impl DiscordPort for Fake {
    async fn send(&self, channel_id: u64, body: &Map<String, Value>) -> Result<u64, PortError> {
        self.with(|state| {
            state.send_attempts += 1;
            let marked = state.send_fail_marker.as_deref().is_some_and(|marker| {
                render::contains_marker(&Value::Object(body.clone()), marker)
            });
            if state.send_error || marked {
                return Err(PortError::Other("timeout".into()));
            }
            state.next_id += 1;
            state.sends.push((channel_id, body.clone()));
            Ok(9_000 + state.next_id)
        })
    }

    async fn edit(
        &self,
        _channel_id: u64,
        message_id: u64,
        body: &Map<String, Value>,
    ) -> Result<(), PortError> {
        self.with(|state| {
            if state.edit_not_found {
                return Err(PortError::NotFound);
            }
            state.edits.push((message_id, body.clone()));
            Ok(())
        })
    }

    async fn delete(&self, _channel_id: u64, message_id: u64) -> Result<(), PortError> {
        self.with(|state| state.deletes.push(message_id));
        Ok(())
    }

    async fn find_marker(&self, _channel_id: u64, marker: &str) -> Result<Option<u64>, PortError> {
        Ok(self.with(|state| {
            state.marker_queries.push(marker.to_string());
            state.marker_hit
        }))
    }
}

fn syncer(fake: &Fake) -> Syncer {
    Syncer::new(Arc::new(fake.clone()), Arc::new(fake.clone()))
}

fn pending_request() -> Value {
    json!({
        "id": 77, "preset_id": 12, "preset_name": "Ranked PUG",
        "requested_by": "123456789012345678", "requested_name": "Spieler",
        "start_at": "2026-12-05T19:00:00Z", "state": "pending",
        "decided_by": null, "decided_at": null, "decline_reason": null,
        "tournament_id": null, "render_hash": "r"
    })
}

#[tokio::test]
async fn first_post_uses_marker_lookup_nonce_and_writes_anchor() {
    let fake = Fake::default();
    fake.with(|s| {
        s.snapshots
            .push_back(snapshot(json!({ "requests": [pending_request()] })))
    });
    let report = syncer(&fake).tick().await.expect("tick");
    assert_eq!(report.sent, 1);
    fake.with(|s| {
        assert_eq!(s.marker_queries, vec!["-# PUG-Anfrage Nr. 77".to_string()]);
        let (channel, body) = &s.sends[0];
        assert_eq!(*channel, MIRROR_CHANNEL_ID);
        let nonce = body["nonce"].as_str().expect("nonce");
        assert_eq!(nonce.len(), 25);
        assert_eq!(nonce, render::nonce(Slot::Request, 77, None));
        assert_eq!(body["enforce_nonce"], json!(true));
        assert_eq!(body["allowed_mentions"], json!({ "parse": [] }));
        assert_eq!(s.anchors.len(), 1);
        assert_eq!(s.anchors[0].slot, "request");
        assert_eq!(s.anchors[0].message_id, "9001");
        assert_eq!(s.anchors[0].render_hash.len(), 64);
    });
}

#[tokio::test]
async fn unchanged_hash_is_a_noop_and_changed_state_edits() {
    let fake = Fake::default();
    let request = serde_json::from_value(pending_request()).expect("request");
    let hash = render::request(&request).hash;
    let anchor = json!({
        "entity_kind": "request", "entity_id": 77, "slot": "request",
        "channel_id": MIRROR_CHANNEL_ID.to_string(), "message_id": "555", "render_hash": hash
    });
    let mut declined = pending_request();
    declined["state"] = json!("declined");
    declined["decided_by"] = json!("999");
    declined["decline_reason"] = json!("Zu spät **@everyone**");
    fake.with(|s| {
        s.snapshots.push_back(snapshot(
            json!({ "requests": [pending_request()], "anchors": [anchor.clone()] }),
        ));
        s.snapshots.push_back(snapshot(
            json!({ "requests": [declined], "anchors": [anchor] }),
        ));
    });
    let sync = syncer(&fake);
    assert_eq!(sync.tick().await.expect("tick").edited, 0);
    assert_eq!(sync.tick().await.expect("tick").edited, 1);
    fake.with(|s| {
        assert!(s.sends.is_empty());
        let (message_id, body) = &s.edits[0];
        assert_eq!(*message_id, 555);
        assert!(body.get("nonce").is_none());
        let text = all_text(&body["components"]);
        assert!(text.contains("Abgelehnt von <@999>"));
        assert!(text.contains("\\*\\*\\@everyone\\*\\*"));
        let mut ids = Vec::new();
        custom_ids(&body["components"], &mut ids);
        assert!(ids.is_empty());
    });
}

#[tokio::test]
async fn deleted_message_is_reposted_with_fresh_nonce_and_anchor_overwritten() {
    let fake = Fake::default();
    let anchor = json!({
        "entity_kind": "tournament", "entity_id": 501, "slot": "signup",
        "channel_id": MIRROR_CHANNEL_ID.to_string(), "message_id": "555", "render_hash": "old"
    });
    fake.with(|s| {
        s.edit_not_found = true;
        s.snapshots.push_back(snapshot(json!({
            "tournaments": [serde_json::to_value(raw_tournament()).expect("raw")],
            "anchors": [anchor]
        })));
    });
    let report = syncer(&fake).tick().await.expect("tick");
    assert_eq!(report.sent, 1);
    fake.with(|s| {
        assert!(s.marker_queries.is_empty());
        assert_eq!(
            s.sends[0].1["nonce"].as_str(),
            Some(render::nonce(Slot::Signup, 501, Some(555)).as_str())
        );
        assert_ne!(
            render::nonce(Slot::Signup, 501, Some(555)),
            render::nonce(Slot::Signup, 501, None)
        );
        assert_eq!(s.anchors[0].message_id, "9001");
        assert!(!s.anchors[0].delete);
    });
}

fn raw_tournament() -> Value {
    json!({
        "id": 501, "name": "Ranked PUG", "phase": "signup", "status": "registration",
        "signups": { "count": 0, "checked_in": 0, "capacity": 12, "waitlist": 0 },
        "actions": { "signup": true, "withdraw": true, "checkin": false, "pick": false },
        "terminal": false
    })
}

#[tokio::test]
async fn anchor_write_failure_does_not_post_twice() {
    let fake = Fake::default();
    fake.with(|s| {
        s.fail_anchor = true;
        for _ in 0..3 {
            s.snapshots
                .push_back(snapshot(json!({ "requests": [pending_request()] })));
        }
    });
    let sync = syncer(&fake);
    let start = Instant::now();
    assert_eq!(sync.tick_at(start).await.expect("tick").failures, 1);
    assert_eq!(
        sync.tick_at(start + Duration::from_secs(10))
            .await
            .expect("tick")
            .failures,
        1
    );
    fake.with(|s| s.fail_anchor = false);
    let report = sync
        .tick_at(start + Duration::from_secs(60))
        .await
        .expect("tick");
    assert_eq!(report.failures, 0);
    fake.with(|s| {
        assert_eq!(s.sends.len(), 1);
        assert_eq!(s.marker_queries.len(), 1);
        assert_eq!(s.anchors.len(), 1);
        assert_eq!(s.anchors[0].message_id, "9001");
    });
}

#[tokio::test]
async fn uncertain_send_is_resolved_by_marker_before_reposting() {
    let fake = Fake::default();
    fake.with(|s| {
        s.send_error = true;
        s.snapshots
            .push_back(snapshot(json!({ "requests": [pending_request()] })));
        s.snapshots
            .push_back(snapshot(json!({ "requests": [pending_request()] })));
    });
    let sync = syncer(&fake);
    let start = Instant::now();
    assert_eq!(sync.tick_at(start).await.expect("tick").failures, 1);
    fake.with(|s| {
        s.send_error = false;
        s.marker_hit = Some(4_242);
    });
    let report = sync
        .tick_at(start + Duration::from_secs(10))
        .await
        .expect("tick");
    assert_eq!(report.edited, 1);
    fake.with(|s| {
        assert!(s.sends.is_empty());
        assert_eq!(s.edits[0].0, 4_242);
        assert_eq!(s.anchors[0].message_id, "4242");
    });
}

#[tokio::test]
async fn decided_or_terminal_entities_without_anchor_are_not_posted() {
    let fake = Fake::default();
    let mut decided = pending_request();
    decided["state"] = json!("approved");
    let mut finished = raw_tournament();
    finished["terminal"] = json!(true);
    finished["phase"] = json!("finished");
    fake.with(|s| {
        for _ in 0..3 {
            s.snapshots.push_back(snapshot(
                json!({ "requests": [decided.clone()], "tournaments": [finished.clone()] }),
            ));
        }
    });
    let sync = syncer(&fake);
    for _ in 0..3 {
        let report = sync.tick().await.expect("tick");
        assert_eq!(report.sent + report.edited + report.failures, 0);
    }
    fake.with(|s| {
        assert_eq!(
            s.marker_queries,
            vec![
                "-# PUG-Anfrage Nr. 77".to_string(),
                "-# Turnier Nr. 501 · Anmeldung".to_string()
            ]
        );
        assert_eq!(s.send_attempts, 0);
        assert!(s.edits.is_empty());
    });
}

#[tokio::test]
async fn restart_after_lost_anchor_recovers_decided_card_by_marker() {
    let fake = Fake::default();
    let mut declined = pending_request();
    declined["state"] = json!("declined");
    declined["decided_by"] = json!("999");
    fake.with(|s| {
        s.fail_anchor = true;
        s.snapshots
            .push_back(snapshot(json!({ "requests": [pending_request()] })));
        s.snapshots
            .push_back(snapshot(json!({ "requests": [declined] })));
    });
    assert_eq!(syncer(&fake).tick().await.expect("tick").failures, 1);
    fake.with(|s| {
        s.fail_anchor = false;
        s.marker_hit = Some(9_001);
    });
    let restarted = syncer(&fake);
    let report = restarted.tick().await.expect("tick");
    assert_eq!(report.edited, 1);
    assert_eq!(report.sent, 0);
    fake.with(|s| {
        assert_eq!(s.sends.len(), 1);
        assert_eq!(s.marker_queries.len(), 2);
        assert_eq!(s.edits[0].0, 9_001);
        let text = all_text(&s.edits[0].1["components"]);
        assert!(text.contains("Abgelehnt von <@999>"));
        let mut ids = Vec::new();
        custom_ids(&s.edits[0].1["components"], &mut ids);
        assert!(ids.is_empty());
        assert_eq!(s.anchors.len(), 1);
        assert_eq!(s.anchors[0].message_id, "9001");
        assert!(!s.anchors[0].delete);
    });
}

#[tokio::test]
async fn deleted_inactive_card_drops_anchor_and_stays_quiet() {
    let fake = Fake::default();
    let mut approved = pending_request();
    approved["state"] = json!("approved");
    let anchor = json!({
        "entity_kind": "request", "entity_id": 77, "slot": "request",
        "channel_id": MIRROR_CHANNEL_ID.to_string(), "message_id": "555", "render_hash": "old"
    });
    fake.with(|s| {
        s.edit_not_found = true;
        s.snapshots.push_back(snapshot(
            json!({ "requests": [approved.clone()], "anchors": [anchor] }),
        ));
        s.snapshots
            .push_back(snapshot(json!({ "requests": [approved.clone()] })));
        s.snapshots
            .push_back(snapshot(json!({ "requests": [approved] })));
    });
    let sync = syncer(&fake);
    for _ in 0..3 {
        let report = sync.tick().await.expect("tick");
        assert_eq!(report.sent + report.failures, 0);
    }
    fake.with(|s| {
        assert_eq!(s.send_attempts, 0);
        assert!(s.marker_queries.is_empty());
        assert_eq!(s.anchors.len(), 1);
        assert!(s.anchors[0].delete);
        assert_eq!(s.anchors[0].message_id, "555");
    });
}

#[tokio::test]
async fn failing_entity_backs_off_while_healthy_entities_keep_syncing() {
    let fake = Fake::default();
    let signup = |hash: &str| {
        json!({
            "entity_kind": "tournament", "entity_id": 501, "slot": "signup",
            "channel_id": MIRROR_CHANNEL_ID.to_string(), "message_id": "700", "render_hash": hash
        })
    };
    let mut drafting = raw_tournament();
    drafting["phase"] = json!("captain_pick");
    fake.with(|s| {
        s.send_fail_marker = Some("-# PUG-Anfrage Nr. 77".to_string());
        for round in 0..6 {
            s.snapshots.push_back(snapshot(json!({
                "requests": [pending_request()],
                "tournaments": [drafting.clone()],
                "anchors": [signup(&format!("old{round}"))]
            })));
        }
    });
    let sync = syncer(&fake);
    let start = Instant::now();
    let at = |secs: u64| start + Duration::from_secs(secs);
    let first = sync.tick_at(at(0)).await.expect("tick");
    assert!(first.fast);
    assert_eq!((first.failures, first.edited), (1, 1));
    let woken = sync.tick_at(at(1)).await.expect("tick");
    assert_eq!((woken.failures, woken.deferred, woken.edited), (0, 1, 1));
    let retry = sync.tick_at(at(6)).await.expect("tick");
    assert_eq!((retry.failures, retry.edited), (1, 1));
    let woken = sync.tick_at(at(12)).await.expect("tick");
    assert_eq!((woken.failures, woken.deferred), (0, 1));
    fake.with(|s| {
        assert_eq!(s.send_attempts, 2);
        assert_eq!(s.edits.len(), 4);
        s.send_fail_marker = None;
    });
    let healed = sync.tick_at(at(17)).await.expect("tick");
    assert_eq!((healed.failures, healed.sent), (0, 1));
    let after = sync.tick_at(at(18)).await.expect("tick");
    assert_eq!((after.deferred, after.failures), (0, 0));
}

#[tokio::test]
async fn gone_entities_delete_messages_and_anchors_and_close_team_posts() {
    let fake = Fake::default();
    let anchor = |slot: &str, message: &str| {
        json!({
            "entity_kind": "tournament", "entity_id": 480, "slot": slot,
            "channel_id": MIRROR_CHANNEL_ID.to_string(), "message_id": message, "render_hash": "h"
        })
    };
    fake.with(|s| {
        s.snapshots.push_back(snapshot(json!({
            "anchors": [anchor("signup", "11"), anchor("teams", "12")],
            "gone": [{ "entity_kind": "tournament", "entity_id": 480 }]
        })))
    });
    let report = syncer(&fake).tick().await.expect("tick");
    assert_eq!(report.deleted, 1);
    assert_eq!(report.edited, 1);
    fake.with(|s| {
        assert_eq!(s.deletes, vec![11]);
        assert_eq!(s.edits.len(), 1);
        assert_eq!(s.edits[0].0, 12);
        let text = all_text(&s.edits[0].1["components"]);
        assert!(text.contains("Dieses Turnier ist nicht mehr verfügbar."));
        assert!(text.contains(&render::marker(Slot::Teams, 480)));
        let mut ids = Vec::new();
        custom_ids(&s.edits[0].1["components"], &mut ids);
        assert!(ids.is_empty());
        assert_eq!(s.anchors.len(), 2);
        assert!(s.anchors.iter().all(|a| a.delete));
    });
}

#[tokio::test]
async fn withdrawn_slots_are_updated_without_touching_unlisted_tournaments() {
    let fake = Fake::default();
    let anchor = |id: i64, slot: &str, message: &str, hash: &str| {
        json!({
            "entity_kind": "tournament", "entity_id": id, "slot": slot,
            "channel_id": MIRROR_CHANNEL_ID.to_string(), "message_id": message,
            "render_hash": hash
        })
    };
    let cancelled = tournament_value(json!({
        "phase": "cancelled", "status": "cancelled", "terminal": true,
        "captain_pick": null, "teams": [],
        "actions": { "signup": false, "withdraw": false, "checkin": false, "pick": false }
    }));
    let view: Tournament = serde_json::from_value(cancelled.clone()).expect("cancelled pug");
    let signup = render::signup(&view);
    let inactive = render::inactive_teams(&view);
    fake.with(|s| {
        s.snapshots.push_back(snapshot(json!({
            "tournaments": [cancelled],
            "anchors": [
                anchor(501, "signup", "10", &signup.hash),
                anchor(501, "captain_pick", "11", "active"),
                anchor(501, "teams", "12", "active"),
                anchor(502, "captain_pick", "13", "active")
            ]
        })));
        s.snapshots.push_back(snapshot(json!({
            "tournaments": [cancelled],
            "anchors": [
                anchor(501, "signup", "10", &signup.hash),
                anchor(501, "teams", "12", &inactive.hash),
                anchor(502, "captain_pick", "13", "active")
            ]
        })));
    });
    let sync = syncer(&fake);
    let first = sync.tick().await.expect("first sync");
    assert_eq!((first.edited, first.deleted, first.sent), (1, 1, 0));
    let next = sync.tick().await.expect("repeat sync");
    assert_eq!((next.edited, next.deleted, next.sent), (0, 0, 0));
    fake.with(|s| {
        assert_eq!(s.deletes, [11]);
        assert_eq!(s.edits[0].0, 12);
        assert!(all_text(&s.edits[0].1["components"]).contains("Das Turnier wurde abgesagt."));
        assert!(s.anchors.iter().all(|anchor| anchor.entity_id == 501));
    });
}

#[test]
fn signup_with_zero_counts_and_missing_fields_renders_only_allowed_actions() {
    let sparse: Tournament = serde_json::from_value(json!({
        "id": 9, "name": "Leer", "phase": "signup"
    }))
    .expect("sparse tournament");
    let rendered = render::signup(&sparse);
    let text = all_text(&rendered.body["components"]);
    assert!(text.contains("**0** angemeldet"));
    assert!(text.contains("Start: noch offen"));
    let mut ids = Vec::new();
    custom_ids(&rendered.body["components"], &mut ids);
    assert!(ids.is_empty());

    let open = tournament(json!({}));
    let mut ids = Vec::new();
    custom_ids(&render::signup(&open).body["components"], &mut ids);
    assert_eq!(ids, vec!["pug:t:signup:501", "pug:t:withdraw:501"]);
    assert!(all_text(&render::signup(&open).body["components"]).contains("**0 von 12** angemeldet"));
}

#[test]
fn team_web_mode_links_team_signup_and_never_offers_solo_buttons() {
    let team = tournament(json!({
        "team_formation": "players",
        "match_format": "tournament",
        "signup_mode": "team_web",
        "phase": "checkin",
        "team_signup_url": "https://deutsche-deadlock-community.de/turnier/501",
        "actions": { "signup": false, "withdraw": false, "checkin": true, "pick": false },
        "signups": { "count": 18, "checked_in": 6, "capacity": null, "waitlist": 0, "teams": 3 }
    }));
    let body = render::signup(&team).body;
    let mut ids = Vec::new();
    custom_ids(&body["components"], &mut ids);
    assert_eq!(ids, vec!["pug:t:checkin:501"]);
    let text = all_text(&body["components"]);
    assert!(text.contains("**18** angemeldet · 3 Teams · 6 eingecheckt"));
    assert!(text.contains("Team anmelden"));
}

#[test]
fn foreign_and_admin_urls_are_never_rendered() {
    for raw in [
        "https://admin.deutsche-deadlock-community.de/turnier/501",
        "http://deutsche-deadlock-community.de/turnier/501",
        "https://evil.example/turnier/501",
        "https://user:pw@deutsche-deadlock-community.de/x",
        "",
    ] {
        assert_eq!(render::public_url(raw), None, "{raw}");
        let t = tournament(json!({ "web_url": raw }));
        assert!(
            !all_text(&render::signup(&t).body["components"]).contains("https://"),
            "{raw}"
        );
    }
}

fn pick_state(pool: usize) -> Tournament {
    tournament(pick_value(pool))
}

fn pick_value(pool: usize) -> Value {
    let pool: Vec<Value> = (0..pool)
        .map(|i| {
            json!({
                "discord_id": (100_000_000_000_000_000_u64 + i as u64).to_string(),
                "display_name": format!("Spieler {i}"),
                "rank_label": "Archon 3"
            })
        })
        .collect();
    json!({
        "phase": "captain_pick",
        "actions": { "signup": false, "withdraw": false, "checkin": false, "pick": true },
        "captain_pick": {
            "turn_index": 3, "total_turns": 10, "deadline": "2026-12-05T19:03:12Z",
            "pick_seconds": 120, "team_on_turn": 2,
            "teams": [
                { "team_id": 1, "name": "Team Anna", "captain_id": "11", "members": ["11"], "rank_sum": 61.0 },
                { "team_id": 2, "name": "Team Ben", "captain_id": "33", "members": ["33"], "rank_sum": 33.0 }
            ],
            "pool": pool,
            "picks": []
        }
    })
}

#[test]
fn captain_pick_chunks_large_pools_within_discord_limits() {
    let rendered = render::captain_pick(&pick_state(110)).expect("pick render");
    let mut ids = Vec::new();
    custom_ids(&rendered.body["components"], &mut ids);
    assert_eq!(
        ids,
        vec![
            "pug:pick:501:3:0",
            "pug:pick:501:3:1",
            "pug:pick:501:3:2",
            "pug:pick:501:3:3",
            "pug:pickmenu:501:3"
        ]
    );
    for select in rendered.body["components"][0]["components"]
        .as_array()
        .expect("children")
        .iter()
        .filter(|c| c["type"] == 1)
        .flat_map(|row| row["components"].as_array().cloned().unwrap_or_default())
        .filter(|c| c["type"] == 3)
    {
        assert!(select["options"].as_array().expect("options").len() <= 25);
    }
    assert!(component_count(&rendered.body["components"]) <= 40);
    let text = all_text(&rendered.body["components"]);
    assert!(text.contains("10 weitere Spieler findest du über „Alle Spieler anzeigen“."));
    assert!(text.contains("Pick 4 von 10: <@33> ist dran."));
    let total = render::text_len(&rendered.body["components"]);
    assert!(total <= 4_000, "{total}");
}

#[test]
fn captain_pick_with_long_names_stays_under_the_message_text_limit() {
    let long = "Ä".repeat(120);
    let mut state = pick_state(100);
    if let Some(pick) = state.captain_pick.as_mut() {
        for player in &mut pick.pool {
            player.display_name = Some(long.clone());
            player.rank_label = Some(long.clone());
        }
        for team in &mut pick.teams {
            team.members = (0..40)
                .map(|i| format!("{}", 200_000_000_000_000_000_u64 + i))
                .collect();
        }
    }
    let rendered = render::captain_pick(&state).expect("pick render");
    let total = render::text_len(&rendered.body["components"]);
    assert!(total <= 4_000, "{total}");
    assert!(component_count(&rendered.body["components"]) <= 40);
    let mut ids = Vec::new();
    custom_ids(&rendered.body["components"], &mut ids);
    assert!(ids.contains(&"pug:pickmenu:501:3".to_string()));
    let text = all_text(&rendered.body["components"]);
    assert!(text.contains("weitere Spieler findest du über „Alle Spieler anzeigen“."));
    assert_every_player_reachable(&state);
}

fn page_values(page: &render::PickPage) -> Vec<String> {
    page.components[0]["components"][0]["options"]
        .as_array()
        .expect("options")
        .iter()
        .filter_map(|option| option["value"].as_str().map(str::to_string))
        .collect()
}

fn assert_every_player_reachable(state: &Tournament) {
    let pick = state.captain_pick.as_ref().expect("pick");
    let mut reached = Vec::new();
    let mut page = 0;
    loop {
        let shown = render::pick_page(state, 33, pick.turn_index, page).expect("page");
        let values = page_values(&shown);
        assert!(!values.is_empty() && values.len() <= 25);
        for option in shown.components[0]["components"][0]["options"]
            .as_array()
            .expect("options")
        {
            assert!(option["label"].as_str().expect("label").chars().count() <= 100);
            assert!(
                option["description"]
                    .as_str()
                    .map_or(0, |text| text.chars().count())
                    <= 100
            );
        }
        reached.extend(values);
        let mut ids = Vec::new();
        custom_ids(&shown.components, &mut ids);
        assert!(ids.iter().all(|id| id.len() <= 100));
        let next = shown
            .components
            .get(1)
            .map(|nav| nav["components"][1].clone());
        match next {
            Some(next) if next["disabled"] != json!(true) => {
                assert_eq!(
                    next["custom_id"],
                    json!(format!("pug:pickpage:501:{}:{}", pick.turn_index, page + 1))
                );
                page += 1;
            }
            _ => break,
        }
    }
    let expected: Vec<String> = pick.pool.iter().map(|p| p.discord_id.clone()).collect();
    assert_eq!(reached, expected);
}

#[test]
fn pick_menu_pages_reach_every_player_of_a_large_pool() {
    let state = pick_state(110);
    assert_every_player_reachable(&state);
    let last = render::pick_page(&state, 33, 3, 99).expect("clamped");
    assert_eq!(
        last.content,
        "Seite 5 von 5: Wähle einen Spieler für dein Team."
    );
    assert_eq!(page_values(&last).len(), 10);
    let mut ids = Vec::new();
    custom_ids(&last.components, &mut ids);
    assert_eq!(ids[0], "pug:pick:501:3:p4");
    let small = render::pick_page(&pick_state(3), 33, 3, 0).expect("single page");
    assert_eq!(small.components.as_array().expect("rows").len(), 1);
}

#[test]
fn pick_menu_offers_guest_players_from_the_pool() {
    let mut value = pick_value(2);
    let pool = value["captain_pick"]["pool"].as_array_mut().expect("pool");
    pool.insert(
        0,
        json!({ "discord_id": "-9876", "display_name": "Gast", "rank_label": null }),
    );
    let page = render::pick_page(&tournament(value), 33, 3, 0).expect("page");
    assert!(page_values(&page).contains(&"-9876".to_string()));
    assert_eq!(render::player_ref("-9876"), Some(-9876));
    assert_eq!(render::player_ref("0"), None);
}

#[test]
fn captain_pick_card_names_guest_members_and_guest_captains() {
    let mut value = pick_value(2);
    value["players"] = json!([
        { "discord_id": "-9876", "display_name": "Gast Anna" },
        { "discord_id": "-5555", "display_name": "Gast Ben" }
    ]);
    value["captain_pick"]["teams"] = json!([
        { "team_id": 1, "name": "Team Anna", "captain_id": "11", "members": ["11", "-9876"], "rank_sum": 61.0 },
        { "team_id": 2, "name": "Team Ben", "captain_id": "-5555", "members": ["-5555"], "rank_sum": 33.0 }
    ]);
    let rendered = render::captain_pick(&tournament(value)).expect("pick render");
    let text = all_text(&rendered.body["components"]);
    assert!(text.contains("<@11> (Captain), Gast Anna"), "{text}");
    assert!(text.contains("Gast Ben (Captain)"), "{text}");
    assert!(text.contains("Gast Ben ist dran."), "{text}");
    assert!(!text.contains("Unbekannt"), "{text}");
}

#[test]
fn pick_menu_rejects_stale_turns_other_captains_and_closed_picks() {
    let state = pick_state(30);
    assert!(render::pick_page(&state, 33, 2, 0)
        .expect_err("stale")
        .contains("veraltet"));
    assert!(render::pick_page(&state, 11, 3, 0).is_err());
    assert!(render::pick_page(&state, 999, 3, 0).is_err());
    let mut closed = pick_state(30);
    closed.actions.pick = false;
    assert!(render::pick_page(&closed, 33, 3, 0).is_err());
    let mut finished = pick_state(30);
    finished.terminal = true;
    assert!(render::pick_page(&finished, 33, 3, 0).is_err());
}

#[test]
fn stale_turn_rerender_changes_select_ids_and_hash() {
    let before = render::captain_pick(&pick_state(4)).expect("before");
    let mut next = pick_state(3);
    if let Some(pick) = next.captain_pick.as_mut() {
        pick.turn_index = 4;
        pick.team_on_turn = Some(1);
    }
    let after = render::captain_pick(&next).expect("after");
    assert_ne!(before.hash, after.hash);
    let mut ids = Vec::new();
    custom_ids(&after.body["components"], &mut ids);
    assert_eq!(ids, vec!["pug:pick:501:4:0"]);
}

#[test]
fn null_pick_and_match_render_without_pick_or_team_slots() {
    let t = tournament(json!({ "captain_pick": null, "match": null, "teams": [] }));
    assert!(render::captain_pick(&t).is_none());
    assert!(render::teams(&t).is_none());
}

#[test]
fn team_announcement_pings_members_only_on_first_post() {
    let t = tournament(json!({
        "phase": "teams_ready",
        "teams": [
            { "team_id": 1, "name": "Team <@&123>", "members": ["11", "12", "not-a-snowflake"] },
            { "team_id": 2, "name": "Team Ben", "members": ["33"] }
        ]
    }));
    let rendered = render::teams(&t).expect("teams");
    assert!(rendered.may_create);
    assert_eq!(rendered.ping_users, vec!["11", "12", "33"]);
    assert_eq!(
        rendered.create_body("n", true)["allowed_mentions"],
        json!({ "parse": [], "users": ["11", "12", "33"] })
    );
    assert_eq!(
        rendered.create_body("n", false)["allowed_mentions"],
        json!({ "parse": [] })
    );
    assert_eq!(rendered.body["allowed_mentions"], json!({ "parse": [] }));
    let text = all_text(&rendered.body["components"]);
    assert!(text.contains("Team \\<\\@&123\\>"));
    assert!(text.contains("Unbekannt"));
}

fn large_teams(count: u64, name_padding: &str) -> Vec<Value> {
    (0..count)
        .map(|index| {
            let members: Vec<String> = (0..6)
                .map(|seat| (910_000_000_000_000_000 + 6 * index + seat).to_string())
                .collect();
            json!({
                "team_id": 100 + index,
                "name": format!("Team {index} {name_padding}"),
                "members": members,
            })
        })
        .collect()
}

#[test]
fn large_team_announcements_pack_whole_teams_and_ping_only_visible_members() {
    let padded_name = "*_".repeat(26);
    for (count, name_padding, has_url) in [
        (12, "", true),
        (16, padded_name.as_str(), true),
        (18, "", false),
    ] {
        let teams = large_teams(count, name_padding);
        let web_url = if has_url {
            "https://deutsche-deadlock-community.de/turnier/501"
        } else {
            "https://invalid.example/turnier/501"
        };
        let state = tournament(json!({
            "phase": "teams_ready", "teams": teams, "web_url": web_url,
        }));
        let rendered = render::teams(&state).expect("team announcement");
        let components = &rendered.body["components"];
        assert!(render::text_len(components) <= 4_000);
        assert!(component_count(components) <= 40);
        let announcement = all_text(components);
        let mut displayed = 0;
        for team in &state.teams {
            let visible = team
                .members
                .iter()
                .filter(|id| announcement.contains(&format!("<@{id}>")))
                .count();
            assert!(visible == 0 || visible == 6, "{announcement}");
            displayed += usize::from(visible == 6);
            for id in &team.members {
                assert_eq!(
                    rendered.ping_users.contains(id),
                    announcement.contains(&format!("<@{id}>")),
                );
            }
        }
        assert!(rendered.ping_users.len() <= 100);
        if count == 12 {
            assert_eq!(displayed, 12);
            assert_eq!(rendered.ping_users.len(), 72);
        } else {
            assert!(displayed < count as usize);
            assert!(announcement.contains(&format!(
                "Weitere Teams in dieser Aufstellung: {}.",
                count as usize - displayed
            )));
            assert_eq!(
                announcement.contains("Die vollständige Aufstellung steht auf der Turnierseite."),
                has_url
            );
        }
    }
}

#[test]
fn crowded_pick_board_keeps_every_player_reachable() {
    let mut fixture = pick_value(100);
    fixture["captain_pick"]["teams"]
        .as_array_mut()
        .expect("captain teams")
        .extend(large_teams(20, &"*".repeat(55)));
    let state = tournament(fixture);
    let rendered = render::captain_pick(&state).expect("captain pick");
    let components = &rendered.body["components"];
    assert!(render::text_len(components) <= 4_000);
    assert!(component_count(components) <= 40);
    assert!(all_text(components).contains("Weitere Teams in dieser Aufstellung:"));
    let mut ids = Vec::new();
    custom_ids(components, &mut ids);
    assert!(ids.contains(&"pug:pickmenu:501:3".to_string()));
    assert_every_player_reachable(&state);
}

#[test]
fn render_contains_no_lobby_secrets_even_when_api_sends_extra_fields() {
    let t = tournament(json!({
        "phase": "playing",
        "lobby_password": "geheim123",
        "match": { "id": 9001, "status": "lobby_created", "winner_team_id": null, "password": "geheim123" },
        "teams": [{ "team_id": 1, "name": "A", "members": ["11"] }]
    }));
    for rendered in [
        Some(render::signup(&t)),
        render::teams(&t),
        render::captain_pick(&t),
    ]
    .into_iter()
    .flatten()
    {
        assert!(!Value::Object(rendered.body)
            .to_string()
            .contains("geheim123"));
    }
}

#[test]
fn marker_match_is_exact_per_line() {
    let message = json!({ "components": [{ "type": 17, "components": [
        { "type": 10, "content": "## PUG\n-# PUG-Anfrage Nr. 777" }
    ]}]});
    assert!(render::contains_marker(&message, "-# PUG-Anfrage Nr. 777"));
    assert!(!render::contains_marker(&message, "-# PUG-Anfrage Nr. 77"));
    let author = json!([
        { "id": "1", "author": { "id": "2" }, "components": message["components"].clone() },
        { "id": "3", "author": { "id": "5" }, "components": message["components"].clone() }
    ]);
    assert_eq!(
        super::find_marked(author.as_array().expect("arr"), 5, "-# PUG-Anfrage Nr. 777"),
        Some(3)
    );
}

#[test]
fn empty_preset_list_gives_a_clear_message() {
    let reply = preset_menu_reply(&[]);
    assert!(reply.ephemeral);
    assert!(reply.components.is_none());
    assert!(reply
        .content
        .as_deref()
        .is_some_and(|text| text.starts_with("Gerade kann kein PUG angefragt werden")));
}

#[test]
fn berlin_times_parse_with_dst_rules() {
    let now = Utc
        .with_ymd_and_hms(2026, 12, 2, 12, 0, 0)
        .single()
        .expect("now");
    let start = parse_start("05.12.", "20:00", now).expect("winter");
    assert_eq!(start.to_rfc3339(), "2026-12-05T19:00:00+00:00");
    let next_year = parse_start("01.01", "20", now).expect("rolls over");
    assert_eq!(next_year.to_rfc3339(), "2027-01-01T19:00:00+00:00");
    let summer = parse_start("01.07.2027", "20.30 Uhr", now).expect("summer");
    assert_eq!(summer.to_rfc3339(), "2027-07-01T18:30:00+00:00");
    assert!(parse_start("28.03.2027", "02:30", now)
        .expect_err("gap")
        .contains("Zeitumstellung"));
    let ambiguous = parse_start("31.10.2027", "02:30", now).expect("ambiguous");
    assert_eq!(ambiguous.to_rfc3339(), "2027-10-31T00:30:00+00:00");
    assert!(parse_start("02.12.2026", "12:00", now).is_err());
    assert!(parse_start("31.02.", "20:00", now).is_err());
    assert!(parse_start("morgen", "20:00", now).is_err());
    assert!(parse_start("05.12.", "25:00", now).is_err());
}

type SeenCall = (String, Option<String>, Value);

#[derive(Clone, Default)]
struct Seen(Arc<StdMutex<Vec<SeenCall>>>);

async fn record(
    State(seen): State<Seen>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    let token = headers
        .get("x-internal-token")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let body = body.map(|Json(value)| value).unwrap_or(Value::Null);
    seen.0
        .lock()
        .expect("seen")
        .push((uri.path().to_string(), token, body.clone()));
    match uri.path() {
        "/internal/turnier/v1/pug/presets" => (StatusCode::OK, Json(json!({ "presets": [] }))),
        "/internal/turnier/v1/pug/requests/77/decision" => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "already_decided",
                "message": "Die Anfrage wurde schon entschieden.",
                "request": pending_request()
            })),
        ),
        "/internal/turnier/v1/pug/tournaments/600/actions" => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "website_only",
                "message": "Teams melden sich auf der Website an.",
                "web_url": "https://deutsche-deadlock-community.de/turnier/600"
            })),
        ),
        "/internal/turnier/v1/pug/tournaments/601/actions" => {
            (StatusCode::BAD_GATEWAY, Json(json!("upstream")))
        }
        _ => (StatusCode::OK, Json(json!({ "ok": true }))),
    }
}

async fn local_api() -> (PugClient, Seen, tokio::task::JoinHandle<()>) {
    let seen = Seen::default();
    let app = Router::new()
        .route("/internal/turnier/v1/pug/presets", get(record))
        .route("/internal/turnier/v1/pug/{*rest}", post(record))
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client = PugClient::new(
        format!("http://{address}/"),
        "test-token".into(),
        Duration::from_secs(10),
    )
    .expect("client");
    (client, seen, server)
}

#[tokio::test]
async fn http_client_sends_token_snowflake_strings_and_parses_error_envelope() {
    let (client, seen, server) = local_api().await;
    assert_eq!(client.presets().await.expect("presets"), Vec::new());

    let error = client
        .decide(77, 999, &[111, 222], true, None)
        .await
        .expect_err("already decided");
    assert_eq!(error.status, Some(409));
    assert_eq!(error.code, "already_decided");
    assert_eq!(error.user_message(), "Die Anfrage wurde schon entschieden.");

    let error = client
        .act(600, &json!({ "actor_id": "1", "action": "signup" }))
        .await
        .expect_err("website only");
    assert_eq!(
        error.user_message(),
        "Teams melden sich auf der Website an.\nhttps://deutsche-deadlock-community.de/turnier/600"
    );

    let error = client
        .act(601, &json!({ "actor_id": "1", "action": "checkin" }))
        .await
        .expect_err("bad gateway");
    assert_eq!(error.code, "internal");
    assert!(error
        .user_message()
        .starts_with("Die Turnierverwaltung antwortet"));

    client
        .write_anchor(&AnchorWrite {
            entity_kind: "tournament".into(),
            entity_id: 501,
            slot: "signup".into(),
            channel_id: MIRROR_CHANNEL_ID.to_string(),
            message_id: "1".into(),
            render_hash: "h".into(),
            delete: false,
        })
        .await
        .expect("anchor");

    let calls = seen.0.lock().expect("seen").clone();
    assert!(calls
        .iter()
        .all(|(_, token, _)| token.as_deref() == Some("test-token")));
    let decision = &calls[1].2;
    assert_eq!(decision["actor_id"], json!("999"));
    assert_eq!(decision["role_ids"], json!(["111", "222"]));
    assert_eq!(decision["decision"], json!("approve"));
    assert_eq!(
        calls[4].2["channel_id"],
        json!(MIRROR_CHANNEL_ID.to_string())
    );
    server.abort();
}

#[tokio::test]
async fn malformed_pug_replies_have_safe_diagnostic_categories() {
    use axum::{http::StatusCode, routing::get, Router};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("test listener");
    let address = listener.local_addr().expect("address");
    let app = Router::new().route(
        "/internal/turnier/v1/pug/presets",
        get(|headers: axum::http::HeaderMap| async move {
            match headers
                .get("x-internal-token")
                .and_then(|value| value.to_str().ok())
            {
                Some("bad-success") => (
                    StatusCode::OK,
                    r#"{"presets":[{"id":"private-fixture","name":null}]}"#,
                ),
                Some("empty-success") => (StatusCode::OK, "{}"),
                Some("empty-error") => (StatusCode::BAD_REQUEST, ""),
                Some("short-error") => (StatusCode::NOT_FOUND, r#"{}"#),
                Some("message-only") => (StatusCode::CONFLICT, r#"{"message":"private-fixture"}"#),
                Some("code-only") => (StatusCode::CONFLICT, r#"{"error":"stale_turn"}"#),
                _ => (
                    StatusCode::CONFLICT,
                    r#"{"error":"closed","message":"Das PUG ist schon geschlossen."}"#,
                ),
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("test API");
    });
    for (token, category) in [
        ("bad-success", "malformed_success"),
        ("empty-success", "malformed_success"),
        ("empty-error", "malformed_rejection"),
        ("short-error", "malformed_rejection"),
        ("message-only", "malformed_rejection"),
        ("code-only", "malformed_rejection"),
        ("ordinary", "business_rejection"),
    ] {
        let client = PugClient::new(
            format!("http://{address}"),
            token.to_string(),
            Duration::from_secs(10),
        )
        .expect("client");
        let error = client.presets().await.expect_err("rejected response");
        assert_eq!(error.category(), category);
        assert!(error.to_string().contains(category));
        assert!(!error.to_string().contains("private-fixture"));
        let expected = if token == "ordinary" {
            "Das PUG ist schon geschlossen."
        } else {
            crate::turnierglue::INTERNAL_API_ERROR
        };
        assert_eq!(error.user_message(), expected);
        assert_eq!(error.is_turn_conflict(), token == "ordinary");
    }
    server.abort();
}

#[tokio::test]
async fn unauthorized_api_answers_members_with_the_generic_fallback() {
    let app = Router::new().route(
        "/internal/turnier/v1/pug/{*rest}",
        get(|| async {
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "unauthorized", "message": "Interne Authentifizierung fehlt" })),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client = PugClient::new(
        format!("http://{address}"),
        "wrong".into(),
        Duration::from_secs(10),
    )
    .expect("client");
    for error in [
        client.presets().await.expect_err("presets"),
        client.tournament(501).await.expect_err("tournament"),
    ] {
        assert_eq!(error.status, Some(401));
        assert!(error.is_unauthorized());
        let text = error.user_message();
        assert!(text.starts_with("Die Turnierverwaltung antwortet"));
        assert!(!text.contains("Authentifizierung"));
    }
    server.abort();
}

#[tokio::test]
async fn tournament_fetch_uses_the_single_tournament_sync_filter() {
    let app = Router::new().route(
        "/internal/turnier/v1/pug/sync",
        get(
            |axum::extract::Query(query): axum::extract::Query<
                std::collections::HashMap<String, String>,
            >| async move {
                let id = query.get("tournament_id").cloned().unwrap_or_default();
                let tournaments = if id == "501" {
                    vec![serde_json::to_value(raw_tournament()).expect("raw")]
                } else {
                    Vec::new()
                };
                Json(snapshot_value(json!({ "tournaments": tournaments })))
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client = PugClient::new(
        format!("http://{address}"),
        "token".into(),
        Duration::from_secs(10),
    )
    .expect("client");
    let found = client.tournament(501).await.expect("fetch");
    assert_eq!(found.map(|t| t.id), Some(501));
    assert_eq!(client.tournament(502).await.expect("fetch"), None);
    server.abort();
}

#[tokio::test]
async fn missing_token_never_calls_the_api() {
    let client = PugClient::new(
        "http://127.0.0.1:9".into(),
        " ".into(),
        Duration::from_secs(10),
    )
    .expect("client");
    assert!(!client.has_token());
    let error = client.presets().await.expect_err("no token");
    assert_eq!(error.status, None);
    assert!(error
        .user_message()
        .starts_with("Die Turnierverwaltung antwortet"));
}

fn component_click(custom_id: &str, user_id: u64) -> dl_discord::BridgeInteraction {
    dl_discord::BridgeInteraction {
        custom_id: custom_id.to_string(),
        user_id,
        ..Default::default()
    }
}

#[tokio::test]
async fn pick_menu_buttons_browse_the_live_tournament_without_acting() {
    let posts = Arc::new(StdMutex::new(0_usize));
    let app = Router::new()
        .route(
            "/internal/turnier/v1/pug/sync",
            get(|| async {
                Json(snapshot_value(
                    json!({ "tournaments": [tournament_value(pick_value(60))] }),
                ))
            }),
        )
        .route(
            "/internal/turnier/v1/pug/tournaments/{id}/actions",
            post(|State(posts): State<Arc<StdMutex<usize>>>| async move {
                if let Ok(mut count) = posts.lock() {
                    *count += 1;
                }
                Json(json!({}))
            }),
        )
        .with_state(posts.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let wake = Arc::new(tokio::sync::Notify::new());
    let handler = PugHandler {
        client: PugClient::new(
            format!("http://{address}"),
            "token".into(),
            Duration::from_secs(10),
        )
        .expect("client"),
        wake: wake.clone(),
    };
    use dl_discord::InteractionHandler;

    let opened = handler
        .handle(component_click("pug:pickmenu:501:3", 33))
        .await;
    assert!(opened.ephemeral && !opened.update_message);
    assert_eq!(
        opened.content.as_deref(),
        Some("Seite 1 von 3: Wähle einen Spieler für dein Team.")
    );
    let mut ids = Vec::new();
    custom_ids(opened.components.as_ref().expect("rows"), &mut ids);
    assert_eq!(
        ids,
        vec![
            "pug:pick:501:3:p0",
            "pug:pickpage:501:3:0",
            "pug:pickpage:501:3:1"
        ]
    );

    let next = handler
        .handle(component_click("pug:pickpage:501:3:2", 33))
        .await;
    assert!(!next.ephemeral && next.update_message);
    assert_eq!(
        next.content.as_deref(),
        Some("Seite 3 von 3: Wähle einen Spieler für dein Team.")
    );

    let stale = handler
        .handle(component_click("pug:pickpage:501:2:1", 33))
        .await;
    assert!(stale.update_message);
    assert!(stale
        .content
        .as_deref()
        .unwrap_or_default()
        .contains("veraltet"));
    assert_eq!(stale.components, Some(json!([])));

    let other = handler
        .handle(component_click("pug:pickmenu:501:3", 11))
        .await;
    assert_eq!(
        other.content.as_deref(),
        Some("Gerade ist ein anderer Captain am Zug.")
    );

    let missing = handler
        .handle(component_click("pug:pickmenu:502:3", 33))
        .await;
    assert!(missing
        .content
        .as_deref()
        .unwrap_or_default()
        .contains("nicht mehr"));

    assert_eq!(posts.lock().map(|count| *count).unwrap_or(1), 0);
    server.abort();
}

#[test]
fn pug_command_requests_a_private_immediate_defer() {
    let service = super::PugService::from_env(|_| None).expect("service");
    let mut router = dl_discord::InteractionRouter::new();
    service.register(&mut router);
    assert_eq!(
        router.command_immediate_defer(super::COMMAND),
        dl_discord::ImmediateDefer::Ephemeral
    );
}

async fn handler_answering(
    status: StatusCode,
    body: Value,
) -> (PugHandler, tokio::task::JoinHandle<()>) {
    let app = Router::new().fallback(move || {
        let body = body.clone();
        async move { (status, Json(body)) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let handler = PugHandler {
        client: PugClient::new(
            format!("http://{address}"),
            "token".into(),
            Duration::from_secs(10),
        )
        .expect("client"),
        wake: Arc::new(tokio::sync::Notify::new()),
    };
    (handler, server)
}

async fn answer_text(handler: &PugHandler, click: dl_discord::BridgeInteraction) -> String {
    use dl_discord::InteractionHandler;
    handler.handle(click).await.content.expect("answer")
}

fn time_submit() -> dl_discord::BridgeInteraction {
    let mut click = component_click("pug:time:12", 33);
    click.options.insert("datum".into(), json!("05.12.2099"));
    click.options.insert("uhrzeit".into(), json!("20:00"));
    click
}

async fn woken(handler: &PugHandler) -> bool {
    tokio::time::timeout(Duration::from_millis(50), handler.wake.notified())
        .await
        .is_ok()
}

#[tokio::test]
async fn unclear_write_answers_say_unknown_and_wake_the_mirror() {
    for (status, body) in [
        (StatusCode::BAD_GATEWAY, json!("upstream")),
        (StatusCode::OK, json!({})),
    ] {
        let (handler, server) = handler_answering(status, body).await;
        for click in [
            time_submit(),
            component_click("pug:req:approve:77", 33),
            component_click("pug:t:signup:501", 33),
        ] {
            let id = click.custom_id.clone();
            let text = answer_text(&handler, click).await;
            assert!(text.contains("Es ist unklar"), "{id}: {text}");
            assert!(woken(&handler).await, "{id}");
        }
        server.abort();
    }
}

#[tokio::test]
async fn unconfirmed_action_is_not_reported_as_done() {
    let (handler, server) = handler_answering(StatusCode::OK, json!({ "ok": false })).await;
    let text = answer_text(&handler, component_click("pug:t:signup:501", 33)).await;
    assert!(text.contains("Es ist unklar"));
    server.abort();
}

#[tokio::test]
async fn rejected_or_unsent_writes_say_nothing_was_saved() {
    let (mut handler, server) = handler_answering(StatusCode::BAD_REQUEST, json!({})).await;
    let rejected = answer_text(&handler, time_submit()).await;
    assert!(rejected.contains("Es wurde nichts gespeichert"));
    assert!(!woken(&handler).await);
    handler.client = PugClient::new(
        "http://127.0.0.1:9".into(),
        " ".into(),
        Duration::from_secs(10),
    )
    .expect("client");
    let unsent = answer_text(&handler, time_submit()).await;
    assert!(unsent.contains("Es wurde nichts gespeichert"));
    server.abort();
}

#[tokio::test]
async fn decisions_made_by_someone_else_are_not_claimed() {
    let mut request = pending_request();
    request["state"] = json!("declined");
    request["decided_by"] = json!("123456789012345678");
    request["decline_reason"] = json!("Kein Platz");
    let answer = json!({ "request": request, "tournament": null });
    let (handler, server) = handler_answering(StatusCode::OK, answer).await;
    let decline = |user_id, reason: &str| {
        let mut click = component_click("pug:req:reason:77", user_id);
        click.options.insert("grund".into(), json!(reason));
        click
    };
    assert_eq!(
        answer_text(&handler, decline(33, "Anderer Grund")).await,
        "Diese Anfrage wurde schon von <@123456789012345678> abgelehnt. Deine Begründung wurde nicht gespeichert."
    );
    assert_eq!(
        answer_text(&handler, decline(33, "")).await,
        "Diese Anfrage wurde schon von <@123456789012345678> abgelehnt."
    );
    assert_eq!(
        answer_text(&handler, decline(123456789012345678, "Kein Platz")).await,
        "Abgelehnt. Die Anfrage ist aktualisiert."
    );
    server.abort();
}
