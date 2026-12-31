use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dl_community::brain_privacy::BrainPrivacyGate;
use dl_discord::{BridgeInteraction, MessageEvent};
use serde_json::{Map, Value};

use super::config::DevAccessConfig;
use super::ports::{
    Action, ApiError, Claim, DevAccessStore, DiscordAccessPort, DiscordError, ExtractedIntent,
    GithubInvite, GithubPort, GithubUser, Grant, IntentExtractor, LinkDelivery, NewRequest,
    ReminderMailer, Request, StepRecord, StepState, TailscaleInvite, TailscalePort,
};
use super::reminder::{ReminderOutcome, TokenReminder};
use super::service::{DevAccess, PrivacyCheck};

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
    dm_error: Mutex<Option<DiscordError>>,
    role_error: Mutex<Option<DiscordError>>,
    bodies: Arc<Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl DiscordAccessPort for FakeDiscord {
    async fn member_roles(&self, _guild: u64, user: u64) -> Result<Option<Vec<u64>>, DiscordError> {
        push(&self.log, format!("discord.member_roles {user}"));
        Ok(self.roles.get(&user).cloned())
    }
    async fn add_role(&self, _guild: u64, user: u64, role: u64) -> Result<(), DiscordError> {
        push(&self.log, format!("discord.add_role {user} {role}"));
        tokio::task::yield_now().await;
        match self.role_error.lock().ok().and_then(|error| *error) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
    async fn remove_role(&self, _guild: u64, user: u64, role: u64) -> Result<(), DiscordError> {
        push(&self.log, format!("discord.remove_role {user} {role}"));
        match self.role_error.lock().ok().and_then(|error| *error) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
    async fn send_dm(&self, user: u64, text: &str) -> Result<(), DiscordError> {
        push(&self.log, format!("discord.send_dm {user}"));
        if let Ok(mut bodies) = self.bodies.lock() {
            bodies.push(format!("DM:{text}"));
        }
        if let Some(err) = self.dm_error.lock().ok().and_then(|error| *error) {
            return Err(err);
        }
        if self.dm_fails {
            Err(DiscordError::DmClosed)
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
    gone: AtomicBool,
    still_on_repo: AtomicBool,
    repo_missing: AtomicBool,
    lookup_fails: AtomicBool,
}

#[async_trait::async_trait]
impl GithubPort for FakeGithub {
    async fn user(&self, login: &str) -> Result<Option<GithubUser>, ApiError> {
        push(&self.log, format!("github.user {login}"));
        if self.lookup_fails.load(Ordering::SeqCst) {
            return Err(ApiError::Failed("HTTP 502".into()));
        }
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
        if self.lookup_fails.load(Ordering::SeqCst) {
            return Err(ApiError::Failed("HTTP 502".into()));
        }
        if self.gone.load(Ordering::SeqCst) {
            return Ok(None);
        }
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
        if self.repo_missing.load(Ordering::SeqCst) {
            return Err(ApiError::NotFound);
        }
        Ok(vec![77])
    }
    async fn account_on_repo(&self, repo: &str, user_id: u64) -> Result<bool, ApiError> {
        push(
            &self.log,
            format!("github.account_on_repo {repo} {user_id}"),
        );
        Ok(self.still_on_repo.load(Ordering::SeqCst))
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
    fail_device: Mutex<Option<String>>,
    invite_unknown: AtomicBool,
}

#[async_trait::async_trait]
impl TailscalePort for FakeTailscale {
    async fn device_id(&self, machine: &str) -> Result<String, ApiError> {
        push(&self.log, format!("tailscale.device_id {machine}"));
        let fail = self
            .fail_device
            .lock()
            .map(|f| f.clone())
            .unwrap_or_default();
        if fail.as_deref() == Some(machine) {
            return Err(ApiError::NotFound);
        }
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
        if self.invite_unknown.load(Ordering::SeqCst) {
            return Err(ApiError::InviteUnknown);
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
    async fn device_invites(&self, device: &str) -> Result<Vec<TailscaleInvite>, ApiError> {
        push(&self.log, format!("tailscale.device_invites {device}"));
        Ok(self
            .invites
            .lock()
            .map(|i| i.values().cloned().collect())
            .unwrap_or_default())
    }
    async fn token_expiry(&self) -> Result<Option<i64>, ApiError> {
        push(&self.log, "tailscale.token_expiry".into());
        self.expiry.clone()
    }
}

struct FakeIntent {
    log: Log,
    answer: Option<ExtractedIntent>,
    delay: Duration,
}

#[async_trait::async_trait]
impl IntentExtractor for FakeIntent {
    async fn extract(&self, text: &str) -> Option<ExtractedIntent> {
        push(&self.log, format!("ai.extract {text}"));
        tokio::time::sleep(self.delay).await;
        self.answer.clone()
    }
}

struct FakeGate {
    log: Log,
    answer: Mutex<Result<bool, String>>,
}

#[async_trait::async_trait]
impl BrainPrivacyGate for FakeGate {
    async fn withheld(&self, user_id: u64) -> Result<bool, String> {
        push(&self.log, format!("privacy.withheld {user_id}"));
        self.answer
            .lock()
            .map(|answer| answer.clone())
            .unwrap_or_else(|_| Err("poisoned".into()))
    }
}

struct Entry {
    request: Request,
    status: String,
    expired: bool,
    confirmed: bool,
    claimed_at: tokio::time::Instant,
}

#[derive(Default)]
struct StoreState {
    next_id: i64,
    requests: HashMap<i64, Entry>,
    steps: HashMap<i64, Vec<StepRecord>>,
    grants: HashMap<(u64, String), Grant>,
    reminders: Vec<String>,
    holds_left: Option<u32>,
    fail_writes: bool,
    cancel_answer_lost: bool,
    claim_answer_lost: bool,
    revoke_answer_lost: bool,
    mark_answers_lost: u32,
    fail_clear: bool,
    fail_sent: bool,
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
                entry.expired = true;
            }
        });
    }

    fn status(&self, id: i64) -> String {
        self.with(|state| state.requests.get(&id).map(|r| r.status.clone()))
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn grant_count(&self) -> usize {
        self.with(|state| state.grants.len()).unwrap_or_default()
    }

    fn fail_writes(&self, fail: bool) {
        let _ = self.with(|state| state.fail_writes = fail);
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
                claim: 0,
                cancelled: false,
            };
            state.requests.insert(
                state.next_id,
                Entry {
                    request,
                    status: "pending".into(),
                    expired: false,
                    confirmed: false,
                    claimed_at: tokio::time::Instant::now(),
                },
            );
            state.next_id
        })
    }
    async fn set_prompt(&self, id: i64, message_id: u64) -> Result<(), String> {
        self.with(|state| {
            if let Some(entry) = state.requests.get_mut(&id) {
                entry.request.prompt_message_id = Some(message_id);
            }
        })
    }
    async fn get(&self, id: i64) -> Result<Option<Request>, String> {
        self.with(|state| state.requests.get(&id).map(|entry| entry.request.clone()))
    }
    async fn claim(&self, id: i64, clicker: u64) -> Result<Claim, String> {
        self.with(|state| {
            let Some(target) = state
                .requests
                .get(&id)
                .map(|entry| entry.request.target_user_id)
            else {
                return Claim::Missing;
            };
            let same_target =
                |entry: &Entry| entry.request.target_user_id == target && entry.request.id != id;
            if state
                .requests
                .values()
                .any(|other| same_target(other) && other.request.id > id && other.confirmed)
            {
                return Claim::Superseded;
            }
            let busy = state
                .requests
                .values()
                .any(|other| same_target(other) && other.status == "running");
            let Some(entry) = state.requests.get_mut(&id) else {
                return Claim::Missing;
            };
            if entry.request.requested_by != clicker {
                return Claim::Busy;
            }
            if entry.status == "expired" || (entry.status == "pending" && entry.expired) {
                entry.status = "expired".into();
                return Claim::Expired;
            }
            if entry.status != "pending" && entry.status != "partial" {
                return Claim::Busy;
            }
            if busy {
                return Claim::TargetBusy;
            }
            entry.status = "running".into();
            entry.confirmed = true;
            entry.claimed_at = tokio::time::Instant::now();
            entry.request.claim += 1;
            Claim::Claimed(entry.request.clone())
        })
        .and_then(|claim| {
            let lost = self.with(|state| std::mem::take(&mut state.claim_answer_lost))?;
            if lost {
                Err("Verbindung weg".to_owned())
            } else {
                Ok(claim)
            }
        })
    }
    async fn cancel(&self, id: i64, clicker: u64) -> Result<bool, String> {
        self.with(|state| {
            let cancelled = match state.requests.get_mut(&id) {
                Some(entry)
                    if entry.request.requested_by == clicker && entry.status == "pending" =>
                {
                    entry.status = "cancelled".into();
                    entry.request.cancelled = true;
                    true
                }
                _ => false,
            };
            if std::mem::take(&mut state.cancel_answer_lost) {
                return Err("Verbindung weg".to_owned());
            }
            Ok(cancelled)
        })?
    }
    async fn steps(&self, id: i64) -> Result<Vec<StepRecord>, String> {
        self.with(|state| state.steps.get(&id).cloned().unwrap_or_default())
    }
    async fn record_step(&self, id: i64, step: &StepRecord) -> Result<(), String> {
        self.with(|state| {
            let steps = state.steps.entry(id).or_default();
            let kept = steps
                .iter()
                .find(|existing| existing.key == step.key)
                .and_then(|existing| existing.external_id.clone());
            steps.retain(|existing| existing.key != step.key);
            steps.push(StepRecord {
                external_id: step.external_id.clone().or(kept),
                ..step.clone()
            });
        })
    }
    async fn hold(&self, id: i64, claim: i64) -> Result<bool, String> {
        self.with(|state| {
            let taken_over = match state.holds_left.as_mut() {
                Some(0) => true,
                Some(left) => {
                    *left -= 1;
                    false
                }
                None => false,
            };
            let Some(entry) = state.requests.get_mut(&id) else {
                return false;
            };
            if taken_over {
                entry.request.claim += 1;
                state.holds_left = None;
            }
            entry.status == "running" && entry.request.claim == claim
        })
    }
    async fn finish(&self, id: i64, claim: i64, complete: bool) -> Result<bool, String> {
        self.with(|state| match state.requests.get_mut(&id) {
            Some(entry) if entry.status == "running" && entry.request.claim == claim => {
                entry.status = if complete { "done" } else { "partial" }.into();
                true
            }
            _ => false,
        })
    }
    async fn release_running(
        &self,
        older_than: Duration,
        target: Option<u64>,
    ) -> Result<Vec<Request>, String> {
        self.with(|state| {
            state
                .requests
                .values_mut()
                .filter(|entry| {
                    entry.status == "running"
                        && entry.claimed_at.elapsed() >= older_than
                        && target.is_none_or(|target| entry.request.target_user_id == target)
                })
                .map(|entry| {
                    entry.status = "partial".into();
                    entry.request.claim += 1;
                    entry.request.clone()
                })
                .collect()
        })
    }
    async fn mark_link_sent(
        &self,
        target: u64,
        resource: &str,
        external_id: &str,
    ) -> Result<(), String> {
        self.with(|state| {
            if state.fail_sent {
                return Err("write failed".to_owned());
            }
            if let Some(grant) = state.grants.get_mut(&(target, resource.to_owned())) {
                if grant.external_id.as_deref() == Some(external_id) {
                    grant.link_delivery = LinkDelivery::Sent;
                }
            }
            Ok(())
        })?
    }
    async fn mark_link_uncertain(
        &self,
        target: u64,
        resource: &str,
        external_id: &str,
        request_id: i64,
    ) -> Result<(), String> {
        self.with(|state| {
            if let Some(grant) = state.grants.get_mut(&(target, resource.to_owned())) {
                if grant.external_id.as_deref() == Some(external_id)
                    && grant.link_delivery != LinkDelivery::Sent
                {
                    grant.link_delivery = LinkDelivery::Uncertain { request_id };
                }
            }
            if state.mark_answers_lost > 0 {
                state.mark_answers_lost -= 1;
                return Err("answer lost".to_owned());
            }
            Ok(())
        })?
    }
    async fn clear_link_uncertain(
        &self,
        target: u64,
        resource: &str,
        external_id: &str,
        request_id: i64,
    ) -> Result<(), String> {
        self.with(|state| {
            if state.fail_clear {
                return Err("write failed".to_owned());
            }
            if let Some(grant) = state.grants.get_mut(&(target, resource.to_owned())) {
                if grant.external_id.as_deref() == Some(external_id)
                    && grant.link_delivery == (LinkDelivery::Uncertain { request_id })
                {
                    grant.link_delivery = LinkDelivery::Pending;
                }
            }
            Ok(())
        })?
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
            if state.fail_writes {
                return Err("Datenbank weg".to_owned());
            }
            state
                .grants
                .insert((target, grant.resource.clone()), grant.clone());
            Ok(())
        })?
    }
    async fn revoke_grant(&self, target: u64, _id: i64, resource: &str) -> Result<(), String> {
        self.with(|state| {
            if state.fail_writes {
                return Err("Datenbank weg".to_owned());
            }
            state.grants.remove(&(target, resource.to_owned()));
            if state.revoke_answer_lost {
                return Err("Verbindung weg".to_owned());
            }
            Ok(())
        })?
    }
    async fn account_holder(
        &self,
        github_user_id: u64,
        except_target: u64,
    ) -> Result<Option<u64>, String> {
        self.with(|state| {
            state
                .grants
                .iter()
                .find(|((target, _), grant)| {
                    *target != except_target && grant.github_user_id == Some(github_user_id)
                })
                .map(|((target, _), _)| *target)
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
    discord: Arc<FakeDiscord>,
    github: Arc<FakeGithub>,
    tailscale: Arc<FakeTailscale>,
    gate: Arc<FakeGate>,
}

fn config() -> DevAccessConfig {
    let raw = include_str!("../../../../../assets/dev_access.toml");
    match DevAccessConfig::parse(raw) {
        Ok(config) => config,
        Err(err) => panic!("config: {err}"),
    }
}

fn discord_with(
    log: &Log,
    bodies: &Arc<Mutex<Vec<String>>>,
    target_roles: Vec<u64>,
    dm_fails: bool,
) -> Arc<FakeDiscord> {
    Arc::new(FakeDiscord {
        log: log.clone(),
        roles: HashMap::from([
            (MODERATOR, vec![MOD_ROLE]),
            (STRANGER, vec![]),
            (TARGET, target_roles),
        ]),
        dm_fails,
        dm_error: Mutex::new(None),
        role_error: Mutex::new(None),
        bodies: bodies.clone(),
    })
}

fn build(h: &Harness, answer: Option<ExtractedIntent>, delay: Duration) -> Arc<DevAccess> {
    DevAccess::new(
        Arc::new(config()),
        h.discord.clone(),
        Some(h.github.clone()),
        Some(h.tailscale.clone()),
        Some(Arc::new(FakeIntent {
            log: h.log.clone(),
            answer,
            delay,
        })),
        h.store.clone(),
        PrivacyCheck {
            gate: h.gate.clone(),
            budget: Duration::from_secs(1),
        },
    )
}

fn harness(answer: ExtractedIntent, dm_fails: bool) -> Harness {
    let log: Log = Arc::default();
    let bodies: Arc<Mutex<Vec<String>>> = Arc::default();
    let discord = discord_with(&log, &bodies, vec![], dm_fails);
    let github = Arc::new(FakeGithub {
        log: log.clone(),
        fail_repo: Mutex::new(None),
        renamed: Mutex::new(None),
        gone: AtomicBool::new(false),
        still_on_repo: AtomicBool::new(false),
        repo_missing: AtomicBool::new(false),
        lookup_fails: AtomicBool::new(false),
    });
    let tailscale = Arc::new(FakeTailscale {
        log: log.clone(),
        invites: Mutex::default(),
        expiry: Ok(None),
        fail_device: Mutex::new(None),
        invite_unknown: AtomicBool::new(false),
    });
    let gate = Arc::new(FakeGate {
        log: log.clone(),
        answer: Mutex::new(Ok(false)),
    });
    let store = Arc::new(FakeStore::default());
    let service = DevAccess::new(
        Arc::new(config()),
        discord.clone(),
        Some(github.clone()),
        Some(tailscale.clone()),
        Some(Arc::new(FakeIntent {
            log: log.clone(),
            answer: Some(answer),
            delay: Duration::ZERO,
        })),
        store.clone(),
        PrivacyCheck {
            gate: gate.clone(),
            budget: Duration::from_secs(1),
        },
    );
    Harness {
        service,
        log,
        bodies,
        store,
        discord,
        github,
        tailscale,
        gate,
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
    for repo in repos() {
        calls.push("github.login_by_id 42".into());
        calls.push(format!("github.invite {repo} max-dev"));
    }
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
            format!("privacy.withheld {MODERATOR}"),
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
    let service = intent_service(&h, revoke_intent());
    clear(&h);
    assert!(
        service
            .handle_message(&message(OWNER, &revoke_text()), BOT)
            .await
    );
    let id = latest(&h);
    assert_eq!(
        without_reads(entries(&h.log)),
        vec![
            format!("privacy.withheld {OWNER}"),
            format!("ai.extract nimm <@{TARGET}> die Dev-Rechte weg"),
            "github.login_by_id 42".into(),
        ]
    );
    clear(&h);
    service
        .handle_click(&click(OWNER, vec![], &format!("devzugang:ok:{id}")))
        .await;
    let mut expected = vec![format!("discord.remove_role {TARGET} {DEV_ROLE}")];
    for repo in repos() {
        expected.push("github.login_by_id 42".into());
        expected.push(format!("github.pending_invitations {repo} max-dev"));
        expected.push(format!("github.delete_invitation {repo} 77"));
        expected.push(format!("github.remove_collaborator {repo} max-dev"));
    }
    for machine in ["v50671-kde", "ionos-linux-rdp"] {
        expected.push(format!("tailscale.invite inv-dev-{machine}"));
        expected.push(format!("tailscale.delete_invite inv-dev-{machine}"));
        expected.push(format!("tailscale.device_id {machine}"));
        expected.push(format!("tailscale.device_invites dev-{machine}"));
    }
    assert_eq!(without_reads(entries(&h.log)), expected);
    assert_eq!(h.store.status(id), "done");
    assert_eq!(h.store.grant_count(), 0);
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
    let discord = discord_with(&h.log, &h.bodies, vec![DEV_ROLE], false);
    if let (Ok(source), Ok(mut copy)) = (h.discord.role_error.lock(), discord.role_error.lock()) {
        *copy = *source;
    }
    let target_has_role = Harness {
        service: h.service.clone(),
        log: h.log.clone(),
        bodies: h.bodies.clone(),
        store: h.store.clone(),
        discord,
        github: h.github.clone(),
        tailscale: h.tailscale.clone(),
        gate: h.gate.clone(),
    };
    build(&target_has_role, Some(answer), Duration::ZERO)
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
async fn an_unknown_invite_outcome_is_named_and_never_repeated() {
    let h = harness(grant_intent(), false);
    h.tailscale.invite_unknown.store(true, Ordering::SeqCst);
    if let Ok(mut fail) = h.github.fail_repo.lock() {
        *fail = Some("uplink".into());
    }
    let id = open_grant(&h, OWNER).await;
    let reply = press(&h, &h.service, id).await;
    assert!(reply.contains("unklar, ob die Einladung erstellt wurde"));
    assert_eq!(calls(&h, "tailscale.create_invite").len(), 2);
    assert_eq!(h.store.status(id), "partial");
    let reply = press(&h, &h.service, id).await;
    assert!(reply.contains("unklar, ob die Einladung erstellt wurde"));
    assert!(calls(&h, "tailscale.create_invite").is_empty());
}

#[tokio::test]
async fn the_tailscale_client_separates_refused_from_unknown_invites() {
    for (status, body, unknown) in [
        (502, "", true),
        (200, "kaputt", true),
        (200, "[]", true),
        (403, "", false),
    ] {
        let app = axum::Router::new().fallback(move || async move {
            let status = axum::http::StatusCode::from_u16(status).expect("status");
            (status, body)
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind tailscale mock");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client = super::adapters::TailscaleHttp::new(
            &base,
            "-",
            "fixture".into(),
            Duration::from_secs(5),
        )
        .expect("client");
        let outcome = client.create_invite("dev").await;
        assert_eq!(outcome == Err(ApiError::InviteUnknown), unknown, "{status}");
        assert!(outcome.is_err());
        server.abort();
    }
}

#[tokio::test]
async fn an_unknown_dm_outcome_is_not_reported_as_unsent() {
    let h = harness(grant_intent(), false);
    if let Ok(mut dm_error) = h.discord.dm_error.lock() {
        *dm_error = Some(DiscordError::Uncertain);
    }
    let id = open_grant(&h, OWNER).await;
    let reply = press(&h, &h.service, id).await;
    assert!(reply.contains("DM-Zustellung"));
    assert!(reply.contains("ist unklar"));
    assert!(!reply.contains("ging nicht raus"));
    assert!(!reply.contains(SECRET_URL));
    assert_eq!(h.store.status(id), "done");
    assert_eq!(calls(&h, "discord.send_dm").len(), 1);
}

#[tokio::test]
async fn a_cancel_with_a_lost_answer_is_confirmed_on_the_next_click() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    let _ = h.store.with(|state| state.cancel_answer_lost = true);
    let cancel = click(OWNER, vec![], &format!("devzugang:no:{id}"));
    let reply = h.service.handle_click(&cancel).await;
    assert!(reply.content.unwrap_or_default().contains("unklar"));
    let reply = h.service.handle_click(&cancel).await;
    assert_eq!(reply.content.as_deref(), Some("Abgebrochen."));
    assert!(last_body(&h).contains("abgebrochen"));
}

#[tokio::test]
async fn a_grant_retry_repeats_failed_steps_without_a_second_link() {
    let h = harness(grant_intent(), false);
    if let Ok(mut fail) = h.github.fail_repo.lock() {
        *fail = Some("uplink".into());
    }
    let id = open_grant(&h, MODERATOR).await;
    confirm_as_moderator(&h, id).await;
    assert_eq!(h.store.status(id), "partial");
    if let Ok(mut fail) = h.github.fail_repo.lock() {
        *fail = None;
    }
    clear(&h);
    confirm_as_moderator(&h, id).await;
    assert_eq!(
        calls(&h, "github.invite"),
        vec!["github.invite uplink max-dev".to_owned()]
    );
    assert!(calls(&h, "tailscale.create_invite").is_empty());
    assert!(calls(&h, "discord.send_dm").is_empty());
    assert_eq!(h.store.status(id), "done");
}

async fn confirm_as_moderator(h: &Harness, id: i64) {
    h.service
        .handle_click(&click(
            MODERATOR,
            vec![MOD_ROLE],
            &format!("devzugang:ok:{id}"),
        ))
        .await;
}

fn last_body(h: &Harness) -> String {
    h.bodies
        .lock()
        .map(|bodies| bodies.last().cloned().unwrap_or_default())
        .unwrap_or_default()
}

fn dms(h: &Harness) -> Vec<String> {
    h.bodies
        .lock()
        .map(|bodies| {
            bodies
                .iter()
                .filter(|body| body.starts_with("DM:"))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

async fn press(h: &Harness, service: &Arc<DevAccess>, id: i64) -> String {
    clear(h);
    service
        .handle_click(&click(OWNER, vec![], &format!("devzugang:ok:{id}")))
        .await
        .content
        .unwrap_or_default()
}

fn calls(h: &Harness, prefix: &str) -> Vec<String> {
    entries(&h.log)
        .into_iter()
        .filter(|entry| entry.starts_with(prefix))
        .collect()
}

#[tokio::test]
async fn two_confirms_for_one_person_never_run_together() {
    let h = harness(grant_intent(), false);
    let first = open_grant(&h, OWNER).await;
    let second = open_grant(&h, OWNER).await;
    clear(&h);
    let first_click = click(OWNER, vec![], &format!("devzugang:ok:{first}"));
    let second_click = click(OWNER, vec![], &format!("devzugang:ok:{second}"));
    let (one, two) = tokio::join!(
        h.service.handle_click(&first_click),
        h.service.handle_click(&second_click)
    );
    assert!(one.content.unwrap_or_default().contains("vergeben"));
    assert!(two
        .content
        .unwrap_or_default()
        .contains("läuft gerade schon eine andere Anfrage"));
    assert_eq!(calls(&h, "discord.add_role").len(), 1);
    assert_eq!(h.store.status(first), "done");
    assert_eq!(h.store.status(second), "pending");
    press(&h, &h.service, second).await;
    assert_eq!(h.store.status(second), "done");
}

#[tokio::test]
async fn a_taken_over_run_stops_before_its_next_outside_call() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    let _ = h.store.with(|state| state.holds_left = Some(2));
    let reply = press(&h, &h.service, id).await;
    assert!(reply.contains("abgebrochen"));
    assert_eq!(calls(&h, "discord.add_role").len(), 1);
    assert!(calls(&h, "github.").is_empty());
    assert!(calls(&h, "tailscale.").is_empty());
    assert_eq!(h.store.status(id), "running");
}

#[tokio::test]
async fn an_interrupted_run_gets_its_retry_button_back() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    assert!(matches!(
        h.store.claim(id, OWNER).await,
        Ok(Claim::Claimed(_))
    ));
    clear(&h);
    h.service
        .recover(Duration::ZERO, None, &mut Vec::new())
        .await;
    assert_eq!(h.store.status(id), "partial");
    assert_eq!(calls(&h, "discord.edit").len(), 1);
    assert!(last_body(&h).contains("Erneut versuchen"));
    press(&h, &h.service, id).await;
    assert_eq!(h.store.status(id), "done");
}

#[tokio::test]
async fn revoke_covers_recorded_grants_the_config_no_longer_lists() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    confirm(&h, id).await;
    for (resource, login, user_id, external) in [
        ("github:old-repo", Some("max-dev"), Some(42), "1"),
        ("tailscale:old-box", None, None, "inv-old"),
    ] {
        let grant = Grant {
            resource: resource.into(),
            github_login: login.map(str::to_owned),
            github_user_id: user_id,
            external_id: Some(external.into()),
            link_delivery: LinkDelivery::Pending,
            prior_share_unknown: false,
        };
        assert!(h.store.record_grant(TARGET, id, &grant).await.is_ok());
    }
    let service = intent_service(&h, revoke_intent());
    assert!(
        service
            .handle_message(&message(OWNER, &revoke_text()), BOT)
            .await
    );
    assert!(last_body(&h).contains("old-repo"));
    assert!(last_body(&h).contains("old-box"));
    let revoke = latest(&h);
    press(&h, &service, revoke).await;
    assert!(calls(&h, "github.remove_collaborator")
        .contains(&"github.remove_collaborator old-repo max-dev".to_owned()));
    assert!(calls(&h, "tailscale.delete_invite")
        .contains(&"tailscale.delete_invite inv-old".to_owned()));
    assert_eq!(h.store.grant_count(), 0);
    let service = intent_service(
        &h,
        ExtractedIntent {
            action: Some(Action::Grant),
            github_login: Some("other-dev".into()),
        },
    );
    let text = format!("<@{BOT}> gib <@{TARGET}> Dev-Rechte GitHub other-dev");
    assert!(service.handle_message(&message(OWNER, &text), BOT).await);
    assert_eq!(latest(&h), revoke + 1);
}

async fn granted_then_revoke(h: &Harness) -> (Arc<DevAccess>, i64) {
    let id = open_grant(h, OWNER).await;
    confirm(h, id).await;
    open_revoke(h).await
}

async fn open_revoke(h: &Harness) -> (Arc<DevAccess>, i64) {
    let service = intent_service(h, revoke_intent());
    assert!(
        service
            .handle_message(&message(OWNER, &revoke_text()), BOT)
            .await
    );
    let id = latest(h);
    (service, id)
}

#[tokio::test]
async fn a_vanished_github_account_without_access_closes_the_grant() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    confirm(&h, id).await;
    h.github.gone.store(true, Ordering::SeqCst);
    let (service, revoke) = open_revoke(&h).await;
    let reply = press(&h, &service, revoke).await;
    assert!(reply.contains("Konto nicht mehr abrufbar"));
    assert_eq!(calls(&h, "github.account_on_repo").len(), repos().len());
    assert!(calls(&h, "github.remove_collaborator").is_empty());
    assert_eq!(h.store.status(revoke), "done");
    assert_eq!(h.store.grant_count(), 0);
}

#[tokio::test]
async fn a_hidden_github_account_with_access_stays_a_visible_failure() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    confirm(&h, id).await;
    h.github.gone.store(true, Ordering::SeqCst);
    h.github.still_on_repo.store(true, Ordering::SeqCst);
    let (service, revoke) = open_revoke(&h).await;
    let reply = press(&h, &service, revoke).await;
    assert!(reply.contains("von Hand entfernen"));
    assert_eq!(h.store.status(revoke), "partial");
    assert_eq!(h.store.grant_count(), repos().len());
}

#[tokio::test]
async fn a_missing_repo_is_manual_and_does_not_block_later_grants() {
    let h = harness(grant_intent(), false);
    let (service, revoke) = granted_then_revoke(&h).await;
    h.github.repo_missing.store(true, Ordering::SeqCst);
    let reply = press(&h, &service, revoke).await;
    assert!(reply.contains("GitHub findet das Repo nicht"));
    assert!(repos().iter().all(|repo| reply.contains(repo.as_str())));
    assert!(reply.chars().count() <= 2000);
    assert!(!reply.contains("Erneut versuchen"));
    assert_eq!(h.store.status(revoke), "done");
    assert_eq!(h.store.grant_count(), 0);
}

#[tokio::test]
async fn a_failed_name_lookup_does_not_stop_a_revoke() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    confirm(&h, id).await;
    h.github.lookup_fails.store(true, Ordering::SeqCst);
    let (service, revoke) = open_revoke(&h).await;
    assert_eq!(revoke, id + 1);
    press(&h, &service, revoke).await;
    assert_eq!(calls(&h, "discord.remove_role").len(), 1);
    assert_eq!(calls(&h, "tailscale.delete_invite").len(), 2);
    assert_eq!(h.store.status(revoke), "partial");
}

#[tokio::test]
async fn an_unchecked_name_opens_no_revoke() {
    let h = harness(grant_intent(), false);
    h.github.lookup_fails.store(true, Ordering::SeqCst);
    let service = intent_service(
        &h,
        ExtractedIntent {
            action: Some(Action::Revoke),
            github_login: Some("max-dev".into()),
        },
    );
    let text = format!("{}, GitHub max-dev", revoke_text());
    assert!(service.handle_message(&message(OWNER, &text), BOT).await);
    assert_eq!(latest(&h), 0);
    assert!(last_body(&h).contains("ohne GitHub-Namen"));
}

#[tokio::test]
async fn an_accepted_invite_is_never_reported_as_removed() {
    let h = harness(grant_intent(), false);
    let (service, revoke) = granted_then_revoke(&h).await;
    if let Ok(mut invites) = h.tailscale.invites.lock() {
        if let Some(invite) = invites.get_mut("inv-dev-v50671-kde") {
            invite.accepted = true;
        }
    }
    let reply = press(&h, &service, revoke).await;
    assert!(reply.contains("⚠️ Tailscale v50671-kde: Einladung gelöscht. Sie war schon angenommen"));
    assert!(reply.contains("✅ Tailscale ionos-linux-rdp"));
    assert_eq!(h.store.status(revoke), "done");
    assert_eq!(h.store.grant_count(), 0);
}

#[tokio::test]
async fn a_vanished_invite_gets_a_new_link_and_stays_unconfirmed_on_revoke() {
    let h = harness(grant_intent(), true);
    let id = open_grant(&h, OWNER).await;
    confirm(&h, id).await;
    assert_eq!(h.store.status(id), "partial");
    if let Ok(mut invites) = h.tailscale.invites.lock() {
        invites.remove("inv-dev-ionos-linux-rdp");
    }
    let service = intent_service(&h, grant_intent());
    press(&h, &service, id).await;
    assert_eq!(h.store.status(id), "done");
    assert_eq!(
        calls(&h, "tailscale.create_invite"),
        vec!["tailscale.create_invite dev-ionos-linux-rdp".to_owned()]
    );
    assert!(dms(&h)
        .last()
        .is_some_and(|dm| dm.contains("geheim-dev-ionos-linux-rdp")));
    let (service, revoke) = open_revoke(&h).await;
    let reply = press(&h, &service, revoke).await;
    assert!(reply.contains("⚠️ Tailscale ionos-linux-rdp: ob eine Einladung angenommen wurde"));
    assert!(reply.contains("✅ Tailscale v50671-kde"));
}

#[tokio::test]
async fn role_errors_name_their_real_cause() {
    for (error, text, status) in [
        (
            DiscordError::MemberGone,
            "nicht mehr auf dem Server",
            "done",
        ),
        (DiscordError::Forbidden, "Rollen verwalten", "partial"),
        (
            DiscordError::Temporary,
            "unklar, ob die Rolle vergeben wurde",
            "partial",
        ),
    ] {
        let h = harness(grant_intent(), false);
        if let Ok(mut role_error) = h.discord.role_error.lock() {
            *role_error = Some(error);
        }
        let id = open_grant(&h, OWNER).await;
        let reply = press(&h, &h.service, id).await;
        assert!(reply.contains(text), "{reply}");
        assert_eq!(h.store.status(id), status);
    }
}

#[tokio::test]
async fn an_unanswered_role_removal_is_reported_as_unknown() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    press(&h, &h.service, id).await;
    if let Ok(mut role_error) = h.discord.role_error.lock() {
        *role_error = Some(DiscordError::Temporary);
    }
    let (service, revoke) = open_revoke(&h).await;
    let reply = press(&h, &service, revoke).await;
    assert!(
        reply.contains("unklar, ob die Rolle entfernt wurde"),
        "{reply}"
    );
    assert!(!reply.contains("Rolle nicht entfernt"), "{reply}");
}

