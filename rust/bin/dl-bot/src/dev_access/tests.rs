use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use dl_discord::{BridgeInteraction, MessageEvent};
use serde_json::{Map, Value};

use super::config::DevAccessConfig;
use super::ports::{
    Action, ApiError, Claim, DevAccessStore, DiscordAccessPort, ExtractedIntent, GithubInvite,
    GithubPort, GithubUser, Grant, IntentExtractor, NewRequest, ReminderMailer, Request,
    StepRecord, TailscaleInvite, TailscalePort,
};
use super::reminder::{ReminderOutcome, TokenReminder};
use super::service::DevAccess;

const BOT: u64 = 900000000000000001;
const GUILD: u64 = 1289721245281292288;
const OWNER: u64 = 662995601738170389;
const MOD_ROLE: u64 = 1337518124647579661;
const DEV_ROLE: u64 = 1411000883155832852;
const MODERATOR: u64 = 300000000000000003;
const STRANGER: u64 = 400000000000000004;
const TARGET: u64 = 500000000000000005;
const CHANNEL: u64 = 600000000000000006;
const SECRET_URL: &str = "https://login.tailscale.com/admin/invite/geheim";

type Log = Arc<Mutex<Vec<String>>>;

fn push(log: &Log, entry: String) {
    if let Ok(mut log) = log.lock() {
        log.push(entry);
    }
}

fn entries(log: &Log) -> Vec<String> {
    log.lock().map(|log| log.clone()).unwrap_or_default()
}

