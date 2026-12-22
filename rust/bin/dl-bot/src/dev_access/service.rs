use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use dl_community::brain_privacy::BrainPrivacyGate;
use dl_discord::{BridgeInteraction, BridgeReply, InteractionHandler};
use serde_json::{json, Map, Value};
use tokio::time::Instant;

use super::config::{valid_github_name, DevAccessConfig};
use super::ports::{
    Action, ApiError, Claim, DevAccessStore, DiscordAccessPort, GithubInvite, GithubPort, Grant,
    IntentExtractor, NewRequest, Request, StepRecord, StepState, TailscalePort,
};
use super::text::{is_dev_access_candidate, login_in_text, own_text, target_ids};
use super::CUSTOM_ID_PREFIX;

const STEP_ROLE: &str = "discord_role";
const STEP_DM: &str = "dm_links";
const GITHUB_PREFIX: &str = "github:";
const TAILSCALE_PREFIX: &str = "tailscale:";
const EPHEMERAL_FLAG: u64 = 1 << 6;
const STALE_RUN: Duration = Duration::from_secs(15 * 60);
const RECOVERY_EVERY: Duration = Duration::from_secs(60);
const RECOVERY_EDIT_ATTEMPTS: u8 = 10;
const INTERRUPTED_TEXT: &str = "Die Bearbeitung dieser Anfrage wurde unterbrochen. Mit „Erneut versuchen“ hole ich die offenen Schritte nach.";
const ROLE_HELP_ADD: &str = "Rolle nicht vergeben. Die Bot-Rolle braucht „Rollen verwalten“ und muss über der Dev-Rolle stehen, dann erneut versuchen.";
const ROLE_HELP_REMOVE: &str = "Rolle nicht entfernt. Die Bot-Rolle braucht „Rollen verwalten“ und muss über der Dev-Rolle stehen, dann erneut versuchen.";

pub struct DevAccess {
    config: Arc<DevAccessConfig>,
    discord: Arc<dyn DiscordAccessPort>,
    github: Option<Arc<dyn GithubPort>>,
    tailscale: Option<Arc<dyn TailscalePort>>,
    intent: Option<Arc<dyn IntentExtractor>>,
    store: Arc<dyn DevAccessStore>,
    privacy: PrivacyCheck,
    started: Instant,
}

pub struct PrivacyCheck {
    pub gate: Arc<dyn BrainPrivacyGate>,
    pub budget: Duration,
}

struct Lost;

struct Scope {
    repos: Vec<String>,
    machines: Vec<String>,
}

struct Prepared {
    action: Action,
    target: u64,
    github_login: Option<String>,
    github_user_id: Option<u64>,
}

struct StepResult {
    record: StepRecord,
    label: String,
}

