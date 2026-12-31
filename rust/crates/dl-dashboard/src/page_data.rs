use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use axum::http::StatusCode;
use axum::response::Response;
use chrono::{Days, Utc};
use serde_json::{json, Map, Value};
use tokio::sync::Semaphore;

use crate::names::NameResolver;
use crate::web::DashboardApp;

const PART_TIME_LIMIT: Duration = Duration::from_secs(3);
const OVERVIEW_MEMBER_EVENTS: i64 = 50;
const FACT_DAYS: u64 = 30;
const FACT_LOADS_AT_ONCE: usize = 3;
const FACT_RANKS: u64 = 5;

struct StoredNamesOnly;

#[async_trait::async_trait]
impl NameResolver for StoredNamesOnly {
    async fn resolve(&self, _user_ids: &[u64]) -> HashMap<u64, String> {
        HashMap::new()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct PageRights {
    pub(crate) read: bool,
    pub(crate) full: bool,
}

pub(crate) async fn load(app: &DashboardApp, rights: PageRights) -> Value {
    let (server_stats, member_events, clips, scrims, scrim_defaults, scrim_runtime, brain, facts) = tokio::join!(
        part("server_stats", rights.read, async {
            crate::server_stats::load_server_stats(app, Some(crate::analytics::main_guild()))
                .await
                .ok()
        }),
        part("member_events", rights.read, async {
            crate::analytics::load_member_events(
                app.pool(),
                Some(crate::analytics::main_guild()),
                None,
                OVERVIEW_MEMBER_EVENTS,
            )
            .await
            .map_err(|err| tracing::error!(%err, "Mitglieder-Ereignisse laden fehlgeschlagen"))
            .ok()
        }),
        part("clips", rights.full, async {
            crate::clips::load_counts(app.pool())
                .await
                .map_err(|err| tracing::error!(%err, "Clip-Zahlen laden fehlgeschlagen"))
                .ok()
                .map(|counts| json!(counts))
        }),
        part("scrims", rights.full, async {
            crate::scrims::load_overview(app.pool(), app.lagebild_enabled())
                .await
                .map_err(|err| tracing::error!(%err, "scrims_overview fehlgeschlagen"))
                .ok()
        }),
        part("scrim_defaults", rights.full, async {
            crate::scrims::load_match_request_defaults(app.pool())
                .await
                .map_err(
                    |err| tracing::error!(%err, "Scrim-Slot-Presets konnten nicht geladen werden"),
                )
                .ok()
        }),
        part("scrim_runtime", rights.full, async {
            crate::scrims::load_runtime_control(app.pool())
                .await
                .map_err(|err| tracing::error!(%err, "scrim_runtime_control fehlgeschlagen"))
                .ok()
        }),
        part("brain", rights.full, async {
            crate::brain::load_overview(app.pool(), crate::analytics::main_guild())
                .await
                .ok()
        }),
        load_facts(app, rights.read),
    );
    let parts: Map<String, Value> = [
        ("server_stats", server_stats),
        ("member_events", member_events),
        ("clips", clips),
        ("scrims", scrims),
        ("scrim_defaults", scrim_defaults),
        ("scrim_runtime", scrim_runtime),
        ("brain", brain),
        ("facts", facts),
    ]
    .into_iter()
    .filter_map(|(name, value)| value.map(|value| (name.to_string(), value)))
    .collect();
    Value::Object(parts)
}

fn fact_params(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

async fn fact(
    slots: &Semaphore,
    name: &'static str,
    fields: &'static [&'static str],
    load: impl Future<Output = Response>,
) -> (&'static str, Option<Value>) {
    let body = part(name, true, async {
        let _slot = slots.acquire().await.ok()?;
        let response = load.await;
        if response.status() != StatusCode::OK {
            return None;
        }
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .ok()?;
        let mut body: Value = serde_json::from_slice(&bytes).ok()?;
        if fields.is_empty() {
            return Some(body);
        }
        fields
            .iter()
            .map(|field| Some((field.to_string(), body.get_mut(*field)?.take())))
            .collect::<Option<Map<_, _>>>()
            .map(Value::Object)
    })
    .await;
    (name, body)
}

async fn load_facts(app: &DashboardApp, allowed: bool) -> Option<Value> {
    if !allowed {
        return None;
    }
    let today = Utc::now().date_naive();
    let day = |back: u64| {
        today
            .checked_sub_days(Days::new(back))
            .map(|d| d.to_string())
    };
    let (from, to) = (day(FACT_DAYS)?, day(1)?);
    let guild = crate::analytics::main_guild().to_string();
    let days = FACT_DAYS.to_string();
    let daily_range = (FACT_DAYS + 1).to_string();
    let ranks = FACT_RANKS.to_string();
    let weekly = fact_params(&[("interval", "weekly"), ("guild_id", &guild)]);
    let daily = fact_params(&[
        ("interval", "daily"),
        ("guild_id", &guild),
        ("from", &from),
        ("to", &to),
    ]);
    let names = StoredNamesOnly;
    let slots = Semaphore::new(FACT_LOADS_AT_ONCE);
    let bodies = tokio::join!(
        fact(
            &slots,
            "overview",
            &[],
            crate::insights::overview_data(app, weekly.clone())
        ),
        fact(
            &slots,
            "weeklyGrowth",
            &[],
            crate::insights::growth_data(app, weekly.clone())
        ),
        fact(
            &slots,
            "dailyGrowth",
            &[],
            crate::insights::growth_data(app, daily.clone())
        ),
        fact(
            &slots,
            "dailyEngagement",
            &[],
            crate::insights::engagement_data(app, daily)
        ),
        fact(
            &slots,
            "retention",
            &[],
            crate::insights::retention_data(app, weekly)
        ),
        fact(
            &slots,
            "voice",
            &["daily", "top_users"],
            crate::analytics::voice_history_data(
                app,
                fact_params(&[
                    ("range", &daily_range),
                    ("top", &ranks),
                    ("top_range", &days),
                    ("mode", "hour"),
                    ("guild_id", &guild),
                ]),
                &names,
            ),
        ),
        fact(
            &slots,
            "chatRanking",
            &["top_users"],
            crate::analytics::message_activity_data(
                app,
                fact_params(&[("days", &days), ("limit", &ranks), ("guild_id", &guild)]),
                &names,
            ),
        ),
        fact(
            &slots,
            "leaving",
            &[],
            crate::analytics::leave_timing_data(app, fact_params(&[("guild_id", &guild)])),
        ),
        fact(
            &slots,
            "away",
            &["recently_away"],
            crate::analytics::user_retention_data(
                app,
                fact_params(&[("guild_id", &guild)]),
                &names,
            ),
        ),
    );
    let bodies: Map<String, Value> = [
        bodies.0, bodies.1, bodies.2, bodies.3, bodies.4, bodies.5, bodies.6, bodies.7, bodies.8,
    ]
    .into_iter()
    .filter_map(|(name, body)| body.map(|body| (name.to_string(), body)))
    .collect();
    Some(json!({ "today": today.to_string(), "guild": guild, "bodies": bodies }))
}

async fn part(
    name: &'static str,
    allowed: bool,
    load: impl Future<Output = Option<Value>>,
) -> Option<Value> {
    if !allowed {
        return None;
    }
    match tokio::time::timeout(PART_TIME_LIMIT, load).await {
        Ok(value) => value,
        Err(_) => {
            tracing::warn!(part = name, "Seitendaten: Zeitlimit überschritten");
            None
        }
    }
}

pub(crate) fn script_json(value: &Value) -> String {
    value
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}