#[tokio::test]
async fn a_claim_with_a_lost_answer_is_not_reported_as_a_read_error() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    let _ = h.store.with(|state| state.claim_answer_lost = true);
    let reply = press(&h, &h.service, id).await;
    assert!(
        reply.contains("unklar, ob die Anfrage gestartet wurde"),
        "{reply}"
    );
    assert_eq!(h.store.status(id), "running");
}

#[tokio::test]
async fn the_repo_owner_needs_no_invitation() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    if let Ok(mut renamed) = h.github.renamed.lock() {
        *renamed = Some("earlysalty".into());
    }
    let reply = press(&h, &h.service, id).await;
    assert!(reply.contains("Zugriff besteht schon"));
    assert!(calls(&h, "github.invite").is_empty());
    assert_eq!(h.store.status(id), "done");
}

#[tokio::test]
async fn one_github_account_belongs_to_one_person() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    confirm(&h, id).await;
    let text = format!("<@{BOT}> gib <@{STRANGER}> Dev-Rechte, GitHub Name max-dev");
    assert!(h.service.handle_message(&message(OWNER, &text), BOT).await);
    assert_eq!(latest(&h), id);
    assert!(last_body(&h).contains("schon für"));
}

#[tokio::test]
async fn revoke_without_stored_grant_follows_the_id_of_the_request() {
    let h = harness(revoke_intent(), false);
    let service = intent_service(
        &h,
        ExtractedIntent {
            action: Some(Action::Revoke),
            github_login: Some("max-dev".into()),
        },
    );
    let text = format!("<@{BOT}> nimm <@{TARGET}> die Dev-Rechte weg, GitHub max-dev");
    assert!(service.handle_message(&message(OWNER, &text), BOT).await);
    if let Ok(mut renamed) = h.github.renamed.lock() {
        *renamed = Some("renamed-dev".into());
    }
    let id = latest(&h);
    let reply = press(&h, &service, id).await;
    let removed = calls(&h, "github.remove_collaborator");
    assert_eq!(removed.len(), repos().len());
    assert!(removed.iter().all(|entry| entry.ends_with(" renamed-dev")));
    assert!(reply.contains("⚠️ Tailscale v50671-kde"));
    assert!(reply.contains("nicht vollständig bestätigt"));
    assert!(!reply.contains("entzogen.**"));
    assert!(!reply.contains("Erneut versuchen"));
    assert!(!last_body(&h).contains("Erneut versuchen"));
    assert_eq!(h.store.status(id), "done");
}