struct FakeDiscord {
    log: Log,
    roles: HashMap<u64, Vec<u64>>,
    dm_fails: bool,
    bodies: Arc<Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl DiscordAccessPort for FakeDiscord {
    async fn member_roles(&self, _guild: u64, user: u64) -> Result<Option<Vec<u64>>, String> {
        push(&self.log, format!("discord.member_roles {user}"));
        Ok(self.roles.get(&user).cloned())
    }
    async fn add_role(&self, _guild: u64, user: u64, role: u64) -> Result<(), String> {
        push(&self.log, format!("discord.add_role {user} {role}"));
        Ok(())
    }
    async fn remove_role(&self, _guild: u64, user: u64, role: u64) -> Result<(), String> {
        push(&self.log, format!("discord.remove_role {user} {role}"));
        Ok(())
    }
    async fn send_dm(&self, user: u64, text: &str) -> Result<(), String> {
        push(&self.log, format!("discord.send_dm {user}"));
        if let Ok(mut bodies) = self.bodies.lock() {
            bodies.push(format!("DM:{text}"));
        }
        if self.dm_fails {
            Err("Cannot send messages to this user".into())
        } else {
            Ok(())
        }
    }
    async fn reply(&self, _c: u64, _m: u64, body: Map<String, Value>) -> Result<u64, String> {
        push(&self.log, "discord.reply".into());
        if let Ok(mut bodies) = self.bodies.lock() {
            bodies.push(Value::Object(body).to_string());
        }
        Ok(777)
    }
    async fn edit(&self, _c: u64, _m: u64, body: Map<String, Value>) -> Result<(), String> {
        push(&self.log, "discord.edit".into());
        if let Ok(mut bodies) = self.bodies.lock() {
            bodies.push(Value::Object(body).to_string());
        }
        Ok(())
    }
}

struct FakeGithub {
    log: Log,
    fail_repo: Mutex<Option<String>>,
    renamed: Mutex<Option<String>>,
}

#[async_trait::async_trait]
impl GithubPort for FakeGithub {
    async fn user(&self, login: &str) -> Result<Option<GithubUser>, ApiError> {
        push(&self.log, format!("github.user {login}"));
        let id = match login {
            "max-dev" => 42,
            "other-dev" => 43,
            _ => return Ok(None),
        };
        Ok(Some(GithubUser {
            id,
            login: login.to_owned(),
        }))
    }
    async fn login_by_id(&self, user_id: u64) -> Result<Option<String>, ApiError> {
        push(&self.log, format!("github.login_by_id {user_id}"));
        let renamed = self.renamed.lock().map(|r| r.clone()).unwrap_or_default();
        Ok(renamed.or_else(|| Some("max-dev".to_owned())))
    }
    async fn invite(&self, repo: &str, login: &str) -> Result<GithubInvite, ApiError> {
        push(&self.log, format!("github.invite {repo} {login}"));
        let fail = self.fail_repo.lock().map(|f| f.clone()).unwrap_or_default();
        if fail.as_deref() == Some(repo) {
            return Err(ApiError::Failed("HTTP 502".into()));
        }
        Ok(GithubInvite::Invited(1000 + repo.len() as u64))
    }
    async fn remove_collaborator(&self, repo: &str, login: &str) -> Result<(), ApiError> {
        push(
            &self.log,
            format!("github.remove_collaborator {repo} {login}"),
        );
        Ok(())
    }
    async fn pending_invitations(&self, repo: &str, login: &str) -> Result<Vec<u64>, ApiError> {
        push(
            &self.log,
            format!("github.pending_invitations {repo} {login}"),
        );
        Ok(vec![77])
    }
    async fn delete_invitation(&self, repo: &str, id: u64) -> Result<(), ApiError> {
        push(&self.log, format!("github.delete_invitation {repo} {id}"));
        Ok(())
    }
}

struct FakeTailscale {
    log: Log,
    invites: Mutex<HashMap<String, TailscaleInvite>>,
    expiry: Result<Option<i64>, ApiError>,
}

#[async_trait::async_trait]
impl TailscalePort for FakeTailscale {
    async fn device_id(&self, machine: &str) -> Result<String, ApiError> {
        push(&self.log, format!("tailscale.device_id {machine}"));
        Ok(format!("dev-{machine}"))
    }
    async fn create_invite(&self, device: &str) -> Result<TailscaleInvite, ApiError> {
        push(&self.log, format!("tailscale.create_invite {device}"));
        let invite = TailscaleInvite {
            id: format!("inv-{device}"),
            url: format!("{SECRET_URL}-{device}"),
            accepted: false,
        };
        if let Ok(mut invites) = self.invites.lock() {
            invites.insert(invite.id.clone(), invite.clone());
        }
        Ok(invite)
    }
    async fn invite(&self, id: &str) -> Result<Option<TailscaleInvite>, ApiError> {
        push(&self.log, format!("tailscale.invite {id}"));
        Ok(self.invites.lock().ok().and_then(|i| i.get(id).cloned()))
    }
    async fn delete_invite(&self, id: &str) -> Result<(), ApiError> {
        push(&self.log, format!("tailscale.delete_invite {id}"));
        if let Ok(mut invites) = self.invites.lock() {
            invites.remove(id);
        }
        Ok(())
    }
    async fn invite_ids(&self, device: &str) -> Result<Vec<String>, ApiError> {
        push(&self.log, format!("tailscale.invite_ids {device}"));
        Ok(self
            .invites
            .lock()
            .map(|i| i.keys().cloned().collect())
            .unwrap_or_default())
    }
    async fn token_expiry(&self) -> Result<Option<i64>, ApiError> {
        push(&self.log, "tailscale.token_expiry".into());
        self.expiry.clone()
    }
}

struct FakeIntent {
    log: Log,
    answer: ExtractedIntent,
}

#[async_trait::async_trait]
impl IntentExtractor for FakeIntent {
    async fn extract(&self, text: &str) -> Option<ExtractedIntent> {
        push(&self.log, format!("ai.extract {text}"));
        Some(self.answer.clone())
    }
}

#[derive(Default)]
struct StoreState {
    next_id: i64,
    requests: HashMap<i64, (Request, String, bool, bool)>,
    steps: HashMap<i64, Vec<StepRecord>>,
    grants: HashMap<(u64, String), Grant>,
    reminders: Vec<String>,
}

#[derive(Default)]
struct FakeStore {
    state: Mutex<StoreState>,
}

impl FakeStore {
    fn with<T>(&self, f: impl FnOnce(&mut StoreState) -> T) -> Result<T, String> {
        self.state
            .lock()
            .map(|mut state| f(&mut state))
            .map_err(|_| "poisoned".to_owned())
    }

    fn expire(&self, id: i64) {
        let _ = self.with(|state| {
            if let Some(entry) = state.requests.get_mut(&id) {
                entry.2 = true;
            }
        });
    }