impl DevAccess {
    pub fn new(
        config: Arc<DevAccessConfig>,
        discord: Arc<dyn DiscordAccessPort>,
        github: Option<Arc<dyn GithubPort>>,
        tailscale: Option<Arc<dyn TailscalePort>>,
        intent: Option<Arc<dyn IntentExtractor>>,
        store: Arc<dyn DevAccessStore>,
        privacy: PrivacyCheck,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            discord,
            github,
            tailscale,
            intent,
            store,
            privacy,
            started: Instant::now(),
        })
    }

    pub fn spawn_recovery(self: &Arc<Self>) {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let mut unedited = Vec::new();
            loop {
                let older_than = this.started.elapsed().min(STALE_RUN);
                this.recover(older_than, None, &mut unedited).await;
                tokio::time::sleep(RECOVERY_EVERY).await;
            }
        });
    }

    pub(super) async fn recover(
        &self,
        older_than: Duration,
        target: Option<u64>,
        unedited: &mut Vec<(Request, u8)>,
    ) {
        match self.store.release_running(older_than, target).await {
            Ok(released) => unedited.extend(released.into_iter().map(|request| (request, 0))),
            Err(err) => tracing::warn!(%err, "dev_access_recovery_failed"),
        }
        let mut open = Vec::new();
        for (request, attempts) in unedited.drain(..) {
            if matches!(self.store.get(request.id).await, Ok(Some(current)) if current.claim != request.claim)
            {
                continue;
            }
            if !self.edit_prompt(&request, INTERRUPTED_TEXT, true).await
                && attempts + 1 < RECOVERY_EDIT_ATTEMPTS
            {
                open.push((request, attempts + 1));
            }
        }
        *unedited = open;
    }

    pub async fn handle_message(&self, event: &dl_discord::MessageEvent, bot_id: u64) -> bool {
        if event.guild_id != Some(self.config.guild_id)
            || event.author_id == 0
            || event.author_id == bot_id
            || event.message_id == 0
        {
            return false;
        }
        let Some(text) = own_text(&event.content, bot_id) else {
            return false;
        };
        if !is_dev_access_candidate(&text, bot_id) || !self.author_may_act(event.author_id).await {
            return false;
        }
        let privacy = tokio::time::timeout(
            self.privacy.budget,
            self.privacy.gate.withheld(event.author_id),
        )
        .await;
        match privacy {
            Ok(Ok(false)) => {}
            Ok(Ok(true)) => return false,
            Ok(Err(_)) | Err(_) => {
                tracing::warn!("dev_access_privacy_check_failed");
                self.say(event, "Ich kann deinen Datenschutzstatus gerade nicht prüfen, deshalb habe ich nichts ausgeführt. Versuch es bitte gleich noch einmal.").await;
                return true;
            }
        }
        let Some(extractor) = &self.intent else {
            self.say(event, "Ich kann die Anfrage gerade nicht auswerten, die KI ist nicht erreichbar. Versuch es bitte später noch einmal.").await;
            return true;
        };
        let extracted =
            tokio::time::timeout(self.config.intent_timeout(), extractor.extract(&text))
                .await
                .ok()
                .flatten();
        let Some(extracted) = extracted else {
            self.say(event, "Ich konnte die Anfrage gerade nicht auswerten und habe nichts ausgeführt. Versuch es bitte gleich noch einmal.").await;
            return true;
        };
        let Some(action) = extracted.action else {
            return false;
        };
        let login = extracted
            .github_login
            .map(|login| login.trim().trim_start_matches('@').to_owned())
            .filter(|login| !login.is_empty());
        if let Some(login) = &login {
            if !valid_github_name(login) || !login_in_text(login, &text) {
                self.say(event, "Den GitHub-Namen konnte ich in deiner Nachricht nicht eindeutig finden. Schreib ihn bitte genau so, wie er auf GitHub heißt.").await;
                return true;
            }
        }
        let targets = target_ids(&text, bot_id, login.as_deref());
        let [target] = targets.as_slice() else {
            self.say(
                event,
                "Bitte erwähne genau eine Person, die die Dev-Rechte bekommen oder verlieren soll.",
            )
            .await;
            return true;
        };
        match self.prepare(action, *target, login).await {
            Ok(prepared) => self.open_request(event, prepared).await,
            Err(message) => self.say(event, &message).await,
        }
        true
    }

    async fn author_may_act(&self, user_id: u64) -> bool {
        if self.config.owner_user_ids.contains(&user_id) {
            return true;
        }
        match self
            .discord
            .member_roles(self.config.guild_id, user_id)
            .await
        {
            Ok(Some(roles)) => self.config.may_act(user_id, &roles),
            Ok(None) => false,
            Err(err) => {
                tracing::warn!(%err, user_id, "dev_access_author_roles_unavailable");
                false
            }
        }
    }

    fn missing_access(&self) -> Option<String> {
        let mut missing = Vec::new();
        if self.github.is_none() {
            missing.push(format!(
                "GitHub (Secret `{}`)",
                dl_core::runtime_config::DEV_ACCESS_GITHUB_TOKEN_NAME
            ));
        }
        if self.tailscale.is_none() {
            missing.push(format!(
                "Tailscale (Secret `{}`)",
                dl_core::runtime_config::DEV_ACCESS_TAILSCALE_TOKEN_NAME
            ));
        }
        (!missing.is_empty()).then(|| {
            format!(
                "Dev-Rechte kann ich noch nicht verwalten, mir fehlt der Zugang zu {}. Bitte beim Server-Owner melden.",
                missing.join(" und ")
            )
        })
    }

    async fn prepare(
        &self,
        action: Action,
        target: u64,
        login: Option<String>,
    ) -> Result<Prepared, String> {
        if let Some(message) = self.missing_access() {
            return Err(message);
        }
        let github = self
            .github
            .clone()
            .ok_or_else(|| "GitHub-Zugang fehlt.".to_owned())?;
        match action {
            Action::Grant => {
                let stored = self.stored_account(target).await?;
                let login = login.ok_or_else(|| {
                    "Für Dev-Rechte brauche ich den GitHub-Namen, zum Beispiel: GitHub-Name max-mustermann.".to_owned()
                })?;
                match self.discord.member_roles(self.config.guild_id, target).await {
                    Ok(Some(_)) => {}
                    Ok(None) => return Err(format!("<@{target}> ist nicht auf dem Server.")),
                    Err(_) => return Err("Ich konnte die Person auf Discord gerade nicht prüfen. Versuch es bitte gleich noch einmal.".into()),
                }
                let user = match github.user(&login).await {
                    Ok(Some(user)) => user,
                    Ok(None) | Err(ApiError::NotFound) => {
                        return Err(format!("Ein GitHub-Konto `{login}` gibt es nicht."))
                    }
                    Err(err) => {
                        return Err(format!(
                            "Ich konnte den GitHub-Namen nicht prüfen: {}.",
                            err.german()
                        ))
                    }
                };
                if let Some(account) = stored.filter(|account| !account.is(user.id, &user.login)) {
                    return Err(format!(
                        "Für <@{target}> ist schon das GitHub-Konto `{}` eingetragen. Entzieh zuerst die Dev-Rechte und vergib sie dann neu.",
                        account.login
                    ));
                }
                Ok(Prepared {
                    action,
                    target,
                    github_login: Some(user.login),
                    github_user_id: Some(user.id),
                })
            }
            Action::Revoke => {
                let (github_login, github_user_id) = match self.stored_account(target).await? {
                    Some(account) => {
                        let current =
                            self.prompt_login(github.as_ref(), &account)
                                .await
                                .map_err(|err| {
                                    format!(
                                        "Ich konnte das GitHub-Konto nicht prüfen: {}.",
                                        err.german()
                                    )
                                })?;
                        if let Some(named) = login.filter(|named| {
                            !named.eq_ignore_ascii_case(&current)
                                && !named.eq_ignore_ascii_case(&account.login)
                        }) {
                            return Err(format!(
                                "Für <@{target}> ist das GitHub-Konto `{current}` eingetragen, nicht `{named}`. Schreib die Anfrage ohne GitHub-Namen."
                            ));
                        }
                        (Some(current), account.user_id)
                    }
                    None => match login {
                        None => (None, None),
                        Some(named) => match github.user(&named).await {
                            Ok(Some(user)) => (Some(user.login), Some(user.id)),
                            Ok(None) | Err(ApiError::NotFound) => {
                                return Err(format!("Ein GitHub-Konto `{named}` gibt es nicht."))
                            }
                            Err(err) => {
                                return Err(format!(
                                    "Ich konnte den GitHub-Namen nicht prüfen: {}.",
                                    err.german()
                                ))
                            }
                        },
                    },
                };
                Ok(Prepared {
                    action,
                    target,
                    github_login,
                    github_user_id,
                })
            }
        }
    }

    async fn stored_account(&self, target: u64) -> Result<Option<Account>, String> {
        let grants = self.store.active_grants(target).await.map_err(|_| {
            "Die gespeicherten Dev-Rechte sind gerade nicht lesbar. Versuch es bitte gleich noch einmal.".to_owned()
        })?;
        Ok(Account::of(&grants))
    }

    async fn prompt_login(
        &self,
        github: &dyn GithubPort,
        account: &Account,
    ) -> Result<String, ApiError> {
        let Some(user_id) = account.user_id else {
            return Ok(account.login.clone());
        };
        Ok(github
            .login_by_id(user_id)
            .await?
            .unwrap_or_else(|| account.login.clone()))
    }

    async fn open_request(&self, event: &dl_discord::MessageEvent, prepared: Prepared) {
        let new = NewRequest {
            action: prepared.action,
            guild_id: self.config.guild_id,
            channel_id: event.channel_id,
            source_message_id: event.message_id,
            requested_by: event.author_id,
            target_user_id: prepared.target,
            github_login: prepared.github_login,
            github_user_id: prepared.github_user_id,
            ttl_secs: self.config.confirm_ttl_secs,
        };
        let id = match self.store.create(&new).await {
            Ok(id) => id,
            Err(err) => {
                tracing::warn!(%err, "dev_access_request_store_failed");
                self.say(
                    event,
                    "Ich konnte die Anfrage nicht speichern. Versuch es bitte gleich noch einmal.",
                )
                .await;
                return;
            }
        };
        let grants = match new.action {
            Action::Grant => HashMap::new(),
            Action::Revoke => match self.grants_by_resource(new.target_user_id).await {
                Ok(grants) => grants,
                Err(err) => {
                    tracing::warn!(%err, request_id = id, "dev_access_grants_load_failed");
                    self.say(event, "Die gespeicherten Dev-Rechte sind gerade nicht lesbar. Versuch es bitte gleich noch einmal.").await;
                    return;
                }
            },
        };
        let scope = self.scope(new.action, &grants, &HashMap::new());
        let expires = chrono::Utc::now().timestamp() + self.config.confirm_ttl_secs as i64;
        let body = self.prompt_body(&new, &scope, id, expires);
        match self
            .discord
            .reply(event.channel_id, event.message_id, body)
            .await
        {
            Ok(message_id) => {
                if let Err(err) = self.store.set_prompt(id, message_id).await {
                    tracing::warn!(%err, request_id = id, "dev_access_prompt_store_failed");
                }
            }
            Err(err) => tracing::warn!(%err, request_id = id, "dev_access_prompt_send_failed"),
        }
    }

    fn scope(
        &self,
        action: Action,
        grants: &HashMap<String, Grant>,
        previous: &HashMap<String, StepRecord>,
    ) -> Scope {
        let recorded: BTreeSet<&str> = match action {
            Action::Grant => BTreeSet::new(),
            Action::Revoke => grants
                .keys()
                .chain(previous.keys())
                .map(String::as_str)
                .collect(),
        };
        let extend = |configured: &[String], prefix: &str| {
            let mut names = configured.to_vec();
            for name in recorded.iter().filter_map(|key| key.strip_prefix(prefix)) {
                if !names.iter().any(|known| known == name) {
                    names.push(name.to_owned());
                }
            }
            names
        };
        Scope {
            repos: extend(&self.config.github.repos, GITHUB_PREFIX),
            machines: extend(&self.config.tailscale.machines, TAILSCALE_PREFIX),
        }
    }

    async fn grants_by_resource(&self, target: u64) -> Result<HashMap<String, Grant>, String> {
        Ok(self
            .store
            .active_grants(target)
            .await?
            .into_iter()
            .map(|grant| (grant.resource.clone(), grant))
            .collect())
    }

    fn effect_lines(
        &self,
        action: Action,
        scope: &Scope,
        target: u64,
        login: Option<&str>,
    ) -> Vec<String> {
        let repo_count = scope.repos.len();
        let repos = scope.repos.join(", ");
        let machines = scope.machines.join(", ");
        let login = login
            .map(|login| format!("`{login}`"))
            .unwrap_or_else(|| "unbekannt".into());
        match action {
            Action::Grant => vec![
                format!("• Discord-Rolle <@&{}>", self.config.dev_role_id),
                format!("• GitHub {login}: Schreibzugriff auf {repo_count} Repos ({repos})"),
                format!("• Tailscale-Freigabe der Server {machines}"),
                format!("• Die Tailscale-Einladungslinks schicke ich <@{target}> per DM"),
            ],
            Action::Revoke => vec![
                format!("• Discord-Rolle <@&{}> entfernen", self.config.dev_role_id),
                format!(
                    "• GitHub {login}: Zugriff und offene Einladungen auf {repo_count} Repos entfernen ({repos})"
                ),
                format!("• Vom Bot erstellte Tailscale-Einladungen der Server {machines} löschen"),
            ],
        }
    }

    fn prompt_body(
        &self,
        request: &NewRequest,
        scope: &Scope,
        id: i64,
        expires: i64,
    ) -> Map<String, Value> {
        let title = match request.action {
            Action::Grant => format!("**Dev-Rechte vergeben an <@{}>?**", request.target_user_id),
            Action::Revoke => format!(
                "**Dev-Rechte entziehen bei <@{}>?**",
                request.target_user_id
            ),
        };
        let mut lines = vec![title];
        if let Some(login) = &request.github_login {
            if request.action == Action::Grant {
                lines.push(format!("GitHub-Konto `{login}` ist geprüft."));
            }
        }
        lines.push("Das passiert:".into());
        lines.extend(self.effect_lines(
            request.action,
            scope,
            request.target_user_id,
            request.github_login.as_deref(),
        ));
        lines.push(format!(
            "Nur <@{}> kann bestätigen. Die Anfrage läuft <t:{expires}:R> ab.",
            request.requested_by
        ));
        message_body(
            &lines.join("\n"),
            Some(buttons(&[
                ("Bestätigen", "ok", id, 3),
                ("Abbrechen", "no", id, 2),
            ])),
        )
    }

    async fn say(&self, event: &dl_discord::MessageEvent, text: &str) {
        if let Err(err) = self
            .discord
            .reply(event.channel_id, event.message_id, message_body(text, None))
            .await
        {
            tracing::warn!(%err, "dev_access_reply_failed");
        }
    }

    async fn edit_prompt(&self, request: &Request, text: &str, retry: bool) -> bool {
        let Some(message_id) = request.prompt_message_id else {
            return true;
        };
        let components = if retry {
            Some(buttons(&[("Erneut versuchen", "ok", request.id, 1)]))
        } else {
            Some(json!([]))
        };
        self.discord
            .edit(
                request.channel_id,
                message_id,
                message_body(text, components),
            )
            .await
            .inspect_err(|err| {
                tracing::warn!(%err, request_id = request.id, "dev_access_prompt_edit_failed");
            })
            .is_ok()
    }

    pub(super) async fn handle_click(&self, interaction: &BridgeInteraction) -> BridgeReply {
        let Some((verb, id)) = parse_custom_id(&interaction.custom_id) else {
            return ephemeral("Dieser Knopf ist ungültig.");
        };
        let request = match self.store.get(id).await {
            Ok(Some(request)) => request,
            Ok(None) => return ephemeral("Diese Anfrage gibt es nicht mehr."),
            Err(err) => {
                tracing::warn!(%err, request_id = id, "dev_access_request_load_failed");
                return ephemeral(
                    "Die Anfrage ist gerade nicht lesbar. Versuch es bitte gleich noch einmal.",
                );
            }
        };
        if interaction.user_id != request.requested_by {
            return ephemeral(&format!(
                "Nur <@{}> kann diese Anfrage bestätigen.",
                request.requested_by
            ));
        }
        if interaction.guild_id != self.config.guild_id
            || request.guild_id != self.config.guild_id
            || !self
                .config
                .may_act(interaction.user_id, &interaction.role_ids)
        {
            return ephemeral("Dafür fehlen dir die Rechte.");
        }
        if verb == "no" {
            return match self.store.cancel(id, interaction.user_id).await {
                Ok(true) => {
                    self.edit_prompt(&request, "Dev-Rechte-Anfrage abgebrochen.", false)
                        .await;
                    ephemeral("Abgebrochen.")
                }
                Ok(false) => ephemeral("Die Anfrage läuft schon oder ist bereits erledigt."),
                Err(_) => {
                    ephemeral("Abbrechen ging gerade nicht. Versuch es bitte gleich noch einmal.")
                }
            };
        }
        self.recover(STALE_RUN, Some(request.target_user_id), &mut Vec::new())
            .await;
        let mut claimed = match self.store.claim(id, interaction.user_id).await {
            Ok(Claim::Claimed(request)) => request,
            Ok(Claim::TargetBusy) => {
                return ephemeral("Für diese Person läuft gerade schon eine andere Anfrage. Warte, bis sie fertig ist, und klick dann noch einmal.")
            }
            Ok(Claim::Expired) => {
                self.edit_prompt(
                    &request,
                    "Die Anfrage ist abgelaufen. Schreib sie bitte neu.",
                    false,
                )
                .await;
                return ephemeral("Die Anfrage ist abgelaufen. Schreib sie bitte neu.");
            }
            Ok(Claim::Busy) => {
                return ephemeral("Die Anfrage läuft schon oder ist bereits erledigt.")
            }
            Ok(Claim::Missing) => return ephemeral("Diese Anfrage gibt es nicht mehr."),
            Ok(Claim::Superseded) => {
                let text = "Für diese Person wurde inzwischen eine neuere Anfrage bestätigt. Schreib die Anfrage bitte neu.";
                self.edit_prompt(&request, text, false).await;
                return ephemeral(text);
            }
            Err(err) => {
                tracing::warn!(%err, request_id = id, "dev_access_claim_failed");
                return ephemeral(
                    "Die Anfrage ist gerade nicht lesbar. Versuch es bitte gleich noch einmal.",
                );
            }
        };
        if claimed.prompt_message_id.is_none() {
            claimed.prompt_message_id = interaction.message_id;
            if let Some(message_id) = interaction.message_id {
                if let Err(err) = self.store.set_prompt(claimed.id, message_id).await {
                    tracing::warn!(%err, request_id = claimed.id, "dev_access_prompt_store_failed");
                }
            }
        }
        self.process(&claimed).await
    }

    async fn process(&self, request: &Request) -> BridgeReply {
        self.edit_prompt(request, "Dev-Rechte werden bearbeitet …", false)
            .await;
        let Ok(results) = self.run(request).await else {
            return self.abandon(request).await;
        };
        let retry = results
            .iter()
            .any(|result| result.record.state == StepState::Failed);
        match self.store.finish(request.id, request.claim, !retry).await {
            Ok(true) => {}
            Ok(false) => return self.abandon(request).await,
            Err(err) => tracing::warn!(%err, request_id = request.id, "dev_access_finish_failed"),
        }
        let summary = self.summary(request, &results);
        self.edit_prompt(request, &summary, retry).await;
        ephemeral(&summary)
    }

    async fn abandon(&self, request: &Request) -> BridgeReply {
        if matches!(
            self.store.finish(request.id, request.claim, false).await,
            Ok(true)
        ) {
            self.edit_prompt(request, INTERRUPTED_TEXT, true).await;
            return ephemeral(INTERRUPTED_TEXT);
        }
        ephemeral("Diese Bearbeitung wurde abgebrochen. Den aktuellen Stand siehst du an der Anfrage selbst.")
    }

    fn summary(&self, request: &Request, results: &[StepResult]) -> String {
        let has = |state: StepState| results.iter().any(|result| result.record.state == state);
        let target = request.target_user_id;
        let head = if has(StepState::Failed) {
            match request.action {
                Action::Grant => format!("**Dev-Rechte für <@{target}> nur teilweise vergeben.**"),
                Action::Revoke => format!("**Dev-Rechte bei <@{target}> nur teilweise entzogen.**"),
            }
        } else if has(StepState::Manual) {
            format!("**Dev-Rechte bei <@{target}> nicht vollständig bestätigt: bitte die ⚠️-Punkte von Hand prüfen.**")
        } else {
            match request.action {
                Action::Grant => format!("**Dev-Rechte für <@{target}> vergeben.**"),
                Action::Revoke => format!("**Dev-Rechte bei <@{target}> entzogen.**"),
            }
        };
        let mut lines = vec![head];
        lines.extend(results.iter().map(|result| {
            let icon = match result.record.state {
                StepState::Ok => "✅",
                StepState::Manual => "⚠️",
                StepState::Failed => "❌",
            };
            format!("{icon} {}: {}", result.label, result.record.detail)
        }));
        if has(StepState::Failed) {
            lines.push("Mit „Erneut versuchen“ hole ich die offenen Schritte nach.".into());
        }
        let mut text = lines.join("\n");
        if text.chars().count() > 1900 {
            text = text.chars().take(1890).collect::<String>() + " …";
        }
        text
    }

    async fn hold(&self, request: &Request) -> Result<(), Lost> {
        match self.store.hold(request.id, request.claim).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(Lost),
            Err(err) => {
                tracing::warn!(%err, request_id = request.id, "dev_access_hold_failed");
                Err(Lost)
            }
        }
    }

    async fn run(&self, request: &Request) -> Result<Vec<StepResult>, Lost> {
        let previous: HashMap<String, StepRecord> = match self.store.steps(request.id).await {
            Ok(steps) => steps
                .into_iter()
                .map(|step| (step.key.clone(), step))
                .collect(),
            Err(err) => {
                tracing::warn!(%err, request_id = request.id, "dev_access_steps_load_failed");
                return Err(Lost);
            }
        };
        let grants = match self.grants_by_resource(request.target_user_id).await {
            Ok(grants) => grants,
            Err(err) => {
                tracing::warn!(%err, request_id = request.id, "dev_access_grants_load_failed");
                return Err(Lost);
            }
        };
        let account = Account::of(grants.values());
        let requested = request.github_login.clone().map(|login| Account {
            login,
            user_id: request.github_user_id,
        });
        let scope = self.scope(request.action, &grants, &previous);
        let mut results = Vec::new();
        for (key, label) in step_plan(request.action, &scope) {
            self.hold(request).await?;
            let done = previous.get(&key);
            let record = if key == STEP_DM {
                self.deliver_links(request, &results, done).await?
            } else if let Some(step) = done.filter(|step| step.state == StepState::Ok) {
                step.clone()
            } else {
                match request.action {
                    Action::Grant => {
                        self.grant_step(request, &key, grants.get(&key), account.as_ref())
                            .await?
                    }
                    Action::Revoke => {
                        let identity = grants
                            .get(&key)
                            .and_then(Account::from_grant)
                            .or_else(|| account.clone())
                            .or_else(|| requested.clone());
                        self.revoke_step(request, &key, grants.get(&key), identity.as_ref())
                            .await?
                    }
                }
            };
            if done != Some(&record) {
                self.save_step(request.id, &record).await;
            }
            results.push(StepResult { record, label });
        }
        Ok(results)
    }

    async fn save_step(&self, request_id: i64, record: &StepRecord) {
        if let Err(err) = self.store.record_step(request_id, record).await {
            tracing::warn!(%err, request_id, step = %record.key, "dev_access_step_store_failed");
        }
    }

    async fn grant_step(
        &self,
        request: &Request,
        key: &str,
        grant: Option<&Grant>,
        account: Option<&Account>,
    ) -> Result<StepRecord, Lost> {
        if key == STEP_ROLE {
            self.hold(request).await?;
            let added = self
                .discord
                .add_role(
                    self.config.guild_id,
                    request.target_user_id,
                    self.config.dev_role_id,
                )
                .await;
            return Ok(match added {
                Ok(()) => ok(key, None, "Rolle vergeben"),
                Err(err) => {
                    tracing::warn!(%err, request_id = request.id, "dev_access_role_add_failed");
                    failed(key, ROLE_HELP_ADD)
                }
            });
        }
        if let Some(repo) = key.strip_prefix(GITHUB_PREFIX) {
            return self.grant_github(request, key, repo, account).await;
        }
        if let Some(machine) = key.strip_prefix(TAILSCALE_PREFIX) {
            return self.grant_tailscale(request, key, machine, grant).await;
        }
        Ok(failed(key, "unbekannter Schritt"))
    }

    async fn grant_github(
        &self,
        request: &Request,
        key: &str,
        repo: &str,
        account: Option<&Account>,
    ) -> Result<StepRecord, Lost> {
        let (Some(github), Some(named)) = (&self.github, request.github_login.as_deref()) else {
            return Ok(failed(key, "GitHub-Zugang oder GitHub-Name fehlt"));
        };
        if account.is_some_and(|account| {
            !request
                .github_user_id
                .is_some_and(|user_id| account.is(user_id, named))
        }) {
            return Ok(failed(
                key,
                "anderes GitHub-Konto eingetragen, bitte zuerst die Dev-Rechte entziehen",
            ));
        }
        self.hold(request).await?;
        let login = match resolve_login(github.as_ref(), named, request.github_user_id).await {
            Ok(login) => login,
            Err(detail) => return Ok(failed(key, &detail)),
        };
        self.hold(request).await?;
        let (external_id, detail) = match github.invite(repo, &login).await {
            Ok(GithubInvite::Invited(id)) => (id.to_string(), "Einladung verschickt"),
            Ok(GithubInvite::AlreadyCollaborator) => {
                ("collaborator".to_owned(), "hatte schon Zugriff")
            }
            Err(err) => return Ok(failed(key, &err.german())),
        };
        if self
            .remember_grant(request, key, Some(&login), &external_id)
            .await
            .is_err()
        {
            return Ok(failed(
                key,
                "eingeladen, aber nicht gespeichert, bitte erneut versuchen",
            ));
        }
        Ok(ok(key, Some(external_id), detail))
    }

    async fn grant_tailscale(
        &self,
        request: &Request,
        key: &str,
        machine: &str,
        grant: Option<&Grant>,
    ) -> Result<StepRecord, Lost> {
        let Some(tailscale) = &self.tailscale else {
            return Ok(failed(key, "Tailscale-Zugang fehlt"));
        };
        if let Some(existing) = grant.and_then(|grant| grant.external_id.as_deref()) {
            self.hold(request).await?;
            match tailscale.invite(existing).await {
                Ok(Some(_)) => {
                    return Ok(ok(key, Some(existing.to_owned()), "Freigabe besteht schon"))
                }
                Ok(None) | Err(ApiError::NotFound) => {}
                Err(err) => return Ok(failed(key, &err.german())),
            }
        }
        self.hold(request).await?;
        let device = match tailscale.device_id(machine).await {
            Ok(device) => device,
            Err(err) => {
                return Ok(failed(
                    key,
                    &format!("Server nicht gefunden: {}", err.german()),
                ))
            }
        };
        self.hold(request).await?;
        let invite = match tailscale.create_invite(&device).await {
            Ok(invite) => invite,
            Err(err) => return Ok(failed(key, &err.german())),
        };
        if self
            .remember_grant(request, key, None, &invite.id)
            .await
            .is_ok()
        {
            return Ok(ok(key, Some(invite.id), "Einladung erstellt"));
        }
        Ok(match tailscale.delete_invite(&invite.id).await {
            Ok(()) => failed(key, "Einladung nicht gespeichert und wieder gelöscht"),
            Err(_) => failed(
                key,
                "Einladung nicht gespeichert, bitte in Tailscale löschen",
            ),
        })
    }

    async fn remember_grant(
        &self,
        request: &Request,
        key: &str,
        login: Option<&str>,
        external_id: &str,
    ) -> Result<(), String> {
        let grant = Grant {
            resource: key.to_owned(),
            github_login: login.map(str::to_owned),
            github_user_id: login.and(request.github_user_id),
            external_id: Some(external_id.to_owned()),
            link_sent: false,
        };
        self.store
            .record_grant(request.target_user_id, request.id, &grant)
            .await
            .inspect_err(|err| {
                tracing::warn!(%err, request_id = request.id, step = key, "dev_access_grant_store_failed");
            })
    }

    async fn deliver_links(
        &self,
        request: &Request,
        results: &[StepResult],
        previous: Option<&StepRecord>,
    ) -> Result<StepRecord, Lost> {
        let Some(tailscale) = &self.tailscale else {
            return Ok(failed(STEP_DM, "Tailscale-Zugang fehlt"));
        };
        let grants = match self.grants_by_resource(request.target_user_id).await {
            Ok(grants) => grants,
            Err(err) => {
                tracing::warn!(%err, request_id = request.id, "dev_access_grants_load_failed");
                return Err(Lost);
            }
        };
        let mut links = Vec::new();
        let mut pending = Vec::new();
        for result in results {
            let key = result.record.key.as_str();
            let Some(machine) = key.strip_prefix(TAILSCALE_PREFIX) else {
                continue;
            };
            let Some(invite_id) = result
                .record
                .external_id
                .as_deref()
                .filter(|_| result.record.state == StepState::Ok)
            else {
                continue;
            };
            if grants.get(key).is_some_and(|grant| {
                grant.link_sent && grant.external_id.as_deref() == Some(invite_id)
            }) {
                continue;
            }
            self.hold(request).await?;
            match tailscale.invite(invite_id).await {
                Ok(Some(invite)) if !invite.accepted => {
                    links.push(format!("• {machine}: {}", invite.url));
                    pending.push((key, invite_id));
                }
                Ok(_) => {}
                Err(err) => {
                    return Ok(failed(
                        STEP_DM,
                        &format!("Einladung nicht lesbar: {}", err.german()),
                    ))
                }
            }
        }
        if links.is_empty() {
            return Ok(previous
                .filter(|step| step.state == StepState::Ok)
                .cloned()
                .unwrap_or_else(|| ok(STEP_DM, None, "keine neuen Einladungen")));
        }
        let text = format!(
            "Hey, du hast Dev-Rechte auf dem Deutschen Deadlock Community Server bekommen.\nÖffne diese Links, um die Server in deinem Tailscale freizuschalten. Jeder Link funktioniert nur einmal, teile sie bitte mit niemandem:\n{}",
            links.join("\n")
        );
        self.hold(request).await?;
        if self
            .discord
            .send_dm(request.target_user_id, &text)
            .await
            .is_err()
        {
            return Ok(failed(
                STEP_DM,
                &format!(
                    "DM an <@{}> ging nicht raus. Die Links poste ich nicht öffentlich. Die Person muss DMs vom Server erlauben und darf Bot-Nachrichten nicht abbestellt haben, dann erneut versuchen.",
                    request.target_user_id
                ),
            ));
        }
        for (key, invite_id) in pending {
            if let Err(err) = self
                .store
                .mark_link_sent(request.target_user_id, key, invite_id)
                .await
            {
                tracing::warn!(%err, request_id = request.id, step = key, "dev_access_link_mark_failed");
            }
        }
        Ok(ok(STEP_DM, None, "Links per DM geschickt"))
    }

    async fn revoke_step(
        &self,
        request: &Request,
        key: &str,
        grant: Option<&Grant>,
        identity: Option<&Account>,
    ) -> Result<StepRecord, Lost> {
        if key == STEP_ROLE {
            return self.revoke_role(request, key).await;
        }
        if let Some(repo) = key.strip_prefix(GITHUB_PREFIX) {
            return self.revoke_github(request, key, repo, identity).await;
        }
        if let Some(machine) = key.strip_prefix(TAILSCALE_PREFIX) {
            return self.revoke_tailscale(request, key, machine, grant).await;
        }
        Ok(failed(key, "unbekannter Schritt"))
    }

    async fn revoke_role(&self, request: &Request, key: &str) -> Result<StepRecord, Lost> {
        self.hold(request).await?;
        let removed = self
            .discord
            .remove_role(
                self.config.guild_id,
                request.target_user_id,
                self.config.dev_role_id,
            )
            .await;
        let Err(err) = removed else {
            return Ok(ok(key, None, "Rolle entfernt"));
        };
        tracing::warn!(%err, request_id = request.id, "dev_access_role_remove_failed");
        self.hold(request).await?;
        Ok(
            match self
                .discord
                .member_roles(self.config.guild_id, request.target_user_id)
                .await
            {
                Ok(None) => ok(key, None, "nicht mehr auf dem Server"),
                _ => failed(key, ROLE_HELP_REMOVE),
            },
        )
    }

    async fn revoke_github(
        &self,
        request: &Request,
        key: &str,
        repo: &str,
        identity: Option<&Account>,
    ) -> Result<StepRecord, Lost> {
        let Some(github) = &self.github else {
            return Ok(failed(key, "GitHub-Zugang fehlt"));
        };
        let Some(identity) = identity else {
            return Ok(manual(
                key,
                "kein GitHub-Name bekannt, bitte im Repo von Hand prüfen oder die Anfrage mit GitHub-Namen neu schreiben",
            ));
        };
        self.hold(request).await?;
        let login = match resolve_login(github.as_ref(), &identity.login, identity.user_id).await {
            Ok(login) => login,
            Err(detail) => return Ok(failed(key, &detail)),
        };
        self.hold(request).await?;
        if let Err(err) = github.remove_collaborator(repo, &login).await {
            return Ok(failed(key, &err.german()));
        }
        self.hold(request).await?;
        let pending = match github.pending_invitations(repo, &login).await {
            Ok(pending) => pending,
            Err(err) => {
                return Ok(failed(
                    key,
                    &format!("offene Einladungen nicht lesbar: {}", err.german()),
                ))
            }
        };
        for invitation in &pending {
            self.hold(request).await?;
            if let Err(err) = github.delete_invitation(repo, *invitation).await {
                return Ok(failed(
                    key,
                    &format!("Einladung nicht zurückgezogen: {}", err.german()),
                ));
            }
        }
        if self.forget_grant(request, key).await.is_err() {
            return Ok(failed(
                key,
                "entfernt, aber nicht gespeichert, bitte erneut versuchen",
            ));
        }
        Ok(ok(key, None, "Zugriff entfernt"))
    }

    async fn revoke_tailscale(
        &self,
        request: &Request,
        key: &str,
        machine: &str,
        grant: Option<&Grant>,
    ) -> Result<StepRecord, Lost> {
        let Some(tailscale) = &self.tailscale else {
            return Ok(failed(key, "Tailscale-Zugang fehlt"));
        };
        let Some(invite_id) = grant.and_then(|grant| grant.external_id.as_deref()) else {
            return Ok(manual(
                key,
                "keine vom Bot erstellte Freigabe erfasst, bitte in Tailscale von Hand prüfen",
            ));
        };
        self.hold(request).await?;
        match tailscale.delete_invite(invite_id).await {
            Ok(()) | Err(ApiError::NotFound) => {}
            Err(err) => return Ok(failed(key, &err.german())),
        }
        self.hold(request).await?;
        let listed = match tailscale.device_id(machine).await {
            Ok(device) => {
                self.hold(request).await?;
                tailscale
                    .invite_ids(&device)
                    .await
                    .map(|ids| ids.iter().any(|id| id == invite_id))
            }
            Err(ApiError::NotFound) => {
                self.hold(request).await?;
                tailscale
                    .invite(invite_id)
                    .await
                    .map(|invite| invite.is_some())
            }
            Err(err) => Err(err),
        };
        match listed {
            Ok(false) | Err(ApiError::NotFound) => {}
            Ok(true) => return Ok(failed(key, "Einladung ist nach dem Löschen noch vorhanden")),
            Err(err) => {
                return Ok(failed(
                    key,
                    &format!("Prüfung fehlgeschlagen: {}", err.german()),
                ))
            }
        }
        if self.forget_grant(request, key).await.is_err() {
            return Ok(failed(
                key,
                "gelöscht, aber nicht gespeichert, bitte erneut versuchen",
            ));
        }
        Ok(ok(
            key,
            Some(invite_id.to_owned()),
            "Einladung gelöscht und nicht mehr gelistet",
        ))
    }

    async fn forget_grant(&self, request: &Request, key: &str) -> Result<(), String> {
        self.store
            .revoke_grant(request.target_user_id, request.id, key)
            .await
            .inspect_err(|err| {
                tracing::warn!(%err, request_id = request.id, step = key, "dev_access_grant_revoke_store_failed");
            })
    }
}