#[tokio::test]
async fn a_grant_retry_uses_the_current_login() {
    let h = harness(grant_intent(), false);
    if let Ok(mut fail) = h.github.fail_repo.lock() {
        *fail = Some("uplink".into());
    }
    let id = open_grant(&h, OWNER).await;
    confirm(&h, id).await;
    if let Ok(mut fail) = h.github.fail_repo.lock() {
        *fail = None;
    }
    if let Ok(mut renamed) = h.github.renamed.lock() {
        *renamed = Some("renamed-dev".into());
    }
    press(&h, &h.service, id).await;
    assert_eq!(
        calls(&h, "github.invite"),
        vec!["github.invite uplink renamed-dev".to_owned()]
    );
    assert!(calls(&h, "discord.send_dm").is_empty());
}

#[tokio::test]
async fn a_retry_sends_only_new_invite_links() {
    let h = harness(grant_intent(), false);
    if let Ok(mut fail) = h.tailscale.fail_device.lock() {
        *fail = Some("ionos-linux-rdp".into());
    }
    let id = open_grant(&h, OWNER).await;
    confirm(&h, id).await;
    if let Ok(mut fail) = h.tailscale.fail_device.lock() {
        *fail = None;
    }
    press(&h, &h.service, id).await;
    let dms = dms(&h);
    assert_eq!(dms.len(), 2);
    assert!(dms[0].contains("geheim-dev-v50671-kde"));
    assert!(dms[1].contains("geheim-dev-ionos-linux-rdp"));
    assert!(!dms[1].contains("geheim-dev-v50671-kde"));
    assert_eq!(h.store.status(id), "done");
}