    fn status(&self, id: i64) -> String {
        self.with(|state| state.requests.get(&id).map(|r| r.1.clone()))
            .ok()
            .flatten()
            .unwrap_or_default()
    }
}

#[async_trait::async_trait]
impl DevAccessStore for FakeStore {
    async fn create(&self, new: &NewRequest) -> Result<i64, String> {
        self.with(|state| {
            state.next_id += 1;
            let request = Request {
                id: state.next_id,
                action: new.action,
                guild_id: new.guild_id,
                channel_id: new.channel_id,
                prompt_message_id: None,
                requested_by: new.requested_by,
                target_user_id: new.target_user_id,
                github_login: new.github_login.clone(),
                github_user_id: new.github_user_id,
            };
            state
                .requests
                .insert(state.next_id, (request, "pending".into(), false, false));
            state.next_id
        })
    }
    async fn set_prompt(&self, id: i64, message_id: u64) -> Result<(), String> {
        self.with(|state| {
            if let Some(entry) = state.requests.get_mut(&id) {
                entry.0.prompt_message_id = Some(message_id);
            }
        })
    }
    async fn get(&self, id: i64) -> Result<Option<Request>, String> {
        self.with(|state| state.requests.get(&id).map(|entry| entry.0.clone()))
    }
    async fn claim(&self, id: i64, clicker: u64) -> Result<Claim, String> {
        self.with(|state| {
            let target = state.requests.get(&id).map(|entry| entry.0.target_user_id);
            if state.requests.iter().any(|(newer, entry)| {
                *newer > id && entry.3 && Some(entry.0.target_user_id) == target
            }) {
                return Claim::Superseded;
            }
            match state.requests.get_mut(&id) {
                None => Claim::Missing,
                Some(entry) if entry.0.requested_by != clicker => Claim::Busy,
                Some(entry) if entry.1 == "pending" && entry.2 => {
                    entry.1 = "expired".into();
                    Claim::Expired
                }
                Some(entry) if entry.1 == "pending" || entry.1 == "partial" => {
                    entry.1 = "running".into();
                    entry.3 = true;
                    Claim::Claimed(entry.0.clone())
                }
                Some(_) => Claim::Busy,
            }
        })
    }
    async fn cancel(&self, id: i64, clicker: u64) -> Result<bool, String> {
        self.with(|state| match state.requests.get_mut(&id) {
            Some(entry) if entry.0.requested_by == clicker && entry.1 == "pending" => {
                entry.1 = "cancelled".into();
                true
            }
            _ => false,
        })
    }
    async fn steps(&self, id: i64) -> Result<Vec<StepRecord>, String> {
        self.with(|state| state.steps.get(&id).cloned().unwrap_or_default())
    }
    async fn record_step(&self, id: i64, step: &StepRecord) -> Result<(), String> {
        self.with(|state| {
            let steps = state.steps.entry(id).or_default();
            steps.retain(|existing| existing.key != step.key);
            steps.push(step.clone());
        })
    }
    async fn finish(&self, id: i64, complete: bool) -> Result<(), String> {
        self.with(|state| {
            if let Some(entry) = state.requests.get_mut(&id) {
                entry.1 = if complete { "done" } else { "partial" }.into();
            }
        })
    }
    async fn active_grants(&self, target: u64) -> Result<Vec<Grant>, String> {
        self.with(|state| {
            state
                .grants
                .iter()
                .filter(|((user, _), _)| *user == target)
                .map(|(_, grant)| grant.clone())
                .collect()
        })
    }
    async fn record_grant(&self, target: u64, _id: i64, grant: &Grant) -> Result<(), String> {
        self.with(|state| {
            state
                .grants
                .insert((target, grant.resource.clone()), grant.clone());
        })
    }
    async fn revoke_grant(&self, target: u64, _id: i64, resource: &str) -> Result<(), String> {
        self.with(|state| {
            state.grants.remove(&(target, resource.to_owned()));
        })
    }
    async fn reminder_sent(&self, key: &str) -> Result<bool, String> {
        self.with(|state| state.reminders.iter().any(|sent| sent == key))
    }
    async fn mark_reminder(&self, key: &str) -> Result<(), String> {
        self.with(|state| state.reminders.push(key.to_owned()))
    }
}

struct Harness {
    service: Arc<DevAccess>,
    log: Log,
    bodies: Arc<Mutex<Vec<String>>>,
    store: Arc<FakeStore>,
    github: Arc<FakeGithub>,
}

fn config() -> DevAccessConfig {
    let raw = include_str!("../../../../../assets/dev_access.toml");
    match DevAccessConfig::parse(raw) {
        Ok(config) => config,
        Err(err) => panic!("config: {err}"),
    }
}

fn harness(answer: ExtractedIntent, dm_fails: bool) -> Harness {
    let log: Log = Arc::default();
    let bodies: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut roles = HashMap::new();
    roles.insert(MODERATOR, vec![MOD_ROLE]);
    roles.insert(STRANGER, vec![]);
    roles.insert(TARGET, vec![]);
    let discord = Arc::new(FakeDiscord {
        log: log.clone(),
        roles,
        dm_fails,
        bodies: bodies.clone(),
    });
    let github = Arc::new(FakeGithub {
        log: log.clone(),
        fail_repo: Mutex::new(None),
        renamed: Mutex::new(None),
    });
    let tailscale = Arc::new(FakeTailscale {
        log: log.clone(),
        invites: Mutex::default(),
        expiry: Ok(None),
    });
    let intent = Arc::new(FakeIntent {
        log: log.clone(),
        answer,
    });
    let store = Arc::new(FakeStore::default());
    let service = DevAccess::new(
        Arc::new(config()),
        discord,
        Some(github.clone()),
        Some(tailscale),
        Some(intent),
        store.clone(),
    );
    Harness {
        service,
        log,
        bodies,
        store,
        github,
    }
}

fn grant_intent() -> ExtractedIntent {
    ExtractedIntent {
        action: Some(Action::Grant),
        github_login: Some("max-dev".into()),
    }
}

fn revoke_intent() -> ExtractedIntent {
    ExtractedIntent {
        action: Some(Action::Revoke),
        github_login: None,
    }
}

fn message(author: u64, content: &str) -> MessageEvent {
    MessageEvent {
        guild_id: Some(GUILD),
        channel_id: CHANNEL,
        message_id: 700000000000000007,
        author_id: author,
        author_display_name: "tester".into(),
        author_is_admin: false,
        author_can_manage_messages: false,
        author_can_manage_guild: false,
        author_is_staff: false,
        author_staff_status_known: false,
        content: content.into(),
        message_created_at: chrono::Utc::now(),
        is_reply: false,
        reply_message_id: None,
        reply_channel_id: None,
        attachment_count: 0,
        image_attachment_count: 0,
        image_attachment_urls: Vec::new(),
        attachments: Vec::new(),
        author_created_at: 0,
        author_joined_at: None,
    }
}

fn click(user: u64, roles: Vec<u64>, custom_id: &str) -> BridgeInteraction {
    BridgeInteraction {
        custom_id: custom_id.into(),
        user_id: user,
        role_ids: roles,
        guild_id: GUILD,
        channel_id: CHANNEL,
        ..Default::default()
    }
}

fn grant_text() -> String {
    format!("<@{BOT}> gib <@{TARGET}> Dev-Rechte, GitHub Name max-dev")
}

fn revoke_text() -> String {
    format!("<@{BOT}> nimm <@{TARGET}> die Dev-Rechte weg")
}

fn without_reads(log: Vec<String>) -> Vec<String> {
    log.into_iter()
        .filter(|entry| !entry.starts_with("discord.reply") && !entry.starts_with("discord.edit"))
        .collect()
}

fn repos() -> Vec<String> {
    config().github.repos
}

fn expected_grant_calls() -> Vec<String> {
    let mut calls = vec![format!("discord.add_role {TARGET} {DEV_ROLE}")];
    calls.extend(
        repos()
            .iter()
            .map(|repo| format!("github.invite {repo} max-dev")),
    );
    for machine in ["v50671-kde", "ionos-linux-rdp"] {
        calls.push(format!("tailscale.device_id {machine}"));
        calls.push(format!("tailscale.create_invite dev-{machine}"));
    }
    calls.push("tailscale.invite inv-dev-v50671-kde".into());
    calls.push("tailscale.invite inv-dev-ionos-linux-rdp".into());
    calls.push(format!("discord.send_dm {TARGET}"));
    calls
}

async fn open_grant(h: &Harness, author: u64) -> i64 {
    h.log.lock().map(|mut l| l.clear()).unwrap_or_default();
    assert!(
        h.service
            .handle_message(&message(author, &grant_text()), BOT)
            .await
    );
    h.store.with(|state| state.next_id).unwrap_or_default()
}

fn clear(h: &Harness) {
    h.log.lock().map(|mut l| l.clear()).unwrap_or_default();
}

#[tokio::test]
async fn grant_by_moderator_performs_exactly_the_listed_calls() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, MODERATOR).await;
    assert_eq!(id, 1);
    assert_eq!(
        without_reads(entries(&h.log)),
        vec![
            format!("discord.member_roles {MODERATOR}"),
            format!("ai.extract gib <@{TARGET}> Dev-Rechte, GitHub Name max-dev"),
            format!("discord.member_roles {TARGET}"),
            "github.user max-dev".into(),
        ]
    );
    clear(&h);
    let reply = h
        .service
        .handle_click(&click(
            MODERATOR,
            vec![MOD_ROLE],
            &format!("devzugang:ok:{id}"),
        ))
        .await;
    assert_eq!(without_reads(entries(&h.log)), expected_grant_calls());
    assert_eq!(h.store.status(id), "done");
    assert!(reply.ephemeral);
    let channel_text: Vec<String> = h
        .bodies
        .lock()
        .map(|b| {
            b.iter()
                .filter(|b| !b.starts_with("DM:"))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    assert!(channel_text.iter().all(|body| !body.contains(SECRET_URL)));
    assert!(!reply.content.unwrap_or_default().contains(SECRET_URL));
}

#[tokio::test]
async fn revoke_after_grant_undoes_everything() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    h.service
        .handle_click(&click(OWNER, vec![], &format!("devzugang:ok:{id}")))
        .await;
    let revoke = harness(revoke_intent(), false);
    let revoke = Harness {
        service: DevAccess::new(
            Arc::new(config()),
            Arc::new(FakeDiscord {
                log: h.log.clone(),
                roles: HashMap::from([(TARGET, vec![DEV_ROLE])]),
                dm_fails: false,
                bodies: h.bodies.clone(),
            }),
            Some(h.github.clone()),
            Some(Arc::new(FakeTailscale {
                log: h.log.clone(),
                invites: Mutex::new(HashMap::new()),
                expiry: Ok(None),
            })),
            Some(Arc::new(FakeIntent {
                log: h.log.clone(),
                answer: revoke_intent(),
            })),
            h.store.clone(),
        ),
        log: h.log.clone(),
        bodies: revoke.bodies,
        store: h.store.clone(),
        github: h.github.clone(),
    };
    clear(&revoke);
    assert!(
        revoke
            .service
            .handle_message(&message(OWNER, &revoke_text()), BOT)
            .await
    );
    let id = revoke.store.with(|s| s.next_id).unwrap_or_default();
    assert_eq!(
        without_reads(entries(&revoke.log)),
        vec![
            format!("ai.extract nimm <@{TARGET}> die Dev-Rechte weg"),
            "github.login_by_id 42".into(),
        ]
    );
    clear(&revoke);
    revoke
        .service
        .handle_click(&click(OWNER, vec![], &format!("devzugang:ok:{id}")))
        .await;
    let mut expected = vec![
        "github.login_by_id 42".to_owned(),
        format!("discord.remove_role {TARGET} {DEV_ROLE}"),
    ];
    for repo in repos() {
        expected.push(format!("github.remove_collaborator {repo} max-dev"));
        expected.push(format!("github.pending_invitations {repo} max-dev"));
        expected.push(format!("github.delete_invitation {repo} 77"));
    }
    for machine in ["v50671-kde", "ionos-linux-rdp"] {
        expected.push(format!("tailscale.delete_invite inv-dev-{machine}"));
        expected.push(format!("tailscale.device_id {machine}"));
        expected.push(format!("tailscale.invite_ids dev-{machine}"));
    }
    assert_eq!(without_reads(entries(&revoke.log)), expected);
    assert_eq!(revoke.store.status(id), "done");
    assert!(revoke
        .store
        .with(|s| s.grants.is_empty())
        .unwrap_or_default());
}