#[async_trait::async_trait]
impl InteractionHandler for DevAccess {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        self.handle_click(&interaction).await
    }
}

#[derive(Clone)]
struct Account {
    login: String,
    user_id: Option<u64>,
}

impl Account {
    fn from_grant(grant: &Grant) -> Option<Self> {
        grant.github_login.clone().map(|login| Self {
            login,
            user_id: grant.github_user_id,
        })
    }

    fn of<'a>(grants: impl IntoIterator<Item = &'a Grant>) -> Option<Self> {
        let mut accounts: Vec<Self> = grants.into_iter().filter_map(Self::from_grant).collect();
        accounts.sort_by_key(|account| account.user_id.is_none());
        accounts.into_iter().next()
    }

    fn is(&self, user_id: u64, login: &str) -> bool {
        match self.user_id {
            Some(stored) => stored == user_id,
            None => self.login.eq_ignore_ascii_case(login),
        }
    }
}

async fn resolve_login(
    github: &dyn GithubPort,
    login: &str,
    user_id: Option<u64>,
) -> Result<String, String> {
    let Some(user_id) = user_id else {
        return Ok(login.to_owned());
    };
    match github.login_by_id(user_id).await {
        Ok(Some(current)) => Ok(current),
        Ok(None) | Err(ApiError::NotFound) => Err(format!(
            "das GitHub-Konto `{login}` ist nicht mehr auffindbar, bitte im Repo von Hand prüfen"
        )),
        Err(err) => Err(format!("GitHub-Konto nicht prüfbar: {}", err.german())),
    }
}