#[tokio::test]
async fn failed_database_writes_are_not_reported_as_success() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    h.store.fail_writes(true);
    let reply = press(&h, &h.service, id).await;
    assert!(reply.contains("nicht bestätigt"));
    assert_eq!(calls(&h, "tailscale.delete_invite").len(), 2);
    assert!(calls(&h, "discord.send_dm").is_empty());
    assert_eq!(h.store.status(id), "partial");
    h.store.fail_writes(false);
    press(&h, &h.service, id).await;
    assert_eq!(h.store.status(id), "done");
    h.store.fail_writes(true);
    let service = intent_service(&h, revoke_intent());
    assert!(
        service
            .handle_message(&message(OWNER, &revoke_text()), BOT)
            .await
    );
    let revoke = latest(&h);
    let reply = press(&h, &service, revoke).await;
    assert!(reply.contains("nicht bestätigt"));
    assert_eq!(h.store.status(revoke), "partial");
}

#[tokio::test]
async fn a_stored_revocation_with_a_lost_answer_is_complete() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    confirm(&h, id).await;
    let _ = h.store.with(|state| state.revoke_answer_lost = true);
    let (service, revoke) = open_revoke(&h).await;
    let reply = press(&h, &service, revoke).await;
    assert!(!reply.contains("nicht bestätigt"), "{reply}");
    assert!(
        !reply.contains("keine vom Bot erstellte Freigabe"),
        "{reply}"
    );
}