async fn confirm(h: &Harness, id: i64) {
    h.service
        .handle_click(&click(OWNER, vec![], &format!("devzugang:ok:{id}")))
        .await;
}

fn latest(h: &Harness) -> i64 {
    h.store.with(|s| s.next_id).unwrap_or_default()
}

fn intent_service(h: &Harness, answer: ExtractedIntent) -> Arc<DevAccess> {
    DevAccess::new(
        Arc::new(config()),
        Arc::new(FakeDiscord {
            log: h.log.clone(),
            roles: HashMap::from([(TARGET, vec![DEV_ROLE])]),
            dm_fails: false,
            bodies: h.bodies.clone(),
        }),
        Some(h.github.clone()),
        Some(Arc::new(FakeTailscale {
            log: h.log.clone(),
            invites: Mutex::default(),
            expiry: Ok(None),
        })),
        Some(Arc::new(FakeIntent {
            log: h.log.clone(),
            answer,
        })),
        h.store.clone(),
    )
}

#[tokio::test]
async fn named_account_cannot_replace_the_recorded_one() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    confirm(&h, id).await;
    for action in [Action::Revoke, Action::Grant] {
        let service = intent_service(
            &h,
            ExtractedIntent {
                action: Some(action),
                github_login: Some("other-dev".into()),
            },
        );
        let text = format!("<@{BOT}> <@{TARGET}> Dev-Rechte GitHub other-dev");
        assert!(service.handle_message(&message(OWNER, &text), BOT).await);
        assert_eq!(latest(&h), id);
    }
}