fn step_plan(action: Action, scope: &Scope) -> Vec<(String, String)> {
    let mut plan = vec![(STEP_ROLE.to_owned(), "Discord-Rolle".to_owned())];
    plan.extend(
        scope
            .repos
            .iter()
            .map(|repo| (format!("{GITHUB_PREFIX}{repo}"), format!("GitHub {repo}"))),
    );
    plan.extend(scope.machines.iter().map(|machine| {
        (
            format!("{TAILSCALE_PREFIX}{machine}"),
            format!("Tailscale {machine}"),
        )
    }));
    if action == Action::Grant {
        plan.push((STEP_DM.to_owned(), "Einladungslinks per DM".to_owned()));
    }
    plan
}

fn record(key: &str, state: StepState, external_id: Option<String>, detail: &str) -> StepRecord {
    StepRecord {
        key: key.to_owned(),
        state,
        external_id,
        detail: detail.to_owned(),
    }
}

fn ok(key: &str, external_id: Option<String>, detail: &str) -> StepRecord {
    record(key, StepState::Ok, external_id, detail)
}

fn manual(key: &str, detail: &str) -> StepRecord {
    record(key, StepState::Manual, None, detail)
}

fn failed(key: &str, detail: &str) -> StepRecord {
    record(key, StepState::Failed, None, detail)
}