#[tokio::test]
async fn ordinary_messages_go_to_the_brain_without_any_call() {
    let h = harness(grant_intent(), false);
    for text in [
        format!("<@{BOT}> was läuft auf dem dev server von <@{TARGET}>?"),
        format!("<@{BOT}> wie bekomme ich Dev-Rechte?"),
        format!("<@{BOT}> gib mir ein Build für den Helden"),
        format!("<@{BOT}> was ist device access bei <@{TARGET}>?"),
    ] {
        assert!(
            !h.service
                .handle_message(&message(MODERATOR, &text), BOT)
                .await,
            "{text}"
        );
    }
    assert!(entries(&h.log).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_failed_or_slow_extraction_is_answered_in_german() {
    let h = harness(grant_intent(), false);
    for (answer, delay) in [
        (None, Duration::ZERO),
        (Some(grant_intent()), config().intent_timeout() * 2),
    ] {
        let service = build(&h, answer, delay);
        clear(&h);
        assert!(
            service
                .handle_message(&message(MODERATOR, &grant_text()), BOT)
                .await
        );
        assert!(last_body(&h).contains("habe nichts ausgeführt"));
        assert!(calls(&h, "github.").is_empty());
    }
    assert_eq!(latest(&h), 0);
}

#[tokio::test]
async fn opt_out_is_checked_before_any_text_reaches_the_ai() {
    let h = harness(grant_intent(), false);
    for (answer, handled) in [(Ok(true), false), (Err("db".to_owned()), true)] {
        if let Ok(mut gate) = h.gate.answer.lock() {
            *gate = answer;
        }
        clear(&h);
        assert_eq!(
            h.service
                .handle_message(&message(MODERATOR, &grant_text()), BOT)
                .await,
            handled
        );
        assert!(calls(&h, "ai.").is_empty());
    }
    assert!(last_body(&h).contains("Datenschutzstatus"));
    assert_eq!(latest(&h), 0);
}

#[tokio::test]
async fn raw_discord_errors_never_reach_the_user() {
    let h = harness(grant_intent(), true);
    if let Ok(mut role_error) = h.discord.role_error.lock() {
        *role_error = Some(DiscordError::Forbidden);
    }
    let id = open_grant(&h, OWNER).await;
    let reply = press(&h, &h.service, id).await;
    assert!(reply.contains("Rollen verwalten"));
    assert!(reply.contains("ging nicht raus"));
    assert!(!reply.contains("50013"));
    assert!(!reply.contains("Cannot send"));
}

#[test]
fn a_rate_limit_is_not_reported_as_a_token_problem() {
    let response = |status: u16, header: Option<(&str, &str)>| {
        let mut builder = axum::http::Response::builder().status(status);
        if let Some((name, value)) = header {
            builder = builder.header(name, value);
        }
        match builder.body(String::new()) {
            Ok(response) => reqwest::Response::from(response),
            Err(err) => panic!("response: {err}"),
        }
    };
    for limited in [
        response(403, Some(("x-ratelimit-remaining", "0"))),
        response(403, Some(("retry-after", "60"))),
        response(429, None),
    ] {
        assert!(super::adapters::status_error(&limited)
            .german()
            .contains("Anfragelimit"));
    }
    assert_eq!(
        super::adapters::status_error(&response(403, None)),
        ApiError::Rejected(403)
    );
    assert!(matches!(
        super::adapters::status_error(&response(422, None)),
        ApiError::Refused(_)
    ));
    for (status, code, expected) in [
        (404, 10007, DiscordError::MemberGone),
        (403, 50007, DiscordError::DmClosed),
        (403, 50013, DiscordError::Forbidden),
        (400, 30005, DiscordError::Refused(400)),
        (500, 0, DiscordError::Temporary),
    ] {
        assert_eq!(super::adapters::classify_discord(status, code), expected);
    }
    assert!(super::adapters::status_error(&response(502, None))
        .german()
        .contains("Fehler 502"));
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
        fail_device: Mutex::new(None),
        invite_unknown: AtomicBool::new(false),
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
        state: StepState::Failed,
        external_id: None,
        detail: "HTTP 502".into(),
    };
    store.record_step(id, &step).await?;
    let claim = claims
        .iter()
        .find_map(|claim| match claim {
            Claim::Claimed(request) => Some(request.claim),
            _ => None,
        })
        .ok_or("no claim")?;
    assert!(store.hold(id, claim).await?);
    assert!(!store.hold(id, claim + 1).await?);
    assert!(store.finish(id, claim, false).await?);
    assert!(!store.finish(id, claim, true).await?);
    let Claim::Claimed(request) = store.claim(id, MODERATOR).await? else {
        return Err("partial request must be claimable again".into());
    };
    assert_eq!(request.prompt_message_id, Some(777));
    assert_eq!(request.github_login.as_deref(), Some("max-dev"));
    step.state = StepState::Ok;
    step.external_id = Some("1006".into());
    store.record_step(id, &step).await?;
    assert_eq!(store.steps(id).await?, vec![step.clone()]);
    assert!(store.finish(id, request.claim, true).await?);
    assert_eq!(store.claim(id, MODERATOR).await?, Claim::Busy);

    step.state = StepState::Manual;
    store.record_step(id, &step).await?;
    assert_eq!(store.steps(id).await?, vec![step]);

    let one = store.create(&new_request(6)).await?;
    let two = store.create(&new_request(7)).await?;
    let (left, right) = tokio::join!(store.claim(one, MODERATOR), store.claim(two, MODERATOR));
    let running: Vec<Request> = [left?, right?]
        .into_iter()
        .filter_map(|claim| match claim {
            Claim::Claimed(request) => Some(request),
            _ => None,
        })
        .collect();
    assert_eq!(running.len(), 1);
    assert!(store
        .release_running(Duration::from_secs(3600), Some(TARGET))
        .await?
        .is_empty());
    let released = store.release_running(Duration::ZERO, Some(TARGET)).await?;
    assert_eq!(released.len(), 1);
    assert_eq!(released[0].claim, running[0].claim + 1);
    assert!(!store.hold(running[0].id, running[0].claim).await?);
    assert!(!store.finish(running[0].id, running[0].claim, true).await?);

    let held = store.create(&new_request(8)).await?;
    let waiting = store.create(&new_request(9)).await?;
    let Claim::Claimed(holder) = store.claim(held, MODERATOR).await? else {
        return Err("first request must be claimable".into());
    };
    assert_eq!(store.claim(waiting, MODERATOR).await?, Claim::TargetBusy);
    assert!(store.finish(held, holder.claim, true).await?);
    let Claim::Claimed(next) = store.claim(waiting, MODERATOR).await? else {
        return Err("waiting request must keep its button".into());
    };
    assert!(store.finish(waiting, next.claim, true).await?);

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
    assert!(store
        .get(cancelled)
        .await?
        .is_some_and(|request| request.cancelled));
    assert_eq!(store.claim(cancelled, MODERATOR).await?, Claim::Busy);

    let grant = Grant {
        resource: "github:uplink".into(),
        github_login: Some("max-dev".into()),
        github_user_id: Some(42),
        external_id: Some("1006".into()),
        link_delivery: LinkDelivery::Pending,
        prior_share_unknown: false,
    };
    store.record_grant(TARGET, id, &grant).await?;
    assert_eq!(store.active_grants(TARGET).await?, vec![grant.clone()]);
    store.revoke_grant(TARGET, id, &grant.resource).await?;
    assert!(store.active_grants(TARGET).await?.is_empty());
    store.record_grant(TARGET, id, &grant).await?;
    assert_eq!(store.active_grants(TARGET).await?, vec![grant.clone()]);
    store
        .mark_link_uncertain(TARGET, &grant.resource, "other", id)
        .await?;
    assert_eq!(
        store.active_grants(TARGET).await?[0].link_delivery,
        LinkDelivery::Pending
    );
    store
        .mark_link_uncertain(TARGET, &grant.resource, "1006", id)
        .await?;
    assert_eq!(
        store.active_grants(TARGET).await?[0].link_delivery,
        LinkDelivery::Uncertain { request_id: id }
    );
    store
        .clear_link_uncertain(TARGET, &grant.resource, "1006", newer)
        .await?;
    assert_eq!(
        store.active_grants(TARGET).await?[0].link_delivery,
        LinkDelivery::Uncertain { request_id: id }
    );
    store
        .clear_link_uncertain(TARGET, &grant.resource, "1006", id)
        .await?;
    assert_eq!(
        store.active_grants(TARGET).await?[0].link_delivery,
        LinkDelivery::Pending
    );
    store
        .mark_link_uncertain(TARGET, &grant.resource, "1006", id)
        .await?;
    store
        .mark_link_sent(TARGET, &grant.resource, "other")
        .await?;
    assert_eq!(
        store.active_grants(TARGET).await?[0].link_delivery,
        LinkDelivery::Uncertain { request_id: id }
    );
    store
        .mark_link_sent(TARGET, &grant.resource, "1006")
        .await?;
    assert_eq!(
        store.active_grants(TARGET).await?[0].link_delivery,
        LinkDelivery::Sent
    );
    store
        .mark_link_uncertain(TARGET, &grant.resource, "1006", newer)
        .await?;
    assert_eq!(
        store.active_grants(TARGET).await?[0].link_delivery,
        LinkDelivery::Sent
    );
    store.record_grant(TARGET, id, &grant).await?;
    assert_eq!(store.active_grants(TARGET).await?, vec![grant]);
    assert_eq!(store.account_holder(42, TARGET).await?, None);
    assert_eq!(store.account_holder(42, STRANGER).await?, Some(TARGET));
    sqlx::query("UPDATE core.dev_access_requests SET requested_by = NULL WHERE id = $1")
        .bind(id)
        .execute(db.pool())
        .await?;
    assert_eq!(store.get(id).await?.map(|r| r.requested_by), Some(0));

    assert!(!store.reminder_sent("tailscale:expires:1").await?);
    store.mark_reminder("tailscale:expires:1").await?;
    store.mark_reminder("tailscale:expires:1").await?;
    assert!(store.reminder_sent("tailscale:expires:1").await?);

    for user in [MODERATOR, TARGET] {
        dl_community::privacy::delete_user_data(
            db.pool(),
            i64::try_from(user)?,
            "test".into(),
            1_800_000_000,
        )
        .await?;
    }
    let left: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM core.dev_access_requests)
              + (SELECT count(*) FROM core.dev_access_steps)
              + (SELECT count(*) FROM core.dev_access_grants)",
    )
    .fetch_one(db.pool())
    .await?;
    assert_eq!(left, 0);
    Ok(())
}