#[tokio::test]
async fn revoke_follows_a_renamed_github_account() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    confirm(&h, id).await;
    if let Ok(mut renamed) = h.github.renamed.lock() {
        *renamed = Some("renamed-dev".into());
    }
    let service = intent_service(&h, revoke_intent());
    assert!(
        service
            .handle_message(&message(OWNER, &revoke_text()), BOT)
            .await
    );
    clear(&h);
    service
        .handle_click(&click(
            OWNER,
            vec![],
            &format!("devzugang:ok:{}", latest(&h)),
        ))
        .await;
    let removed: Vec<String> = entries(&h.log)
        .into_iter()
        .filter(|entry| entry.starts_with("github.remove_collaborator"))
        .collect();
    assert_eq!(removed.len(), repos().len());
    assert!(removed.iter().all(|entry| entry.ends_with(" renamed-dev")));
}

#[tokio::test]
async fn retry_of_a_grant_is_refused_after_a_newer_revoke() {
    let h = harness(grant_intent(), false);
    if let Ok(mut fail) = h.github.fail_repo.lock() {
        *fail = repos().first().cloned();
    }
    let grant = open_grant(&h, OWNER).await;
    confirm(&h, grant).await;
    let service = intent_service(&h, revoke_intent());
    assert!(
        service
            .handle_message(&message(OWNER, &revoke_text()), BOT)
            .await
    );
    service
        .handle_click(&click(
            OWNER,
            vec![],
            &format!("devzugang:ok:{}", latest(&h)),
        ))
        .await;
    if let Ok(mut fail) = h.github.fail_repo.lock() {
        *fail = None;
    }
    clear(&h);
    confirm(&h, grant).await;
    assert!(entries(&h.log)
        .iter()
        .all(|entry| entry.starts_with("discord.edit")));
}

