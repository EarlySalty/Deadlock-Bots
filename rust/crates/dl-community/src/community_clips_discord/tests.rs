use super::*;
use std::{collections::HashMap, sync::Mutex};
const PUB: &str = "11111111-1111-4111-8111-111111111111";
const CLIP: &str = "22222222-2222-4222-8222-222222222222";
fn settings() -> Settings {
    Settings {
        guild_id: "123".into(),
        enabled: true,
        submit_channel_id: "456".into(),
        announce_channel_id: "789".into(),
        license_version: "ddc-v1".into(),
        license_url: "https://example.invalid/terms".into(),
        legally_approved: true,
        poll_hours: 48,
        max_upload_bytes: 1000,
    }
}
fn actor() -> Actor {
    Actor {
        guild_id: "123".into(),
        channel_id: "456".into(),
        discord_user_id: "321".into(),
        interaction_id: "654".into(),
        member_present: true,
    }
}
fn form() -> Form {
    Form {
        license_version: "ddc-v1".into(),
        link: None,
        attachment: Some(Attachment {
            id: "432".into(),
            url: "https://cdn.discordapp.com/ephemeral-attachments/1/432/original.mp4?ex=ffffffff"
                .into(),
            bytes: 500,
        }),
        credit: "Creator".into(),
        platform: "twitch".into(),
        confirmed: true,
        policy_revision: None,
        adult_scope_confirmed: false,
        attestation: None,
    }
}
#[derive(Default)]
struct Mock {
    submissions: Mutex<HashMap<String, Submission>>,
    uploads: Mutex<usize>,
    receipts: Mutex<HashMap<String, Outcome>>,
    effects: Mutex<Vec<Effect>>,
    next: Mutex<Option<Outcome>>,
    link: Mutex<Option<String>>,
    optout: Mutex<bool>,
    private: Mutex<bool>,
}
#[async_trait]
impl SubmissionPort for Mock {
    async fn import_attachment(&self, _: &Actor, _: &str, _: &Attachment) -> Result<String, Error> {
        *self.uploads.lock().unwrap() += 1;
        Ok(CLIP.into())
    }
    async fn submit(&self, a: &Actor, k: &str, s: Submission) -> Result<String, Error> {
        let mut db = self.submissions.lock().unwrap();
        let key = format!("{}:{k}", a.guild_id);
        if db.get(&key).is_some_and(|old| old != &s) {
            return Err(Error::Invalid);
        }
        db.insert(key, s);
        Ok(CLIP.into())
    }
}
#[async_trait]
impl DeliveryPort for Mock {
    async fn claim(&self, g: &str, k: &str, _: &str, _: &Value) -> Result<Claim, Error> {
        let mut r = self.receipts.lock().unwrap();
        let key = format!("{g}:{k}");
        Ok(match r.get(&key) {
            Some(Outcome::Sent(_)) => Claim::Complete,
            Some(Outcome::Skipped) => Claim::Skipped,
            Some(Outcome::Uncertain) => Claim::NeedsReconcile,
            _ => {
                r.insert(key, Outcome::Uncertain);
                Claim::Acquired("lease".into())
            }
        })
    }
    async fn deliver(&self, _: &str, _: &str, _: &str, e: Effect, _: &str, _: Value) -> Outcome {
        self.effects.lock().unwrap().push(e);
        self.next
            .lock()
            .unwrap()
            .take()
            .unwrap_or(Outcome::Sent("1234".into()))
    }
    async fn finish(&self, g: &str, k: &str, _: &str, o: &Outcome) -> Result<(), Error> {
        self.receipts
            .lock()
            .unwrap()
            .insert(format!("{g}:{k}"), o.clone());
        Ok(())
    }
    async fn public_matches(&self, _: &str, _: &str, _: &str) -> Result<bool, Error> {
        Ok(!*self.private.lock().unwrap())
    }
    async fn resolve_candidates(
        &self,
        _: &str,
        _: &str,
        clip_ids: &[String],
    ) -> Result<Vec<Candidate>, Error> {
        clip_ids
            .iter()
            .map(|id| {
                Ok(Candidate {
                    clip_id: id.clone(),
                    clip_number: id
                        .rsplit('-')
                        .next()
                        .ok_or(Error::Invalid)?
                        .parse()
                        .map_err(|_| Error::Invalid)?,
                })
            })
            .collect()
    }
    async fn linked_discord(&self, _: &str, _: &str) -> Result<Option<String>, Error> {
        Ok(self.link.lock().unwrap().clone())
    }
    async fn dm_opted_out(&self, _: &str) -> Result<bool, Error> {
        Ok(*self.optout.lock().unwrap())
    }
}
fn envelope<T>(payload: T) -> Envelope<T> {
    Envelope {
        version: 1,
        event_id: "event-1".into(),
        request_id: "req".into(),
        guild_id: "123".into(),
        occurred_at: "2026-11-25T00:00:00Z".into(),
        payload,
    }
}
fn candidates(n: u32) -> Vec<Candidate> {
    (1..=n)
        .map(|i| Candidate {
            clip_id: format!("22222222-2222-4222-8222-{i:012}"),
            clip_number: i,
        })
        .collect()
}
fn announcement(n: u32) -> Envelope<Announce> {
    envelope(Announce {
        publication_id: PUB.into(),
        public_url: "https://www.youtube.com/watch?v=example".into(),
        poll_candidates: candidates(n).into_iter().map(|c| c.clip_id).collect(),
    })
}
fn notification() -> Envelope<Notify> {
    envelope(Notify {
        publication_id: PUB.into(),
        creator_id: "twitch:123".into(),
        discord_user_id: Some("321".into()),
        public_url: "https://youtu.be/example".into(),
        clip_numbers: vec![1, 2],
    })
}
#[test]
fn panel_modal_one_unchecked_checkbox_and_upload() {
    let s = settings();
    let a = actor();
    assert_eq!(
        panel(&s).unwrap()["components"][0]["components"][0]["custom_id"],
        PANEL_ID
    );
    let m = modal(&s, &a).unwrap();
    let rows = m["data"]["components"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|r| r["component"]["custom_id"] != "link"));
    assert_eq!(
        rows.iter().filter(|r| r["component"]["type"] == 22).count(),
        1
    );
    assert_eq!(rows[3]["component"]["options"].as_array().unwrap().len(), 1);
    assert_eq!(rows[3]["component"]["options"][0]["default"], false);
    assert_eq!(rows[3]["component"]["required"], true);
    assert_eq!(rows[0]["component"]["type"], 19);
    assert_eq!(rows[0]["component"]["required"], true);
    let mut s = s;
    s.legally_approved = false;
    assert_eq!(modal(&s, &a), Err(Error::Disabled));
}
#[test]
fn decode_checkbox_requires_accept_value_and_rejects_duplicates() {
    let data = json!({"custom_id":"ccs:v1:form:ddc-v1","components":[
        {"type":18,"component":{"type":22,"custom_id":"rights_confirmation","values":["accept"]}},
        {"type":18,"component":{"type":4,"custom_id":"credit","value":"Creator"}}
    ]});
    assert!(decode_form(&data).unwrap().confirmed);
    let mut wrong = data.clone();
    wrong["components"][0]["component"]["values"] = json!(["true"]);
    assert!(matches!(decode_form(&wrong), Err(Error::Invalid)));
    let mut dup = data.clone();
    dup["components"]
        .as_array_mut()
        .unwrap()
        .push(data["components"][0].clone());
    assert!(matches!(decode_form(&dup), Err(Error::Invalid)));
}
#[tokio::test]
async fn submission_v1_and_idempotency() {
    let s = settings();
    let a = actor();
    let m = Mock::default();
    assert_eq!(submit(&s, &a, form(), &m).await.unwrap(), CLIP);
    assert_eq!(submit(&s, &a, form(), &m).await.unwrap(), CLIP);
    let db = m.submissions.lock().unwrap();
    assert_eq!(db.len(), 1);
    let body = serde_json::to_value(db.values().next().unwrap()).unwrap();
    assert_eq!(
        body,
        json!({"source":{"provider":"upload","upload_id":CLIP},"credit":{"name":"Creator","platform":"twitch"},"rights_confirmation":true,"license_version":"ddc-v1"})
    );
}
#[tokio::test]
async fn deny_wrong_guild_wrong_channel_missing_member_and_old_terms() {
    let s = settings();
    let m = Mock::default();
    let mut a = actor();
    a.guild_id = "999".into();
    assert_eq!(submit(&s, &a, form(), &m).await, Err(Error::Forbidden));
    a = actor();
    a.channel_id = "999".into();
    assert_eq!(submit(&s, &a, form(), &m).await, Err(Error::Forbidden));
    a = actor();
    a.member_present = false;
    assert_eq!(submit(&s, &a, form(), &m).await, Err(Error::Forbidden));
    a = actor();
    let mut f = form();
    f.license_version = "old".into();
    assert_eq!(submit(&s, &a, f, &m).await, Err(Error::StaleLicense));
    let mut f = form();
    f.confirmed = false;
    assert_eq!(submit(&s, &a, f, &m).await, Err(Error::Invalid));
    assert!(m.submissions.lock().unwrap().is_empty());
}
#[tokio::test]
async fn upload_validates_metadata_before_port_and_never_follows_user_url() {
    let s = settings();
    let a = actor();
    let m = Mock::default();
    let mut f = form();
    f.link = None;
    f.attachment = Some(Attachment {
        id: "432".into(),
        url: "https://cdn.discordapp.com/ephemeral-attachments/1/432/video.mp4".into(),
        bytes: 500,
    });
    let mut bad = f.clone();
    bad.attachment.as_mut().unwrap().url = "https://127.0.0.1/x".into();
    assert_eq!(submit(&s, &a, bad, &m).await, Err(Error::Invalid));
    let mut bad = f.clone();
    bad.attachment.as_mut().unwrap().bytes = 1001;
    assert_eq!(submit(&s, &a, bad, &m).await, Err(Error::Invalid));
    let mut bad = f.clone();
    bad.link = Some("https://youtu.be/example".into());
    assert_eq!(submit(&s, &a, bad, &m).await, Err(Error::Invalid));
    assert_eq!(*m.uploads.lock().unwrap(), 0);
    assert!(submit(&s, &a, f, &m).await.is_ok());
    let db = m.submissions.lock().unwrap();
    assert_eq!(
        db.values().next().unwrap().source.upload_id.as_deref(),
        Some(CLIP)
    );
}
#[test]
fn poll_limit_no_silent_truncation_no_rewards() {
    let s = settings();
    assert!(poll(&s, &candidates(1)).unwrap().is_none());
    let p = poll(&s, &candidates(10)).unwrap().unwrap();
    assert_eq!(p["poll"]["answers"].as_array().unwrap().len(), 10);
    assert_eq!(poll(&s, &candidates(11)), Err(Error::Invalid));
    let mut dup = candidates(2);
    dup[1].clip_number = 1;
    assert_eq!(poll(&s, &dup), Err(Error::Invalid));
    assert!(!p.to_string().contains("Preis"));
    assert!(!p.to_string().contains("Gewinn"));
}
#[tokio::test]
async fn panel_announce_poll_idempotent_across_event_ids() {
    let s = settings();
    let m = Mock::default();
    assert_eq!(publish_panel(&s, &m, 1).await, Ok(Delivery::Done));
    assert_eq!(publish_panel(&s, &m, 1).await, Ok(Delivery::Done));
    let mut e = announcement(2);
    assert_eq!(
        announce(&s, &e, &m).await,
        Ok((Delivery::Done, Some(Delivery::Done)))
    );
    e.event_id = "event-2".into();
    assert_eq!(
        announce(&s, &e, &m).await,
        Ok((Delivery::Done, Some(Delivery::Done)))
    );
    assert_eq!(
        *m.effects.lock().unwrap(),
        vec![Effect::Panel, Effect::Announcement, Effect::Poll]
    );
}
#[tokio::test]
async fn retry_known_no_effect_but_not_uncertain() {
    let s = settings();
    let m = Mock::default();
    *m.next.lock().unwrap() = Some(Outcome::Retry);
    assert_eq!(publish_panel(&s, &m, 1).await, Ok(Delivery::Retry));
    assert_eq!(publish_panel(&s, &m, 1).await, Ok(Delivery::Done));
    *m.next.lock().unwrap() = Some(Outcome::Uncertain);
    assert_eq!(publish_panel(&s, &m, 2).await, Ok(Delivery::NeedsReconcile));
    assert_eq!(publish_panel(&s, &m, 2).await, Ok(Delivery::NeedsReconcile));
    assert_eq!(m.effects.lock().unwrap().len(), 3);
}
#[tokio::test]
async fn event_wrong_guild_version_or_not_public_no_effect() {
    let s = settings();
    let m = Mock::default();
    let mut e = announcement(2);
    e.guild_id = "999".into();
    assert_eq!(announce(&s, &e, &m).await, Err(Error::Forbidden));
    e.guild_id = "123".into();
    e.version = 2;
    assert_eq!(announce(&s, &e, &m).await, Err(Error::Invalid));
    e.version = 1;
    *m.private.lock().unwrap() = true;
    assert_eq!(announce(&s, &e, &m).await, Err(Error::Forbidden));
    assert!(m.effects.lock().unwrap().is_empty());
}
#[tokio::test]
async fn missing_link_optout_stale_hint_and_dm_nonblocking() {
    let s = settings();
    let m = Mock::default();
    let mut e = notification();
    assert_eq!(notify(&s, &e, &m).await, Ok(Delivery::Skipped));
    *m.link.lock().unwrap() = Some("321".into());
    *m.optout.lock().unwrap() = true;
    assert_eq!(notify(&s, &e, &m).await, Ok(Delivery::Skipped));
    *m.optout.lock().unwrap() = false;
    e.payload.discord_user_id = Some("999".into());
    assert_eq!(notify(&s, &e, &m).await, Ok(Delivery::Skipped));
    e.payload.discord_user_id = Some("321".into());
    *m.next.lock().unwrap() = Some(Outcome::Retry);
    assert_eq!(notify(&s, &e, &m).await, Ok(Delivery::Retry));
    assert_eq!(
        announce(&s, &announcement(2), &m).await,
        Ok((Delivery::Done, Some(Delivery::Done)))
    );
    assert_eq!(notify(&s, &e, &m).await, Ok(Delivery::Done));
    e.event_id = "event-2".into();
    assert_eq!(notify(&s, &e, &m).await, Ok(Delivery::Done));
    assert_eq!(
        *m.effects.lock().unwrap(),
        vec![Effect::Dm, Effect::Announcement, Effect::Poll, Effect::Dm]
    );
}
#[tokio::test]
async fn exact_package_a_v1_event_fixtures() {
    let fixture: Value = serde_json::from_str(include_str!("fixture-a-events.json")).unwrap();
    let mut a: Envelope<Announce> =
        serde_json::from_value(fixture["discord.announce"].clone()).unwrap();
    let n: Envelope<Notify> = serde_json::from_value(fixture["creator.notify"].clone()).unwrap();
    let mut s = settings();
    s.guild_id = a.guild_id.clone();
    let m = Mock::default();
    // Only mocked ports: example.invalid is never contacted.
    assert_eq!(announce(&s, &a, &m).await, Ok((Delivery::Done, None)));
    assert_eq!(notify(&s, &n, &m).await, Ok(Delivery::Skipped));
    a.occurred_at = "not-a-date".into();
    assert_eq!(announce(&s, &a, &m).await, Err(Error::Invalid));
    assert_eq!(*m.effects.lock().unwrap(), vec![Effect::Announcement]);
}