#[tokio::test]
async fn unconfigured_dev_access_replies_clearly_through_dispatcher() {
    use serde_json::json;

    let calls: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_clone = calls.clone();
    let app = axum::Router::new().fallback(move |uri: axum::http::Uri, body: axum::body::Bytes| {
        let calls = calls_clone.clone();
        async move {
            let path = uri.path().to_string();
            let parsed = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
            calls
                .lock()
                .expect("calls lock")
                .push((path.clone(), parsed));
            if path.contains("/callback") {
                (axum::http::StatusCode::NO_CONTENT, String::new())
            } else {
                (
                    axum::http::StatusCode::OK,
                    json!({
                        "id": "9001",
                        "channel_id": "42",
                        "author": { "id": "1", "username": "bot", "discriminator": "0000" },
                        "content": "",
                        "timestamp": "2026-12-28T00:00:00Z",
                        "tts": false,
                        "mention_everyone": false,
                        "mentions": [],
                        "mention_roles": [],
                        "attachments": [],
                        "embeds": [],
                        "pinned": false,
                        "type": 0
                    })
                    .to_string(),
                )
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind discord mock");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let adapter = dl_discord::DiscordAdapter::local_simulator(addr);
    adapter
        .http
        .set_application_id(serenity::all::ApplicationId::new(1));
    let mut router = dl_discord::InteractionRouter::gated(dl_discord::GuildGate::testing(7, &[]));
    super::register(&mut router, None);
    let router = Arc::new(router);

    let make_click = |custom_id: &str| -> serenity::all::Interaction {
        serde_json::from_value(json!({
            "id": "3001",
            "application_id": "1",
            "type": 3,
            "data": { "custom_id": custom_id, "component_type": 2 },
            "guild_id": "7",
            "channel_id": "42",
            "message": {
                "id": "888",
                "channel_id": "42",
                "author": { "id": "1", "username": "bot", "discriminator": "0000" },
                "content": "",
                "timestamp": "2026-12-28T00:00:00Z",
                "tts": false,
                "mention_everyone": false,
                "mentions": [],
                "mention_roles": [],
                "attachments": [],
                "embeds": [],
                "pinned": false,
                "type": 0
            },
            "member": {
                "user": { "id": "42", "username": "admin", "discriminator": "0000" },
                "roles": [],
                "joined_at": "2026-01-01T00:00:00Z",
                "deaf": false,
                "mute": false,
                "flags": 0,
                "permissions": "8"
            },
            "token": "tok-dev",
            "version": 1,
            "locale": "de",
            "entitlements": [],
            "attachment_size_limit": 8388608
        }))
        .expect("component interaction")
    };

    dl_discord::dispatch::dispatch(&adapter, &router, &make_click("devzugang:ok:42")).await;
    {
        let recorded = calls.lock().expect("lock");
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].1["type"], 5);
        assert_eq!(recorded[0].1["data"]["flags"], 64);
        assert_eq!(
            recorded[1].1["content"],
            super::MSG_DEV_ACCESS_NOT_CONFIGURED
        );
        assert_eq!(recorded[1].1["flags"], 64);
    }

    calls.lock().expect("lock").clear();
    dl_discord::dispatch::dispatch(&adapter, &router, &make_click("devzugang:no:42")).await;
    {
        let recorded = calls.lock().expect("lock");
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].1["type"], 5);
        assert_eq!(recorded[0].1["data"]["flags"], 64);
        assert_eq!(
            recorded[1].1["content"],
            super::MSG_DEV_ACCESS_NOT_CONFIGURED
        );
        assert_eq!(recorded[1].1["flags"], 64);
    }

    calls.lock().expect("lock").clear();
    dl_discord::dispatch::dispatch(&adapter, &router, &make_click("devzugang:bogus")).await;
    {
        let recorded = calls.lock().expect("lock");
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].1["type"], 4);
        assert_eq!(
            recorded[0].1["data"]["content"],
            "Dieser Knopf ist ungültig."
        );
    }

    server.abort();
}