#[tokio::test]
async fn non_moderator_triggers_nothing_and_no_ai_call() {
    let h = harness(grant_intent(), false);
    assert!(
        !h.service
            .handle_message(&message(STRANGER, &grant_text()), BOT)
            .await
    );
    assert_eq!(
        entries(&h.log),
        vec![format!("discord.member_roles {STRANGER}")]
    );
    assert_eq!(h.store.with(|s| s.next_id).unwrap_or_default(), 0);
}

#[tokio::test]
async fn quoted_command_from_moderator_triggers_nothing() {
    let h = harness(grant_intent(), false);
    let content = format!(
        "> <@{BOT}> gib <@{TARGET}> Dev-Rechte, GitHub Name max-dev\n<@{BOT}> was meinst du dazu?"
    );
    assert!(
        !h.service
            .handle_message(&message(MODERATOR, &content), BOT)
            .await
    );
    assert!(entries(&h.log).is_empty());
}

#[tokio::test]
async fn injected_login_or_target_not_in_text_triggers_nothing() {
    let h = harness(
        ExtractedIntent {
            action: Some(Action::Grant),
            github_login: Some("attacker".into()),
        },
        false,
    );
    assert!(
        h.service
            .handle_message(&message(MODERATOR, &grant_text()), BOT)
            .await
    );
    let log = entries(&h.log);
    assert!(log
        .iter()
        .all(|e| !e.starts_with("github.") && !e.starts_with("discord.add_role")));
    assert_eq!(h.store.with(|s| s.next_id).unwrap_or_default(), 0);

    let h = harness(grant_intent(), false);
    let content = format!("<@{BOT}> gib Dev-Rechte, GitHub Name max-dev");
    assert!(
        h.service
            .handle_message(&message(MODERATOR, &content), BOT)
            .await
    );
    assert_eq!(h.store.with(|s| s.next_id).unwrap_or_default(), 0);
}

#[tokio::test]
async fn wrong_clicker_and_expired_request_trigger_nothing() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, MODERATOR).await;
    clear(&h);
    let other_mod = 310000000000000031;
    h.service
        .handle_click(&click(
            other_mod,
            vec![MOD_ROLE],
            &format!("devzugang:ok:{id}"),
        ))
        .await;
    h.service
        .handle_click(&click(OWNER, vec![], &format!("devzugang:ok:{id}")))
        .await;
    assert!(without_reads(entries(&h.log)).is_empty());
    assert_eq!(h.store.status(id), "pending");

    h.service
        .handle_click(&click(MODERATOR, vec![], &format!("devzugang:ok:{id}")))
        .await;
    assert!(without_reads(entries(&h.log)).is_empty());

    h.store.expire(id);
    h.service
        .handle_click(&click(
            MODERATOR,
            vec![MOD_ROLE],
            &format!("devzugang:ok:{id}"),
        ))
        .await;
    assert!(without_reads(entries(&h.log)).is_empty());
    assert_eq!(h.store.status(id), "expired");
}

