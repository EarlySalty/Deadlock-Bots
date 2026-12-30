use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dl_community::brain_privacy::BrainPrivacyGate;
use dl_discord::{BridgeInteraction, BridgeReply, InteractionHandler};
use serde_json::{json, Map, Value};
use tokio::time::Instant;

use super::config::{valid_github_name, DevAccessConfig};
use super::ports::{
    Action, ApiError, Claim, DevAccessStore, DiscordAccessPort, DiscordError, GithubInvite,
    GithubPort, Grant, IntentExtractor, LinkDelivery, NewRequest, Request, StepRecord, StepState,
    TailscalePort,
};
use super::text::{is_dev_access_candidate, login_in_text, own_text, target_ids};
use super::CUSTOM_ID_PREFIX;

const STEP_ROLE: &str = "discord_role";
const STEP_DM: &str = "dm_links";
const GITHUB_PREFIX: &str = "github:";
const TAILSCALE_PREFIX: &str = "tailscale:";
const CLOSED: &str = "closed";
const LINKS_UNSENT: &str = "unsent:";
const LINKS_SENT: &str = "sent:";
const LINKS_SETTLED: &str = "settled";
const LINK_STATUS_UNSAVED: &str =
    "der Versandstatus konnte nicht gespeichert werden, bitte erneut versuchen.";
const EPHEMERAL_FLAG: u64 = 1 << 6;
const STALE_RUN: Duration = Duration::from_secs(15 * 60);
const RECOVERY_EVERY: Duration = Duration::from_secs(60);
const RECOVERY_EDIT_ATTEMPTS: u8 = 10;
const INTERRUPTED_TEXT: &str = "Die Bearbeitung dieser Anfrage wurde unterbrochen. Mit „Erneut versuchen“ hole ich die offenen Schritte nach.";
const REPO_MISSING: &str =
    "GitHub findet das Repo nicht (gelöscht, umbenannt oder kein Zugriff), bitte von Hand prüfen";