#[tokio::test]
async fn new_explicit_grant_request_resends_unclear_links_but_same_request_retry_does_not() {
    let h = harness(grant_intent(), false);
    if let Ok(mut dm_error) = h.discord.dm_error.lock() {
        *dm_error = Some(DiscordError::Uncertain);
    }
    if let Ok(mut role_error) = h.discord.role_error.lock() {
        *role_error = Some(DiscordError::Temporary);
    }
    let first_id = open_grant(&h, OWNER).await;
    let first_reply = press(&h, &h.service, first_id).await;
    assert!(first_reply.contains("unklar"), "reply: {first_reply}");
    assert!(
        !first_reply.contains("ging nicht raus"),
        "reply: {first_reply}"
    );
    assert_eq!(calls(&h, "discord.send_dm").len(), 1);

    let grants_after_first = h.store.active_grants(TARGET).await.expect("grants");
    for machine in ["tailscale:v50671-kde", "tailscale:ionos-linux-rdp"] {
        let grant = grants_after_first
            .iter()
            .find(|g| g.resource == machine)
            .expect("machine grant");
        assert_eq!(
            grant.link_delivery,
            LinkDelivery::Uncertain {
                request_id: first_id
            }
        );
    }

    if let Ok(mut dm_error) = h.discord.dm_error.lock() {
        *dm_error = None;
    }
    if let Ok(mut role_error) = h.discord.role_error.lock() {
        *role_error = None;
    }
    let retry_reply = press(&h, &h.service, first_id).await;
    assert!(
        retry_reply.contains("nicht vollständig bestätigt"),
        "retry_reply: {retry_reply}"
    );
    assert!(retry_reply.contains("unklar"), "retry_reply: {retry_reply}");
    assert_eq!(
        calls(&h, "discord.send_dm").len(),
        0,
        "same-request retry must not resend unclear links on its own"
    );

    let second_id = open_grant(&h, OWNER).await;
    let second_reply = press(&h, &h.service, second_id).await;
    assert!(
        second_reply.contains("Dev-Rechte für") && second_reply.contains("vergeben."),
        "second_reply: {second_reply}"
    );
    assert!(
        second_reply.contains("Links per DM geschickt"),
        "second_reply: {second_reply}"
    );
    assert_eq!(
        calls(&h, "discord.send_dm").len(),
        1,
        "new explicit grant request must resend unclear links"
    );
    let sent_dm = h
        .bodies
        .lock()
        .expect("bodies")
        .iter()
        .rev()
        .find(|body| body.starts_with("DM:"))
        .cloned()
        .expect("dm body");
    assert!(sent_dm.contains("v50671-kde"), "dm: {sent_dm}");
    assert!(sent_dm.contains("ionos-linux-rdp"), "dm: {sent_dm}");

    let grants_after_second = h.store.active_grants(TARGET).await.expect("grants");
    for machine in ["tailscale:v50671-kde", "tailscale:ionos-linux-rdp"] {
        let grant = grants_after_second
            .iter()
            .find(|g| g.resource == machine)
            .expect("machine grant");
        assert_eq!(grant.link_delivery, LinkDelivery::Sent);
    }

    let third_id = open_grant(&h, OWNER).await;
    let third_reply = press(&h, &h.service, third_id).await;
    assert!(
        third_reply.contains("keine neuen Einladungen"),
        "third_reply: {third_reply}"
    );
    assert_eq!(calls(&h, "discord.send_dm").len(), 0);
}