fn parse_custom_id(custom_id: &str) -> Option<(&str, i64)> {
    let rest = custom_id.strip_prefix(CUSTOM_ID_PREFIX)?;
    let (verb, id) = rest.split_once(':')?;
    if !matches!(verb, "ok" | "no") {
        return None;
    }
    Some((verb, id.parse().ok().filter(|id: &i64| *id > 0)?))
}

fn buttons(entries: &[(&str, &str, i64, u8)]) -> Value {
    let components: Vec<Value> = entries
        .iter()
        .map(|(label, verb, id, style)| {
            json!({
                "type": 2,
                "style": style,
                "label": label,
                "custom_id": format!("{CUSTOM_ID_PREFIX}{verb}:{id}"),
            })
        })
        .collect();
    json!([{ "type": 1, "components": components }])
}

fn message_body(text: &str, components: Option<Value>) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("content".into(), Value::String(text.to_owned()));
    body.insert("allowed_mentions".into(), json!({ "parse": [] }));
    if let Some(components) = components {
        body.insert("components".into(), components);
    }
    body
}

fn ephemeral(text: &str) -> BridgeReply {
    BridgeReply {
        content: Some(text.to_owned()),
        ephemeral: true,
        message_flags: Some(EPHEMERAL_FLAG),
        allowed_mentions: Some(json!({ "parse": [] })),
        ..Default::default()
    }
}