const MESSAGE_LIMIT: usize = 1900;
const FINISH_ATTEMPTS: u8 = 3;
const FINISH_PAUSE: Duration = Duration::from_millis(500);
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
    unedited: Mutex<Vec<(Request, u8)>>,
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
            unedited: Mutex::new(Vec::new()),
        })
    }

    pub fn spawn_recovery(self: &Arc<Self>) {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let mut unedited = Vec::new();
            loop {
                let older_than = this.started.elapsed().min(STALE_RUN);
                unedited.append(&mut this.take_unedited());
                this.recover(older_than, None, &mut unedited).await;
                tokio::time::sleep(RECOVERY_EVERY).await;
            }
        });
    }

    fn take_unedited(&self) -> Vec<(Request, u8)> {
        self.unedited
            .lock()
            .map(|mut open| std::mem::take(&mut *open))
            .unwrap_or_default()
    }

    async fn release_stale(&self, target: u64) {
        let mut open = Vec::new();
        self.recover(STALE_RUN, Some(target), &mut open).await;
        if let Ok(mut unedited) = self.unedited.lock() {
            unedited.append(&mut open);
        }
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
                tracing::warn!(?err, user_id, "dev_access_author_roles_unavailable");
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
        match action {
            Action::Grant => self.prepare_grant(target, login).await,
            Action::Revoke => self.prepare_revoke(target, login).await,
        }
    }

    async fn prepare_grant(&self, target: u64, login: Option<String>) -> Result<Prepared, String> {
        if let Some(message) = self.missing_access() {
            return Err(message);
        }
        let github = self
            .github
            .clone()
            .ok_or_else(|| "GitHub-Zugang fehlt.".to_owned())?;
        let stored = self.stored_account(target).await?;
        let login = login.ok_or_else(|| {
            "Für Dev-Rechte brauche ich den GitHub-Namen, zum Beispiel: GitHub-Name max-mustermann."
                .to_owned()
        })?;
        match self.discord.member_roles(self.config.guild_id, target).await {
            Ok(Some(_)) => {}
            Ok(None) | Err(DiscordError::MemberGone) => {
                return Err(format!("<@{target}> ist nicht auf dem Server."))
            }
            Err(DiscordError::Forbidden | DiscordError::Refused(_)) => {
                return Err("Ich darf die Person auf Discord nicht prüfen. Bitte die Rechte der Bot-Rolle prüfen.".into())
            }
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
        if let Some(holder) = self.account_holder(user.id, target).await? {
            return Err(format!(
                "Das GitHub-Konto `{}` ist schon für <@{holder}> eingetragen. Entzieh dort zuerst die Dev-Rechte.",
                user.login
            ));
        }
        Ok(Prepared {
            action: Action::Grant,
            target,
            github_login: Some(user.login),
            github_user_id: Some(user.id),
        })
    }

    async fn prepare_revoke(&self, target: u64, login: Option<String>) -> Result<Prepared, String> {
        let (github_login, github_user_id) = match self.stored_account(target).await? {
            Some(account) => self.revoke_stored_account(target, account, login).await?,
            None => match login {
                Some(named) => self.revoke_named_account(target, named).await?,
                None => (None, None),
            },
        };
        Ok(Prepared {
            action: Action::Revoke,
            target,
            github_login,
            github_user_id,
        })
    }

    async fn revoke_stored_account(
        &self,
        target: u64,
        account: Account,
        named: Option<String>,
    ) -> Result<(Option<String>, Option<u64>), String> {
        let current = match &self.github {
            Some(github) => self.prompt_login(github.as_ref(), &account).await.ok(),
            None => None,
        };
        let Some(current) = current else {
            return Ok((Some(account.login), account.user_id));
        };
        if let Some(named) = named.filter(|named| {
            !named.eq_ignore_ascii_case(&current) && !named.eq_ignore_ascii_case(&account.login)
        }) {
            return Err(format!(
                "Für <@{target}> ist das GitHub-Konto `{current}` eingetragen, nicht `{named}`. Schreib die Anfrage ohne GitHub-Namen."
            ));
        }
        Ok((Some(current), account.user_id))
    }

    async fn revoke_named_account(
        &self,
        target: u64,
        named: String,
    ) -> Result<(Option<String>, Option<u64>), String> {
        let Some(github) = &self.github else {
            return Err(format!(
                "Ohne GitHub-Zugang kann ich `{named}` nicht prüfen. Schreib die Anfrage ohne GitHub-Namen."
            ));
        };
        match github.user(&named).await {
            Ok(Some(user)) => {
                if let Some(holder) = self.account_holder(user.id, target).await? {
                    return Err(format!(
                        "Das GitHub-Konto `{}` ist für <@{holder}> eingetragen, nicht für <@{target}>. Schreib die Anfrage ohne GitHub-Namen.",
                        user.login
                    ));
                }
                Ok((Some(user.login), Some(user.id)))
            }
            Ok(None) | Err(ApiError::NotFound) => Err(format!(
                "Ein GitHub-Konto `{named}` gibt es nicht. Prüf den Namen oder schreib die Anfrage ohne GitHub-Namen."
            )),
            Err(err) => Err(format!(
                "Ich konnte den GitHub-Namen nicht prüfen: {}. Du kannst die Anfrage auch ohne GitHub-Namen schreiben.",
                err.german()
            )),
        }
    }

    async fn account_holder(&self, user_id: u64, target: u64) -> Result<Option<u64>, String> {
        self.store.account_holder(user_id, target).await.map_err(|_| {
            "Die gespeicherten Dev-Rechte sind gerade nicht lesbar. Versuch es bitte gleich noch einmal.".to_owned()
        })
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
        let github = match (action, login) {
            (Action::Grant, login) => format!(
                "• GitHub `{}`: Schreibzugriff auf {repo_count} Repos ({repos})",
                login.unwrap_or_default()
            ),
            (Action::Revoke, Some(login)) => format!(
                "• GitHub `{login}`: Zugriff und offene Einladungen auf {repo_count} Repos entfernen ({repos})"
            ),
            (Action::Revoke, None) => format!(
                "• GitHub: kein Name bekannt, dort passiert nichts. Bitte die {repo_count} Repos von Hand prüfen ({repos})"
            ),
        };
        match action {
            Action::Grant => vec![
                format!("• Discord-Rolle <@&{}>", self.config.dev_role_id),
                github,
                format!("• Tailscale-Freigabe der Server {machines}"),
                format!("• Die Tailscale-Einladungslinks schicke ich <@{target}> per DM"),
            ],
            Action::Revoke => vec![
                format!("• Discord-Rolle <@&{}> entfernen", self.config.dev_role_id),
                github,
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
            return match self.cancelled(id, interaction.user_id).await {
                Ok(true) => {
                    self.edit_prompt(&request, "Dev-Rechte-Anfrage abgebrochen.", false)
                        .await;
                    ephemeral("Abgebrochen.")
                }
                Ok(false) => ephemeral("Die Anfrage läuft schon oder ist bereits erledigt."),
                Err(err) => {
                    tracing::warn!(%err, request_id = id, "dev_access_cancel_unconfirmed");
                    ephemeral("Gerade ist unklar, ob die Anfrage abgebrochen wurde. Klick bitte gleich noch einmal auf „Abbrechen“.")
                }
            };
        }
        self.release_stale(request.target_user_id).await;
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
                tracing::warn!(%err, request_id = id, "dev_access_claim_unconfirmed");
                return ephemeral("Gerade ist unklar, ob die Anfrage gestartet wurde. Klick bitte gleich noch einmal. Steht dann da, dass sie schon läuft, versuch es in 15 Minuten wieder.");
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

    async fn cancelled(&self, id: i64, clicker: u64) -> Result<bool, String> {
        Ok(self.store.cancel(id, clicker).await?
            || (self.store.get(id).await?).is_some_and(|request| request.cancelled))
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
        if !self.finish_run(request, !retry).await {
            return self.abandon(request).await;
        }
        let mut parts = self.summary(request, &results).into_iter();
        let first = parts.next().unwrap_or_default();
        self.edit_prompt(request, &first, retry).await;
        let rest: Vec<String> = parts.collect();
        if rest.is_empty() {
            return ephemeral(&first);
        }
        let note = if self.post_rest(request, &rest).await {
            "Der Rest steht an der Anfrage im Kanal."
        } else {
            "Den Rest konnte ich nicht in den Kanal schreiben."
        };
        ephemeral(&format!("{first}\n{note}"))
    }

    async fn finish_run(&self, request: &Request, complete: bool) -> bool {
        for attempt in 1..=FINISH_ATTEMPTS {
            match self.store.finish(request.id, request.claim, complete).await {
                Ok(true) => return true,
                Ok(false) => return attempt > 1 && self.still_claimed(request).await,
                Err(err) => {
                    tracing::warn!(%err, request_id = request.id, "dev_access_finish_failed");
                    tokio::time::sleep(FINISH_PAUSE).await;
                }
            }
        }
        true
    }

    async fn still_claimed(&self, request: &Request) -> bool {
        matches!(self.store.get(request.id).await, Ok(Some(current)) if current.claim == request.claim)
    }

    async fn post_rest(&self, request: &Request, parts: &[String]) -> bool {
        let Some(message_id) = request.prompt_message_id else {
            return false;
        };
        let mut posted = true;
        for part in parts {
            if let Err(err) = self
                .discord
                .reply(request.channel_id, message_id, message_body(part, None))
                .await
            {
                tracing::warn!(%err, request_id = request.id, "dev_access_summary_send_failed");
                posted = false;
            }
        }
        posted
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

    fn summary(&self, request: &Request, results: &[StepResult]) -> Vec<String> {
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
        lines.extend(result_lines(results));
        if has(StepState::Failed) {
            lines.push("Mit „Erneut versuchen“ hole ich die offenen Schritte nach.".into());
        }
        split_messages(&lines)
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
            } else if let Some(step) = done.filter(|step| reusable(request.action, step)) {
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
                Err(err) => role_add_failure(key, err),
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
            Ok(Some(login)) => login,
            Ok(None) => {
                return Ok(manual(
                    key,
                    "das GitHub-Konto ist nicht mehr auffindbar, bitte zuerst die Dev-Rechte entziehen und dann mit einem gültigen Konto neu vergeben",
                ))
            }
            Err(err) => return Ok(api_failure(key, "GitHub-Konto nicht prüfbar", &err)),
        };
        let (external_id, detail) = if self.owns_repos(&login) {
            (
                "collaborator".to_owned(),
                "gehört das Repo, Zugriff besteht schon",
            )
        } else {
            self.hold(request).await?;
            match github.invite(repo, &login).await {
                Ok(GithubInvite::Invited(id)) => (id.to_string(), "Einladung verschickt"),
                Ok(GithubInvite::AlreadyCollaborator) => {
                    ("collaborator".to_owned(), "hatte schon Zugriff")
                }
                Err(ApiError::NotFound) => return Ok(manual(key, REPO_MISSING)),
                Err(err) => return Ok(api_failure(key, "", &err)),
            }
        };
        if self
            .remember_grant(request, key, Some(&login), &external_id, false)
            .await
            .is_err()
        {
            return Ok(failed(
                key,
                "eingeladen, aber das Speichern ist nicht bestätigt, bitte erneut versuchen",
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
        let mut prior_share_unknown = false;
        if let Some(existing) = grant.and_then(|grant| grant.external_id.as_deref()) {
            self.hold(request).await?;
            match tailscale.invite(existing).await {
                Ok(Some(_)) => {
                    return Ok(ok(key, Some(existing.to_owned()), "Freigabe besteht schon"))
                }
                Ok(None) | Err(ApiError::NotFound) => prior_share_unknown = true,
                Err(err) => return Ok(api_failure(key, "", &err)),
            }
        }
        self.hold(request).await?;
        let device = match tailscale.device_id(machine).await {
            Ok(device) => device,
            Err(err) => return Ok(api_failure(key, "Server nicht gefunden", &err)),
        };
        self.hold(request).await?;
        let invite = match tailscale.create_invite(&device).await {
            Ok(invite) => invite,
            Err(err @ ApiError::InviteUnknown) => return Ok(settled(key, &err.german())),
            Err(err) => return Ok(api_failure(key, "", &err)),
        };
        if self
            .remember_grant(request, key, None, &invite.id, prior_share_unknown)
            .await
            .is_ok()
        {
            return Ok(ok(key, Some(invite.id), "Einladung erstellt"));
        }
        Ok(match tailscale.delete_invite(&invite.id).await {
            Ok(()) => failed(key, "Speichern der Einladung nicht bestätigt, Einladung wieder gelöscht"),
            Err(_) => failed(
                key,
                "Speichern der Einladung nicht bestätigt, Löschen auch nicht, bitte in Tailscale prüfen",
            ),
        })
    }

    async fn remember_grant(
        &self,
        request: &Request,
        key: &str,
        login: Option<&str>,
        external_id: &str,
        prior_share_unknown: bool,
    ) -> Result<(), String> {
        let grant = Grant {
            resource: key.to_owned(),
            github_login: login.map(str::to_owned),
            github_user_id: login.and(request.github_user_id),
            external_id: Some(external_id.to_owned()),
            link_delivery: LinkDelivery::Pending,
            prior_share_unknown,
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
        if let Some(step) = previous.filter(|step| has_open_links(step)) {
            if !self.close_links(request, step).await {
                return Ok(StepRecord {
                    external_id: step.external_id.clone(),
                    ..failed(STEP_DM, LINK_STATUS_UNSAVED)
                });
            }
        }
        let grants = match self.grants_by_resource(request.target_user_id).await {
            Ok(grants) => grants,
            Err(err) => {
                tracing::warn!(%err, request_id = request.id, "dev_access_grants_load_failed");
                return Err(Lost);
            }
        };
        let mut links = Vec::new();
        let mut pending = Vec::new();
        let mut uncertain_machines = Vec::new();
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
            let matching_delivery = grants
                .get(key)
                .filter(|grant| grant.external_id.as_deref() == Some(invite_id))
                .map(|grant| grant.link_delivery);
            match matching_delivery {
                Some(LinkDelivery::Sent) => continue,
                Some(LinkDelivery::Uncertain { request_id }) if request_id == request.id => {
                    self.hold(request).await?;
                    match tailscale.invite(invite_id).await {
                        Ok(Some(invite)) if invite.accepted => {
                            if let Err(err) = self
                                .store
                                .mark_link_sent(request.target_user_id, key, invite_id)
                                .await
                            {
                                tracing::warn!(%err, request_id = request.id, step = key, "dev_access_link_mark_failed");
                            }
                        }
                        _ => uncertain_machines.push(machine),
                    }
                    continue;
                }
                _ => {}
            }
            self.hold(request).await?;
            match tailscale.invite(invite_id).await {
                Ok(Some(invite)) if !invite.accepted => {
                    links.push(format!("• {machine}: {}", invite.url));
                    pending.push((key, invite_id, machine));
                }
                Ok(Some(_)) => {
                    if let Err(err) = self
                        .store
                        .mark_link_sent(request.target_user_id, key, invite_id)
                        .await
                    {
                        tracing::warn!(%err, request_id = request.id, step = key, "dev_access_link_mark_failed");
                    }
                }
                Ok(None) | Err(ApiError::NotFound) => {
                    return Ok(failed(
                        STEP_DM,
                        &format!(
                            "die Einladung für {machine} ist nicht mehr da, bitte erneut versuchen"
                        ),
                    ))
                }
                Err(err) => return Ok(api_failure(STEP_DM, "Einladung nicht lesbar", &err)),
            }
        }
        if links.is_empty() {
            if !uncertain_machines.is_empty() {
                return Ok(uncertain_dm_step(
                    request.target_user_id,
                    &uncertain_machines,
                    false,
                ));
            }
            return Ok(previous
                .filter(|step| step.state == StepState::Ok)
                .map(|step| ok(STEP_DM, None, &step.detail))
                .unwrap_or_else(|| ok(STEP_DM, None, "keine neuen Einladungen")));
        }
        let text = format!(
            "Hey, du hast Dev-Rechte auf dem Deutschen Deadlock Community Server bekommen.\nÖffne diese Links, um die Server in deinem Tailscale freizuschalten. Jeder Link funktioniert nur einmal, teile sie bitte mit niemandem:\n{}",
            links.join("\n")
        );
        self.hold(request).await?;
        let unsent = Some(link_note(LINKS_UNSENT, &pending));
        let unsaved = StepRecord {
            external_id: unsent.clone(),
            ..failed(STEP_DM, LINK_STATUS_UNSAVED)
        };
        if !self.reserve_links(request, &pending, &unsaved).await {
            self.settle_links(request, &unsaved).await;
            return Ok(unsaved);
        }
        self.hold(request).await?;
        let mut unclear = uncertain_machines.clone();
        unclear.extend(pending.iter().map(|(_, _, machine)| *machine));
        let sending = StepRecord {
            external_id: Some(LINKS_SETTLED.to_owned()),
            ..uncertain_dm_step(request.target_user_id, &unclear, false)
        };
        if !self.store_link_step(request, &sending).await {
            self.settle_links(request, &unsaved).await;
            return Ok(unsaved);
        }
        if let Err(err) = self.discord.send_dm(request.target_user_id, &text).await {
            if err == DiscordError::Uncertain {
                return Ok(sending);
            }
            let mut step = dm_failure(request.target_user_id, err);
            step.external_id = unsent;
            self.settle_links(request, &step).await;
            if !uncertain_machines.is_empty() {
                step.detail.push_str(&format!(
                    " Außerdem bleibt die frühere DM-Zustellung ({}) unklar.",
                    uncertain_machines.join(", ")
                ));
            }
            return Ok(step);
        }
        let mut step = if uncertain_machines.is_empty() {
            ok(STEP_DM, None, "Links per DM geschickt")
        } else {
            uncertain_dm_step(request.target_user_id, &uncertain_machines, true)
        };
        step.external_id = Some(link_note(LINKS_SENT, &pending));
        self.settle_links(request, &step).await;
        Ok(step)
    }

    async fn reserve_links(
        &self,
        request: &Request,
        pending: &[(&str, &str, &str)],
        unsaved: &StepRecord,
    ) -> bool {
        if !self.store_link_step(request, unsaved).await {
            return false;
        }
        for &(key, invite_id, _) in pending {
            if let Err(err) = self
                .store
                .mark_link_uncertain(request.target_user_id, key, invite_id, request.id)
                .await
            {
                tracing::warn!(%err, request_id = request.id, step = key, "dev_access_link_uncertain_mark_failed");
                return false;
            }
        }
        true
    }

    async fn close_links(&self, request: &Request, step: &StepRecord) -> bool {
        let settled = StepRecord {
            external_id: Some(LINKS_SETTLED.to_owned()),
            ..step.clone()
        };
        self.settle_links(request, step).await && self.store_link_step(request, &settled).await
    }

    async fn store_link_step(&self, request: &Request, step: &StepRecord) -> bool {
        self.store
            .record_step(request.id, step)
            .await
            .inspect_err(|err| {
                tracing::warn!(%err, request_id = request.id, step = %step.key, "dev_access_step_store_failed");
            })
            .is_ok()
    }

    async fn settle_links(&self, request: &Request, step: &StepRecord) -> bool {
        let (sent, keys) = noted_links(step);
        for _ in 0..FINISH_ATTEMPTS {
            let written = match self.grants_by_resource(request.target_user_id).await {
                Ok(grants) => {
                    let open: Vec<&Grant> = keys
                        .iter()
                        .filter_map(|key| grants.get(*key))
                        .filter(|grant| {
                            grant.link_delivery
                                == LinkDelivery::Uncertain {
                                    request_id: request.id,
                                }
                        })
                        .collect();
                    if open.is_empty() {
                        return true;
                    }
                    self.write_link_outcome(request, &open, sent).await
                }
                Err(err) => Err(err),
            };
            if let Err(err) = written {
                tracing::warn!(%err, request_id = request.id, "dev_access_link_settle_failed");
                tokio::time::sleep(FINISH_PAUSE).await;
            }
        }
        false
    }

    async fn write_link_outcome(
        &self,
        request: &Request,
        open: &[&Grant],
        sent: bool,
    ) -> Result<(), String> {
        let target = request.target_user_id;
        for grant in open {
            let invite_id = grant.external_id.as_deref().unwrap_or_default();
            if sent {
                self.store
                    .mark_link_sent(target, &grant.resource, invite_id)
                    .await?;
            } else {
                self.store
                    .clear_link_uncertain(target, &grant.resource, invite_id, request.id)
                    .await?;
            }
        }
        Ok(())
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
        if err != DiscordError::MemberGone {
            self.hold(request).await?;
            let member = self
                .discord
                .member_roles(self.config.guild_id, request.target_user_id)
                .await;
            if !matches!(member, Ok(None) | Err(DiscordError::MemberGone)) {
                return Ok(role_remove_failure(key, err));
            }
        }
        Ok(ok(key, None, "nicht mehr auf dem Server"))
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
            Ok(Some(login)) => login,
            Ok(None) => return self.revoke_gone_account(request, key, repo, identity).await,
            Err(err) => return Ok(api_failure(key, "GitHub-Konto nicht prüfbar", &err)),
        };
        if self.owns_repos(&login) {
            return Ok(self
                .close_grant(
                    request,
                    key,
                    settled(
                        key,
                        "gehört das Repo, dieser Zugriff lässt sich nicht entziehen",
                    ),
                )
                .await);
        }
        self.hold(request).await?;
        let pending = match github.pending_invitations(repo, &login).await {
            Ok(pending) => pending,
            Err(ApiError::NotFound) => return Ok(self.repo_gone(request, key).await),
            Err(err) => return Ok(api_failure(key, "offene Einladungen nicht lesbar", &err)),
        };
        for invitation in &pending {
            self.hold(request).await?;
            if let Err(err) = github.delete_invitation(repo, *invitation).await {
                return Ok(api_failure(
                    key,
                    "Zurückziehen der Einladung nicht bestätigt",
                    &err,
                ));
            }
        }
        self.hold(request).await?;
        if let Err(err) = github.remove_collaborator(repo, &login).await {
            return Ok(api_failure(key, "", &err));
        }
        Ok(self
            .close_grant(request, key, ok(key, None, "Zugriff entfernt"))
            .await)
    }

    async fn revoke_gone_account(
        &self,
        request: &Request,
        key: &str,
        repo: &str,
        identity: &Account,
    ) -> Result<StepRecord, Lost> {
        let (Some(github), Some(user_id)) = (&self.github, identity.user_id) else {
            return Ok(manual(
                key,
                &format!(
                    "GitHub zeigt kein Konto `{}`, bitte im Repo von Hand prüfen",
                    identity.login
                ),
            ));
        };
        self.hold(request).await?;
        Ok(match github.account_on_repo(repo, user_id).await {
            Ok(false) => {
                self.close_grant(
                    request,
                    key,
                    ok(
                        key,
                        None,
                        "Konto nicht mehr abrufbar, im Repo stehen weder Zugriff noch Einladung dafür",
                    ),
                )
                .await
            }
            Ok(true) => failed(
                key,
                &format!(
                    "GitHub zeigt das Konto `{}` nicht mehr an, im Repo steht aber noch ein Zugriff oder eine Einladung. Bitte dort von Hand entfernen und dann erneut versuchen",
                    identity.login
                ),
            ),
            Err(ApiError::NotFound) => self.repo_gone(request, key).await,
            Err(err) => api_failure(key, "Zugriff nicht prüfbar", &err),
        })
    }

    async fn repo_gone(&self, request: &Request, key: &str) -> StepRecord {
        let record = settled(key, REPO_MISSING);
        self.close_grant(request, key, record).await
    }

    async fn close_grant(&self, request: &Request, key: &str, record: StepRecord) -> StepRecord {
        if self.forget_grant(request, key).await.is_err()
            && !self.grant_is_closed(request, key).await
        {
            return failed(
                key,
                "bearbeitet, aber das Speichern ist nicht bestätigt, bitte erneut versuchen",
            );
        }
        record
    }

    async fn grant_is_closed(&self, request: &Request, key: &str) -> bool {
        match self.store.active_grants(request.target_user_id).await {
            Ok(grants) => !grants.iter().any(|grant| grant.resource == key),
            Err(err) => {
                tracing::warn!(%err, request_id = request.id, step = key, "dev_access_grant_revoke_unconfirmed");
                false
            }
        }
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
        let Some((grant, invite_id)) =
            grant.and_then(|grant| Some((grant, grant.external_id.as_deref()?)))
        else {
            return Ok(manual(
                key,
                "keine vom Bot erstellte Freigabe erfasst, bitte in Tailscale von Hand prüfen",
            ));
        };
        self.hold(request).await?;
        let accepted = match tailscale.invite(invite_id).await {
            Ok(invite) => invite.map(|invite| invite.accepted),
            Err(ApiError::NotFound) => None,
            Err(err) => return Ok(api_failure(key, "Einladung nicht lesbar", &err)),
        };
        let unused = accepted == Some(false) && !grant.prior_share_unknown;
        self.hold(request).await?;
        match tailscale.delete_invite(invite_id).await {
            Ok(()) | Err(ApiError::NotFound) => {}
            Err(ApiError::Refused(_)) if !unused => {
                let record = record(
                    key,
                    StepState::Manual,
                    Some(invite_id.to_owned()),
                    "die Einladung ließ sich nicht löschen, bitte die Freigabe in der Tailscale-Konsole prüfen und entfernen",
                );
                return Ok(self.close_grant(request, key, record).await);
            }
            Err(err) => return Ok(api_failure(key, "", &err)),
        }
        self.hold(request).await?;
        let listed = match tailscale.device_id(machine).await {
            Ok(device) => {
                self.hold(request).await?;
                tailscale
                    .device_invites(&device)
                    .await
                    .map(|invites| invites.iter().any(|invite| invite.id == invite_id))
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
            Err(err) => return Ok(api_failure(key, "Prüfung fehlgeschlagen", &err)),
        }
        let (state, detail) = if unused {
            (StepState::Ok, "Einladung gelöscht und nicht mehr gelistet")
        } else if accepted == Some(true) {
            (StepState::Manual, "Einladung gelöscht. Sie war schon angenommen, bitte in der Tailscale-Konsole prüfen, ob die Freigabe noch besteht")
        } else {
            (StepState::Manual, "ob eine Einladung angenommen wurde, ist nicht mehr feststellbar, bitte die Freigabe in der Tailscale-Konsole prüfen")
        };
        let record = record(key, state, Some(invite_id.to_owned()), detail);
        Ok(self.close_grant(request, key, record).await)
    }

    fn owns_repos(&self, login: &str) -> bool {
        login.eq_ignore_ascii_case(&self.config.github.owner)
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
) -> Result<Option<String>, ApiError> {
    let found = match user_id {
        Some(user_id) => github.login_by_id(user_id).await,
        None => github
            .user(login)
            .await
            .map(|user| user.map(|user| user.login)),
    };
    match found {
        Err(ApiError::NotFound) => Ok(None),
        found => found,
    }
}

fn reusable(action: Action, step: &StepRecord) -> bool {
    match action {
        Action::Grant if step.external_id.as_deref() == Some(CLOSED) => true,
        Action::Grant => step.state == StepState::Ok && !step.key.starts_with(TAILSCALE_PREFIX),
        Action::Revoke => {
            step.state == StepState::Ok
                || (step.state == StepState::Manual && step.external_id.is_some())
        }
    }
}

fn api_failure(key: &str, context: &str, err: &ApiError) -> StepRecord {
    let detail = if context.is_empty() {
        err.german()
    } else {
        format!("{context}: {}", err.german())
    };
    match err {
        ApiError::Refused(_) => manual(key, &detail),
        _ => failed(key, &detail),
    }
}

fn role_add_failure(key: &str, err: DiscordError) -> StepRecord {
    match err {
        DiscordError::MemberGone => manual(
            key,
            "Rolle nicht vergeben, die Person ist nicht mehr auf dem Server. Wenn sie zurück ist, schreib die Anfrage neu.",
        ),
        DiscordError::Forbidden => failed(key, ROLE_HELP_ADD),
        DiscordError::Refused(code) => manual(
            key,
            &format!("Rolle nicht vergeben, Discord hat das abgelehnt (Fehler {code}). Bitte die eingestellte Dev-Rolle prüfen."),
        ),
        _ => failed(
            key,
            "unklar, ob die Rolle vergeben wurde, Discord hat nicht richtig geantwortet. Bitte erneut versuchen, dann steht es fest.",
        ),
    }
}

fn role_remove_failure(key: &str, err: DiscordError) -> StepRecord {
    match err {
        DiscordError::Forbidden => failed(key, ROLE_HELP_REMOVE),
        DiscordError::Refused(code) => manual(
            key,
            &format!("Rolle nicht entfernt, Discord hat das abgelehnt (Fehler {code}). Bitte von Hand prüfen."),
        ),
        _ => failed(
            key,
            "unklar, ob die Rolle entfernt wurde, Discord hat nicht richtig geantwortet. Bitte erneut versuchen, dann steht es fest.",
        ),
    }
}

fn link_note(prefix: &str, links: &[(&str, &str, &str)]) -> String {
    let keys: Vec<&str> = links.iter().map(|(key, _, _)| *key).collect();
    format!("{prefix}{}", keys.join(","))
}

fn noted_links(step: &StepRecord) -> (bool, Vec<&str>) {
    let note = step.external_id.as_deref().unwrap_or_default();
    if let Some(keys) = note.strip_prefix(LINKS_SENT) {
        return (true, keys.split(',').collect());
    }
    let keys = note
        .strip_prefix(LINKS_UNSENT)
        .map(|keys| keys.split(',').collect())
        .unwrap_or_default();
    (false, keys)
}

fn has_open_links(step: &StepRecord) -> bool {
    !noted_links(step).1.is_empty()
}

fn dm_failure(target: u64, err: DiscordError) -> StepRecord {
    let failed = |reason: &str| {
        failed(
            STEP_DM,
            &format!(
                "DM an <@{target}> ging nicht raus, {reason} Die Links poste ich nicht öffentlich."
            ),
        )
    };
    match err {
        DiscordError::MemberGone => manual(
            STEP_DM,
            &format!("die Links sind nicht angekommen, <@{target}> ist nicht mehr auf dem Server."),
        ),
        DiscordError::Refused(code) => manual(
            STEP_DM,
            &format!("die Links sind nicht angekommen, Discord hat die DM an <@{target}> abgelehnt (Fehler {code})."),
        ),
        DiscordError::DmClosed | DiscordError::Forbidden => {
            failed("die Person muss DMs vom Server erlauben, dann erneut versuchen.")
        }
        DiscordError::DmOptedOut => failed(
            "die Person hat Bot-Nachrichten abbestellt und muss sie erst wieder erlauben, dann erneut versuchen.",
        ),
        DiscordError::Temporary => {
            failed("Discord ist gerade nicht erreichbar, bitte erneut versuchen.")
        }
        DiscordError::Uncertain => manual(
            STEP_DM,
            &format!(
                "die DM-Zustellung an <@{target}> ist unklar; bitte prüf direkt bei der Person, ob die Links ankamen. Die Links poste ich nicht öffentlich."
            ),
        ),
    }
}

fn uncertain_dm_step(target: u64, machines: &[&str], sent_newer_links: bool) -> StepRecord {
    let list = machines.join(", ");
    let detail = if sent_newer_links {
        format!(
            "neue Links wurden per DM geschickt, aber die frühere DM-Zustellung an <@{target}> ({list}) bleibt unklar; bitte prüf direkt bei der Person, ob alle Links ankamen. Die Links poste ich nicht öffentlich."
        )
    } else {
        format!(
            "die DM-Zustellung an <@{target}> ({list}) ist unklar; bitte prüf direkt bei der Person, ob die Links ankamen. Die Links poste ich nicht öffentlich."
        )
    };
    manual(STEP_DM, &detail)
}

fn result_lines(results: &[StepResult]) -> Vec<String> {
    let mut groups: Vec<(StepState, &str, &str, Vec<&str>)> = Vec::new();
    for state in [StepState::Failed, StepState::Manual, StepState::Ok] {
        for result in results.iter().filter(|result| result.record.state == state) {
            let key = result.record.key.as_str();
            let (family, name) = if let Some(repo) = key.strip_prefix(GITHUB_PREFIX) {
                ("GitHub", Some(repo))
            } else if let Some(machine) = key.strip_prefix(TAILSCALE_PREFIX) {
                ("Tailscale", Some(machine))
            } else {
                (result.label.as_str(), None)
            };
            let detail = result.record.detail.as_str();
            match groups
                .iter_mut()
                .find(|group| (group.0, group.1, group.2) == (state, family, detail))
            {
                Some(group) => group.3.extend(name),
                None => groups.push((state, family, detail, name.into_iter().collect())),
            }
        }
    }
    groups
        .into_iter()
        .map(|(state, family, detail, names)| {
            let icon = match state {
                StepState::Ok => "✅",
                StepState::Manual => "⚠️",
                StepState::Failed => "❌",
            };
            let label = if names.is_empty() {
                family.to_owned()
            } else {
                format!("{family} {}", names.join(", "))
            };
            format!("{icon} {label}: {detail}")
        })
        .collect()
}

fn split_messages(lines: &[String]) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for line in lines {
        let chars: Vec<char> = line.chars().collect();
        for piece in chars.chunks(MESSAGE_LIMIT) {
            let piece: String = piece.iter().collect();
            match parts.last_mut() {
                Some(part) if part.chars().count() + piece.chars().count() < MESSAGE_LIMIT => {
                    part.push('\n');
                    part.push_str(&piece);
                }
                _ => parts.push(piece),
            }
        }
    }
    parts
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

fn settled(key: &str, detail: &str) -> StepRecord {
    record(key, StepState::Manual, Some(CLOSED.to_owned()), detail)
}

fn failed(key: &str, detail: &str) -> StepRecord {
    record(key, StepState::Failed, None, detail)
}

pub(super) fn parse_custom_id(custom_id: &str) -> Option<(&str, i64)> {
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