#[tokio::test]
async fn retry_sending_new_link_preserves_manual_warning_for_earlier_unclear_link() {
    let h = harness(grant_intent(), false);
    if let Ok(mut fail_device) = h.tailscale.fail_device.lock() {
        *fail_device = Some("ionos-linux-rdp".to_owned());
    }
    if let Ok(mut dm_error) = h.discord.dm_error.lock() {
        *dm_error = Some(DiscordError::Uncertain);
    }

    let first_id = open_grant(&h, OWNER).await;
    let first_reply = press(&h, &h.service, first_id).await;
    assert!(first_reply.contains("unklar"), "first_reply: {first_reply}");
    assert!(
        first_reply.contains("v50671-kde"),
        "first_reply: {first_reply}"
    );
    assert_eq!(calls(&h, "discord.send_dm").len(), 1);

    if let Ok(mut fail_device) = h.tailscale.fail_device.lock() {
        *fail_device = None;
    }
    if let Ok(mut dm_error) = h.discord.dm_error.lock() {
        *dm_error = None;
    }

    let retry_reply = press(&h, &h.service, first_id).await;
    assert_eq!(
        calls(&h, "discord.send_dm").len(),
        1,
        "retry should send only the newly created machine link"
    );
    let retry_dm = h
        .bodies
        .lock()
        .expect("bodies")
        .iter()
        .rev()
        .find(|body| body.starts_with("DM:"))
        .cloned()
        .expect("retry dm");
    assert!(retry_dm.contains("ionos-linux-rdp"), "retry_dm: {retry_dm}");
    assert!(
        !retry_dm.contains("v50671-kde"),
        "retry must not resend the earlier unclear link: {retry_dm}"
    );
    assert!(
        retry_reply.contains("nicht vollständig bestätigt"),
        "manual warning must survive retry when a new link is sent: {retry_reply}"
    );
    assert!(
        retry_reply.contains("v50671-kde") && retry_reply.contains("unklar"),
        "warning must name the unclear machine: {retry_reply}"
    );
    assert!(
        !retry_reply.contains("vergeben."),
        "must not claim full grant while an earlier link is unclear: {retry_reply}"
    );

    let grants_after_retry = h.store.active_grants(TARGET).await.expect("grants");
    let a_grant = grants_after_retry
        .iter()
        .find(|g| g.resource == "tailscale:v50671-kde")
        .expect("grant A");
    let b_grant = grants_after_retry
        .iter()
        .find(|g| g.resource == "tailscale:ionos-linux-rdp")
        .expect("grant B");
    assert_eq!(
        a_grant.link_delivery,
        LinkDelivery::Uncertain {
            request_id: first_id
        }
    );
    assert_eq!(b_grant.link_delivery, LinkDelivery::Sent);

    let second_id = open_grant(&h, OWNER).await;
    let second_reply = press(&h, &h.service, second_id).await;
    assert_eq!(calls(&h, "discord.send_dm").len(), 1);
    let resend_dm = h
        .bodies
        .lock()
        .expect("bodies")
        .iter()
        .rev()
        .find(|body| body.starts_with("DM:"))
        .cloned()
        .expect("resend dm");
    assert!(resend_dm.contains("v50671-kde"), "resend_dm: {resend_dm}");
    assert!(
        !resend_dm.contains("ionos-linux-rdp"),
        "confirmed link must not be resent: {resend_dm}"
    );
    assert!(
        second_reply.contains("Dev-Rechte für") && second_reply.contains("vergeben."),
        "second_reply: {second_reply}"
    );
}

#[tokio::test]
async fn retry_clears_unclear_warning_once_tailscale_invite_is_accepted() {
    let h = harness(grant_intent(), false);
    if let Ok(mut fail_device) = h.tailscale.fail_device.lock() {
        *fail_device = Some("ionos-linux-rdp".to_owned());
    }
    if let Ok(mut dm_error) = h.discord.dm_error.lock() {
        *dm_error = Some(DiscordError::Uncertain);
    }

    let first_id = open_grant(&h, OWNER).await;
    let first_reply = press(&h, &h.service, first_id).await;
    assert!(first_reply.contains("unklar"), "first_reply: {first_reply}");
    assert_eq!(calls(&h, "discord.send_dm").len(), 1);

    if let Ok(mut invites) = h.tailscale.invites.lock() {
        for invite in invites.values_mut() {
            invite.accepted = true;
        }
    }
    if let Ok(mut fail_device) = h.tailscale.fail_device.lock() {
        *fail_device = None;
    }
    if let Ok(mut dm_error) = h.discord.dm_error.lock() {
        *dm_error = None;
    }

    let retry_reply = press(&h, &h.service, first_id).await;
    assert!(
        retry_reply.contains("Dev-Rechte für") && retry_reply.contains("vergeben."),
        "accepted earlier invite should clear manual warning: {retry_reply}"
    );
    let grants = h.store.active_grants(TARGET).await.expect("grants");
    for machine in ["tailscale:v50671-kde", "tailscale:ionos-linux-rdp"] {
        let grant = grants
            .iter()
            .find(|g| g.resource == machine)
            .expect("machine grant");
        assert_eq!(grant.link_delivery, LinkDelivery::Sent);
    }
}

#[tokio::test(start_paused = true)]
async fn a_lost_reservation_answer_still_delivers_the_links_on_retry() {
    for clear_fails in [false, true] {
        let h = harness(grant_intent(), false);
        let id = open_grant(&h, OWNER).await;
        let _ = h.store.with(|state| {
            state.mark_answers_lost = 1;
            state.fail_clear = clear_fails;
        });
        let first = press(&h, &h.service, id).await;
        assert!(first.contains("bitte erneut versuchen"), "{first}");
        assert!(dms(&h).is_empty());
        assert_eq!(h.store.status(id), "partial");
        if clear_fails {
            let blocked = press(&h, &h.service, id).await;
            assert!(blocked.contains("bitte erneut versuchen"), "{blocked}");
            assert!(!blocked.contains("unklar"), "{blocked}");
            assert!(dms(&h).is_empty());
            let _ = h.store.with(|state| state.fail_clear = false);
        }
        let retry = press(&h, &h.service, id).await;
        assert!(retry.contains("Links per DM geschickt"), "{retry}");
        let sent = dms(&h);
        assert_eq!(sent.len(), 1);
        assert!(sent[0].contains("geheim-dev-v50671-kde"));
        assert!(sent[0].contains("geheim-dev-ionos-linux-rdp"));
        assert_eq!(h.store.status(id), "done");
    }
}

#[tokio::test(start_paused = true)]
async fn a_refused_dm_is_sent_on_retry_even_when_its_marker_could_not_be_cleared() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    if let Ok(mut dm_error) = h.discord.dm_error.lock() {
        *dm_error = Some(DiscordError::Temporary);
    }
    let _ = h.store.with(|state| state.fail_clear = true);
    let first = press(&h, &h.service, id).await;
    assert!(first.contains("ging nicht raus"), "{first}");
    if let Ok(mut dm_error) = h.discord.dm_error.lock() {
        *dm_error = None;
    }
    let _ = h.store.with(|state| state.fail_clear = false);
    let retry = press(&h, &h.service, id).await;
    assert!(retry.contains("Links per DM geschickt"), "{retry}");
    assert_eq!(h.store.status(id), "done");
}

#[tokio::test(start_paused = true)]
async fn a_delivered_dm_with_an_unsaved_marker_is_neither_repeated_nor_called_unclear() {
    let h = harness(grant_intent(), false);
    let id = open_grant(&h, OWNER).await;
    if let Ok(mut role_error) = h.discord.role_error.lock() {
        *role_error = Some(DiscordError::Temporary);
    }
    let _ = h.store.with(|state| state.fail_sent = true);
    press(&h, &h.service, id).await;
    assert_eq!(dms(&h).len(), 1);
    if let Ok(mut role_error) = h.discord.role_error.lock() {
        *role_error = None;
    }
    let _ = h.store.with(|state| state.fail_sent = false);
    let retry = press(&h, &h.service, id).await;
    assert!(!retry.contains("unklar"), "{retry}");
    assert_eq!(dms(&h).len(), 1);
    assert_eq!(h.store.status(id), "done");
}