#[tokio::test]
async fn oversized_poll_does_not_duplicate_announcement() {
    let s = settings();
    let m = Mock::default();
    let e = announcement(11);
    assert_eq!(announce(&s, &e, &m).await, Err(Error::Invalid));
    assert_eq!(announce(&s, &e, &m).await, Err(Error::Invalid));
    assert_eq!(*m.effects.lock().unwrap(), vec![Effect::Announcement]);
}
#[async_trait]
impl dispatch_adapter::SettingsPort for Settings {
    async fn settings(&self, guild: &str) -> Result<Settings, Error> {
        if guild != self.guild_id {
            return Err(Error::Forbidden);
        }
        Ok(self.clone())
    }
}
fn raw_form(upload: bool) -> Value {
    let mut data: Value =
        serde_json::from_str(include_str!("../../../../fixtures/ccs-native-modal.json")).unwrap();
    if !upload {
        data["components"][0]["component"] =
            json!({"type":4,"custom_id":"link","value":"https://clips.twitch.tv/example"});
        data["resolved"] = json!({});
    }
    data
}
#[tokio::test]
async fn native_dispatch_routes_legacy_untouched_and_rejects_link() {
    use dispatch_adapter::{dispatch, Response};
    let s = settings();
    let a = actor();
    let m = Mock::default();
    assert_eq!(
        dispatch(&a, "clip_submit_btn_v1", None, &s, &m).await,
        Response::NotHandled
    );
    assert_eq!(
        dispatch(&a, "clip_vote_select_v1:42", None, &s, &m).await,
        Response::NotHandled
    );
    assert!(matches!(
        dispatch(&a, PANEL_ID, None, &s, &m).await,
        Response::Modal(_)
    ));
    let raw = raw_form(false);
    let id = raw["custom_id"].as_str().unwrap();
    assert_eq!(
        dispatch(&a, id, Some(&raw), &s, &m).await,
        dispatch_adapter::error_reply(Error::Invalid)
    );
    assert_eq!(
        dispatch(&a, id, Some(&raw), &s, &m).await,
        dispatch_adapter::error_reply(Error::Invalid)
    );
    assert_eq!(m.submissions.lock().unwrap().len(), 0);
    assert_eq!(*m.uploads.lock().unwrap(), 0);
}
#[tokio::test]
async fn native_dispatch_rejects_spoofed_or_missing_resolved_attachment_and_missing_rights() {
    use dispatch_adapter::{dispatch, Response};
    let s = settings();
    let a = actor();
    let m = Mock::default();
    let mut raw = raw_form(true);
    let id = "ccs:v1:form:ddc-v1";
    raw["resolved"]["attachments"]["432"]["id"] = json!("999");
    assert_eq!(
        dispatch(&a, id, Some(&raw), &s, &m).await,
        dispatch_adapter::error_reply(Error::Invalid)
    );
    raw = raw_form(true);
    raw["components"][3]["component"]["values"] = json!([]);
    assert_eq!(
        dispatch(&a, id, Some(&raw), &s, &m).await,
        dispatch_adapter::error_reply(Error::Invalid)
    );
    assert_eq!(
        dispatch(&a, id, None, &s, &m).await,
        dispatch_adapter::error_reply(Error::Invalid)
    );
    raw = raw_form(true);
    raw["custom_id"] = json!("ccs:v1:form:old");
    assert_eq!(
        dispatch(&a, "ccs:v1:form:old", Some(&raw), &s, &m).await,
        dispatch_adapter::error_reply(Error::StaleLicense)
    );
    let mut wrong = a.clone();
    wrong.guild_id = "999".into();
    assert_eq!(
        dispatch(&wrong, id, Some(&raw), &s, &m).await,
        dispatch_adapter::error_reply(Error::Forbidden)
    );
    assert_eq!(*m.uploads.lock().unwrap(), 0);
    assert!(m.submissions.lock().unwrap().is_empty());
    assert!(matches!(
        dispatch(&a, PANEL_ID, None, &s, &m).await,
        Response::Modal(_)
    ));
}
#[derive(Default)]
struct FakeE(Mutex<HashMap<String, (String, u64)>>);
#[async_trait]
impl dispatch_adapter::MediaImport for FakeE {
    async fn import_discord_original(
        &self,
        a: &Actor,
        key: &str,
        attachment: &Attachment,
    ) -> Result<String, Error> {
        let mut db = self.0.lock().unwrap();
        let k = format!("{}:{}:{key}", a.guild_id, a.discord_user_id);
        let value = (attachment.id.clone(), attachment.bytes);
        if db.get(&k).is_some_and(|previous| previous != &value) {
            return Err(Error::Invalid);
        }
        db.insert(k, value);
        Ok(CLIP.into())
    }
}
#[async_trait]
impl dispatch_adapter::ConsentSubmission for Mock {
    async fn create(&self, a: &Actor, k: &str, s: Submission) -> Result<String, Error> {
        self.submit(a, k, s).await
    }
}
#[tokio::test]
async fn native_file_submission_e_and_a_receive_same_verified_operation_once() {
    use dispatch_adapter::{dispatch, Response, SubmissionBridge};
    let s = settings();
    let a = actor();
    let ports = SubmissionBridge {
        media: FakeE::default(),
        consent: Mock::default(),
    };
    let raw = raw_form(true);
    let id = "ccs:v1:form:ddc-v1";
    for _ in 0..2 {
        assert_eq!(
            dispatch(&a, id, Some(&raw), &s, &ports).await,
            Response::Ephemeral("Dein Clip wurde zur Prüfung eingereicht. Danke!")
        );
    }
    assert_eq!(ports.media.0.lock().unwrap().len(), 1);
    let db = ports.consent.submissions.lock().unwrap();
    assert_eq!(db.len(), 1);
    let submit = db.values().next().unwrap();
    assert_eq!(submit.source.upload_id.as_deref(), Some(CLIP));
    assert_eq!(submit.source.url, None);
    assert!(submit.rights_confirmation);
    assert_eq!(submit.license_version, "ddc-v1");
}
#[tokio::test]
async fn explicit_website_cutover_fences_old_modal_without_import() {
    struct Ready(Settings);
    #[async_trait]
    impl dispatch_adapter::SettingsPort for Ready {
        async fn settings(&self, guild: &str) -> Result<Settings, Error> {
            if self.0.guild_id != guild {
                return Err(Error::Forbidden);
            }
            Ok(self.0.clone())
        }
        async fn web_submission_ready(&self, _: &str) -> Result<bool, Error> {
            Ok(true)
        }
    }
    let s = settings();
    assert_eq!(
        website_panel(&s).unwrap()["components"][0]["components"][0]["url"],
        WEB_SUBMISSION_URL
    );
    let ready = Ready(s);
    let a = actor();
    let m = Mock::default();
    let raw = raw_form(true);
    let id = raw["custom_id"].as_str().unwrap();
    for (route, data) in [(PANEL_ID, None), (id, Some(&raw)), (id, Some(&raw))] {
        assert_eq!(
            dispatch_adapter::dispatch(&a, route, data, &ready, &m).await,
            dispatch_adapter::Response::Ephemeral(WEB_SUBMISSION_NOTICE)
        );
    }
    assert_eq!(*m.uploads.lock().unwrap(), 0);
    assert!(m.submissions.lock().unwrap().is_empty());
}
#[tokio::test]
async fn website_vote_announcement_has_no_native_poll_limit_or_new_poll() {
    let s = settings();
    let m = Mock::default();
    let e = announcement(11);
    assert_eq!(announce_website(&s, &e, &m).await, Ok(Delivery::Done));
    assert_eq!(announce_website(&s, &e, &m).await, Ok(Delivery::Done));
    assert_eq!(*m.effects.lock().unwrap(), vec![Effect::Announcement]);
    let b = website_announcement_body(&e.payload).unwrap();
    assert!(b["content"]
        .as_str()
        .unwrap()
        .contains("deutsche-deadlock-community.de/community-clips/vote/"));
    assert!(b["poll"].is_null());
}