#[tokio::test]
async fn failed_dm_keeps_links_out_of_channel() {
    let h = harness(grant_intent(), true);
    let id = open_grant(&h, MODERATOR).await;
    let reply = h
        .service
        .handle_click(&click(
            MODERATOR,
            vec![MOD_ROLE],
            &format!("devzugang:ok:{id}"),
        ))
        .await;
    assert_eq!(h.store.status(id), "partial");
    let content = reply.content.unwrap_or_default();
    assert!(content.contains("nicht öffentlich"));
    let channel_text: Vec<String> = h
        .bodies
        .lock()
        .map(|b| {
            b.iter()
                .filter(|b| !b.starts_with("DM:"))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    assert!(channel_text.iter().all(|body| !body.contains(SECRET_URL)));
    assert!(!content.contains(SECRET_URL));
}

#[tokio::test]
async fn retry_runs_only_failed_steps() {
    let h = harness(grant_intent(), false);
    if let Ok(mut fail) = h.github.fail_repo.lock() {
        *fail = Some("uplink".into());
    }
    let id = open_grant(&h, MODERATOR).await;
    h.service
        .handle_click(&click(
            MODERATOR,
            vec![MOD_ROLE],
            &format!("devzugang:ok:{id}"),
        ))
        .await;
    assert_eq!(h.store.status(id), "partial");
    if let Ok(mut fail) = h.github.fail_repo.lock() {
        *fail = None;
    }
    clear(&h);
    h.service
        .handle_click(&click(
            MODERATOR,
            vec![MOD_ROLE],
            &format!("devzugang:ok:{id}"),
        ))
        .await;
    assert_eq!(
        without_reads(entries(&h.log)),
        vec!["github.invite uplink max-dev".to_owned()]
    );
    assert_eq!(h.store.status(id), "done");
}

#[test]
fn shipped_config_lists_the_agreed_scope() {
    let config = config();
    assert_eq!(config.guild_id, GUILD);
    assert_eq!(config.dev_role_id, DEV_ROLE);
    assert_eq!(config.owner_user_ids, vec![OWNER]);
    assert_eq!(config.moderator_role_ids, vec![MOD_ROLE]);
    assert_eq!(config.github.repos.len(), 13);
    assert_eq!(
        config.tailscale.machines,
        vec!["v50671-kde".to_owned(), "ionos-linux-rdp".to_owned()]
    );
}

struct FakeMailer {
    broken: AtomicBool,
    sent: Mutex<Vec<(String, String, String)>>,
}

#[async_trait::async_trait]
impl ReminderMailer for FakeMailer {
    async fn send(&self, recipient: &str, subject: &str, body: &str) -> Result<(), String> {
        if self.broken.load(Ordering::SeqCst) {
            return Err("Mailserver nicht erreichbar".into());
        }
        if let Ok(mut sent) = self.sent.lock() {
            sent.push((recipient.into(), subject.into(), body.into()));
        }
        Ok(())
    }
}

fn reminder(expiry: Result<Option<i64>, ApiError>) -> (Arc<TokenReminder>, Arc<FakeMailer>) {
    let mailer = Arc::new(FakeMailer {
        sent: Mutex::default(),
        broken: AtomicBool::new(false),
    });
    let tailscale = Arc::new(FakeTailscale {
        log: Log::default(),
        invites: Mutex::default(),
        expiry,
    });
    let reminder = TokenReminder::new(
        config().reminder,
        Some(tailscale),
        mailer.clone(),
        Arc::new(FakeStore::default()),
    );
    (reminder, mailer)
}

#[tokio::test]
async fn token_reminder_mails_once_inside_the_lead_window() {
    let now = 1_800_000_000;
    let expires = now + 13 * 86_400;
    let (reminder, mailer) = reminder(Ok(Some(expires)));
    assert_eq!(
        reminder.check(now - 2 * 86_400).await,
        ReminderOutcome::NotDue
    );
    assert_eq!(reminder.check(now).await, ReminderOutcome::Sent);
    assert_eq!(
        reminder.check(now + 86_400).await,
        ReminderOutcome::AlreadySent
    );
    let sent = mailer.sent.lock().map(|s| s.clone()).unwrap_or_default();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "info@earlysalty.de");
    assert!(sent[0]
        .2
        .contains("https://login.tailscale.com/admin/settings/keys"));
    assert!(sent[0].2.contains("`tailscale`"));
}

#[tokio::test]
async fn rejected_token_mails_and_failed_delivery_is_retried() {
    let (reminder, mailer) = reminder(Err(ApiError::Rejected(401)));
    mailer.broken.store(true, Ordering::SeqCst);
    assert_eq!(
        reminder.check(1_800_000_000).await,
        ReminderOutcome::Failed("Mailserver nicht erreichbar".into())
    );
    mailer.broken.store(false, Ordering::SeqCst);
    assert_eq!(reminder.check(1_800_000_000).await, ReminderOutcome::Sent);
    assert_eq!(mailer.sent.lock().map(|s| s.len()).unwrap_or_default(), 1);
}

#[test]
fn api_key_id_comes_from_the_token_prefix() {
    assert_eq!(
        super::adapters::api_key_id(&["tskey", "api", "kExample", "secret"].join("-")),
        Some("kExample")
    );
    assert_eq!(
        super::adapters::api_key_id(&["tskey", "auth", "x", "y"].join("-")),
        None
    );
    assert_eq!(super::adapters::api_key_id("tskey-api-"), None);
}

fn new_request(source_message_id: u64) -> NewRequest {
    NewRequest {
        action: Action::Grant,
        guild_id: GUILD,
        channel_id: CHANNEL,
        source_message_id,
        requested_by: MODERATOR,
        target_user_id: TARGET,
        github_login: Some("max-dev".into()),
        github_user_id: Some(42),
        ttl_secs: 600,
    }
}

#[tokio::test]
#[ignore = "requires CENTRAL_TEST_DSN"]
async fn postgres_store_claims_once_expires_and_tracks_grants(
) -> Result<(), Box<dyn std::error::Error>> {
    let db = dl_central_db::testing::test_pool().await?;
    let store = super::store::PgDevAccessStore::new(db.pool().clone());

    let id = store.create(&new_request(1)).await?;
    store.set_prompt(id, 777).await?;
    assert_eq!(store.claim(id, OWNER).await?, Claim::Busy);
    let (first, second) = tokio::join!(store.claim(id, MODERATOR), store.claim(id, MODERATOR));
    let claims = [first?, second?];
    assert_eq!(
        claims
            .iter()
            .filter(|claim| matches!(claim, Claim::Claimed(_)))
            .count(),
        1
    );
    assert!(claims.contains(&Claim::Busy));

    let mut step = StepRecord {
        key: "github:uplink".into(),
        ok: false,
        external_id: None,
        detail: "HTTP 502".into(),
    };
    store.record_step(id, &step).await?;
    store.finish(id, false).await?;
    let Claim::Claimed(request) = store.claim(id, MODERATOR).await? else {
        return Err("partial request must be claimable again".into());
    };
    assert_eq!(request.prompt_message_id, Some(777));
    assert_eq!(request.github_login.as_deref(), Some("max-dev"));
    step.ok = true;
    step.external_id = Some("1006".into());
    store.record_step(id, &step).await?;
    assert_eq!(store.steps(id).await?, vec![step]);
    store.finish(id, true).await?;
    assert_eq!(store.claim(id, MODERATOR).await?, Claim::Busy);

    let expired = store.create(&new_request(2)).await?;
    sqlx::query(
        "UPDATE core.dev_access_requests
            SET created_at = now() - interval '2 hours', expires_at = now() - interval '1 hour'
          WHERE id = $1",
    )
    .bind(expired)
    .execute(db.pool())
    .await?;
    assert_eq!(store.claim(expired, MODERATOR).await?, Claim::Expired);
    assert_eq!(store.claim(expired, MODERATOR).await?, Claim::Expired);
    assert_eq!(store.claim(i64::MAX, MODERATOR).await?, Claim::Missing);

    let older = store.create(&new_request(4)).await?;
    let newer = store.create(&new_request(5)).await?;
    assert!(matches!(
        store.claim(newer, MODERATOR).await?,
        Claim::Claimed(_)
    ));
    assert_eq!(store.claim(older, MODERATOR).await?, Claim::Superseded);

    let cancelled = store.create(&new_request(3)).await?;
    assert!(!store.cancel(cancelled, OWNER).await?);
    assert!(store.cancel(cancelled, MODERATOR).await?);
    assert_eq!(store.claim(cancelled, MODERATOR).await?, Claim::Busy);

    let grant = Grant {
        resource: "github:uplink".into(),
        github_login: Some("max-dev".into()),
        github_user_id: Some(42),
        external_id: Some("1006".into()),
    };
    store.record_grant(TARGET, id, &grant).await?;
    assert_eq!(store.active_grants(TARGET).await?, vec![grant.clone()]);
    store.revoke_grant(TARGET, id, &grant.resource).await?;
    assert!(store.active_grants(TARGET).await?.is_empty());
    store.record_grant(TARGET, id, &grant).await?;
    assert_eq!(store.active_grants(TARGET).await?, vec![grant]);

    assert!(!store.reminder_sent("tailscale:expires:1").await?);
    store.mark_reminder("tailscale:expires:1").await?;
    store.mark_reminder("tailscale:expires:1").await?;
    assert!(store.reminder_sent("tailscale:expires:1").await?);
    Ok(())
}
