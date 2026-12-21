use std::collections::HashMap;
use std::sync::Arc;

use dl_discord::{BridgeInteraction, BridgeReply, InteractionHandler};
use serde_json::{json, Map, Value};

use super::config::{valid_github_name, DevAccessConfig};
use super::ports::{
    Action, ApiError, Claim, DevAccessStore, DiscordAccessPort, GithubInvite, GithubPort, Grant,
    IntentExtractor, NewRequest, Request, StepRecord, TailscalePort,
};
use super::text::{login_in_text, mentions_dev, own_text, target_ids};
use super::CUSTOM_ID_PREFIX;

const STEP_ROLE: &str = "discord_role";
const STEP_DM: &str = "dm_links";
const GITHUB_PREFIX: &str = "github:";
const TAILSCALE_PREFIX: &str = "tailscale:";
const EPHEMERAL_FLAG: u64 = 1 << 6;

pub struct DevAccess {
    config: Arc<DevAccessConfig>,
    discord: Arc<dyn DiscordAccessPort>,
    github: Option<Arc<dyn GithubPort>>,
    tailscale: Option<Arc<dyn TailscalePort>>,
    intent: Option<Arc<dyn IntentExtractor>>,
    store: Arc<dyn DevAccessStore>,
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
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            discord,
            github,
            tailscale,
            intent,
            store,
        })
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
        if !mentions_dev(&text) || !self.author_may_act(event.author_id).await {
            return false;
        }
        let Some(extractor) = &self.intent else {
            self.say(event, "Ich kann die Anfrage gerade nicht auswerten, die KI ist nicht erreichbar. Versuch es bitte später noch einmal.").await;
            return true;
        };
        let Some(extracted) = extractor.extract(&text).await else {
            self.say(event, "Ich konnte die Anfrage gerade nicht auswerten. Versuch es bitte gleich noch einmal.").await;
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
                        let current = self
                            .current_login(github.as_ref(), &account)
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

    async fn current_login(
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
        let expires = chrono::Utc::now().timestamp() + self.config.confirm_ttl_secs as i64;
        let body = self.prompt_body(&new, id, expires);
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

    fn effect_lines(&self, action: Action, target: u64, login: Option<&str>) -> Vec<String> {
        let repos = self.config.github.repos.join(", ");
        let machines = self.config.tailscale.machines.join(", ");
        let login = login
            .map(|login| format!("`{login}`"))
            .unwrap_or_else(|| "unbekannt".into());
        match action {
            Action::Grant => vec![
                format!("• Discord-Rolle <@&{}>", self.config.dev_role_id),
                format!(
                    "• GitHub {login}: Schreibzugriff auf {} Repos ({repos})",
                    self.config.github.repos.len()
                ),
                format!("• Tailscale-Freigabe der Server {machines}"),
                format!("• Die Tailscale-Einladungslinks schicke ich <@{target}> per DM"),
            ],
            Action::Revoke => vec![
                format!("• Discord-Rolle <@&{}> entfernen", self.config.dev_role_id),
                format!(
                    "• GitHub {login}: Zugriff und offene Einladungen auf {} Repos entfernen ({repos})",
                    self.config.github.repos.len()
                ),
                format!("• Tailscale-Freigaben und offene Einladungen der Server {machines} entfernen"),
            ],
        }
    }

    fn prompt_body(&self, request: &NewRequest, id: i64, expires: i64) -> Map<String, Value> {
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

    async fn edit_prompt(&self, request: &Request, text: &str, retry: bool) {
        let Some(message_id) = request.prompt_message_id else {
            return;
        };
        let components = if retry {
            Some(buttons(&[("Erneut versuchen", "ok", request.id, 1)]))
        } else {
            Some(json!([]))
        };
        if let Err(err) = self
            .discord
            .edit(
                request.channel_id,
                message_id,
                message_body(text, components),
            )
            .await
        {
            tracing::warn!(%err, request_id = request.id, "dev_access_prompt_edit_failed");
        }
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
        let request = match self.store.claim(id, interaction.user_id).await {
            Ok(Claim::Claimed(request)) => request,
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
        self.edit_prompt(&request, "Dev-Rechte werden bearbeitet …", false)
            .await;
        let results = self.run(&request).await;
        let complete = results.iter().all(|result| result.record.ok);
        if let Err(err) = self.store.finish(request.id, complete).await {
            tracing::warn!(%err, request_id = request.id, "dev_access_finish_failed");
        }
        let summary = self.summary(&request, &results, complete);
        self.edit_prompt(&request, &summary, !complete).await;
        ephemeral(&summary)
    }

    fn summary(&self, request: &Request, results: &[StepResult], complete: bool) -> String {
        let head = match (request.action, complete) {
            (Action::Grant, true) => {
                format!("**Dev-Rechte für <@{}> vergeben.**", request.target_user_id)
            }
            (Action::Revoke, true) => {
                format!("**Dev-Rechte bei <@{}> entzogen.**", request.target_user_id)
            }
            (Action::Grant, false) => format!(
                "**Dev-Rechte für <@{}> nur teilweise vergeben.**",
                request.target_user_id
            ),
            (Action::Revoke, false) => format!(
                "**Dev-Rechte bei <@{}> nur teilweise entzogen.**",
                request.target_user_id
            ),
        };
        let mut lines = vec![head];
        lines.extend(results.iter().map(|result| {
            format!(
                "{} {}: {}",
                if result.record.ok { "✅" } else { "❌" },
                result.label,
                result.record.detail
            )
        }));
        if !complete {
            lines.push(
                "Mit „Erneut versuchen“ wiederhole ich nur die fehlgeschlagenen Schritte.".into(),
            );
        }
        let mut text = lines.join("\n");
        if text.chars().count() > 1900 {
            text = text.chars().take(1890).collect::<String>() + " …";
        }
        text
    }

    async fn run(&self, request: &Request) -> Vec<StepResult> {
        let previous: HashMap<String, StepRecord> = match self.store.steps(request.id).await {
            Ok(steps) => steps
                .into_iter()
                .map(|step| (step.key.clone(), step))
                .collect(),
            Err(err) => {
                tracing::warn!(%err, request_id = request.id, "dev_access_steps_load_failed");
                HashMap::new()
            }
        };
        let grants: HashMap<String, Grant> =
            match self.store.active_grants(request.target_user_id).await {
                Ok(grants) => grants
                    .into_iter()
                    .map(|grant| (grant.resource.clone(), grant))
                    .collect(),
                Err(err) => {
                    tracing::warn!(%err, request_id = request.id, "dev_access_grants_load_failed");
                    return vec![StepResult {
                        record: failed(
                            "all",
                            "Gespeicherte Dev-Rechte nicht lesbar, nichts verändert",
                        ),
                        label: "Datenbank".into(),
                    }];
                }
            };
        let account = Account::of(grants.values());
        let revoke_login = match (request.action, &account, &self.github) {
            (Action::Revoke, Some(account), Some(github)) => {
                self.current_login(github.as_ref(), account).await.map(Some)
            }
            _ => Ok(request.github_login.clone()),
        };
        let mut results = Vec::new();
        let mut tailscale_changed = false;
        for (key, label) in self.step_plan() {
            if key == STEP_DM {
                if request.action != Action::Grant {
                    continue;
                }
                if let Some(step) = previous
                    .get(&key)
                    .filter(|step| step.ok && !tailscale_changed)
                {
                    results.push(StepResult {
                        record: step.clone(),
                        label,
                    });
                    continue;
                }
                let record = self.deliver_links(request, &results).await;
                self.save_step(request.id, &record).await;
                results.push(StepResult { record, label });
                continue;
            }
            if let Some(step) = previous.get(&key).filter(|step| step.ok) {
                results.push(StepResult {
                    record: step.clone(),
                    label,
                });
                continue;
            }
            let record = match request.action {
                Action::Grant => {
                    self.grant_step(request, &key, grants.get(&key), account.as_ref())
                        .await
                }
                Action::Revoke => {
                    self.revoke_step(request, &key, grants.get(&key), &revoke_login)
                        .await
                }
            };
            if key.starts_with(TAILSCALE_PREFIX) {
                tailscale_changed = true;
            }
            self.save_step(request.id, &record).await;
            results.push(StepResult { record, label });
        }
        results
    }

    fn step_plan(&self) -> Vec<(String, String)> {
        let mut plan = vec![(STEP_ROLE.to_owned(), "Discord-Rolle".to_owned())];
        plan.extend(
            self.config
                .github
                .repos
                .iter()
                .map(|repo| (format!("{GITHUB_PREFIX}{repo}"), format!("GitHub {repo}"))),
        );
        plan.extend(self.config.tailscale.machines.iter().map(|machine| {
            (
                format!("{TAILSCALE_PREFIX}{machine}"),
                format!("Tailscale {machine}"),
            )
        }));
        plan.push((STEP_DM.to_owned(), "Einladungslinks per DM".to_owned()));
        plan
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
    ) -> StepRecord {
        if key == STEP_ROLE {
            return match self
                .discord
                .add_role(
                    self.config.guild_id,
                    request.target_user_id,
                    self.config.dev_role_id,
                )
                .await
            {
                Ok(()) => ok(key, None, "Rolle vergeben"),
                Err(err) => failed(key, &format!("Rolle nicht vergeben: {err}")),
            };
        }
        if let Some(repo) = key.strip_prefix(GITHUB_PREFIX) {
            return self.grant_github(request, key, repo, account).await;
        }
        if let Some(machine) = key.strip_prefix(TAILSCALE_PREFIX) {
            return self.grant_tailscale(request, key, machine, grant).await;
        }
        failed(key, "unbekannter Schritt")
    }

    async fn grant_github(
        &self,
        request: &Request,
        key: &str,
        repo: &str,
        account: Option<&Account>,
    ) -> StepRecord {
        let (Some(github), Some(login)) = (&self.github, request.github_login.as_deref()) else {
            return failed(key, "GitHub-Zugang oder GitHub-Name fehlt");
        };
        if account.is_some_and(|account| {
            !request
                .github_user_id
                .is_some_and(|user_id| account.is(user_id, login))
        }) {
            return failed(
                key,
                "anderes GitHub-Konto eingetragen, bitte zuerst die Dev-Rechte entziehen",
            );
        }
        let (external_id, detail) = match github.invite(repo, login).await {
            Ok(GithubInvite::Invited(id)) => (id.to_string(), "Einladung verschickt"),
            Ok(GithubInvite::AlreadyCollaborator) => {
                ("collaborator".to_owned(), "hatte schon Zugriff")
            }
            Err(err) => return failed(key, &err.german()),
        };
        if self
            .remember_grant(request, key, Some(login), &external_id)
            .await
            .is_err()
        {
            return failed(
                key,
                "eingeladen, aber nicht gespeichert, bitte erneut versuchen",
            );
        }
        ok(key, Some(external_id), detail)
    }

    async fn grant_tailscale(
        &self,
        request: &Request,
        key: &str,
        machine: &str,
        grant: Option<&Grant>,
    ) -> StepRecord {
        let Some(tailscale) = &self.tailscale else {
            return failed(key, "Tailscale-Zugang fehlt");
        };
        if let Some(existing) = grant.and_then(|grant| grant.external_id.as_deref()) {
            match tailscale.invite(existing).await {
                Ok(Some(_)) => return ok(key, Some(existing.to_owned()), "Freigabe besteht schon"),
                Ok(None) | Err(ApiError::NotFound) => {}
                Err(err) => return failed(key, &err.german()),
            }
        }
        let device = match tailscale.device_id(machine).await {
            Ok(device) => device,
            Err(err) => return failed(key, &format!("Server nicht gefunden: {}", err.german())),
        };
        match tailscale.create_invite(&device).await {
            Ok(invite) => {
                if self
                    .remember_grant(request, key, None, &invite.id)
                    .await
                    .is_ok()
                {
                    return ok(key, Some(invite.id), "Einladung erstellt");
                }
                match tailscale.delete_invite(&invite.id).await {
                    Ok(()) => failed(key, "Einladung nicht gespeichert und wieder gelöscht"),
                    Err(_) => failed(
                        key,
                        "Einladung nicht gespeichert, bitte in Tailscale löschen",
                    ),
                }
            }
            Err(err) => failed(key, &err.german()),
        }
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
        };
        self.store
            .record_grant(request.target_user_id, request.id, &grant)
            .await
            .inspect_err(|err| {
                tracing::warn!(%err, request_id = request.id, step = key, "dev_access_grant_store_failed");
            })
    }

    async fn deliver_links(&self, request: &Request, results: &[StepResult]) -> StepRecord {
        let Some(tailscale) = &self.tailscale else {
            return failed(STEP_DM, "Tailscale-Zugang fehlt");
        };
        let mut links = Vec::new();
        for result in results {
            let Some(machine) = result.record.key.strip_prefix(TAILSCALE_PREFIX) else {
                continue;
            };
            let Some(invite_id) = result
                .record
                .external_id
                .as_deref()
                .filter(|_| result.record.ok)
            else {
                continue;
            };
            match tailscale.invite(invite_id).await {
                Ok(Some(invite)) if !invite.accepted => {
                    links.push(format!("• {machine}: {}", invite.url))
                }
                Ok(_) => {}
                Err(err) => {
                    return failed(
                        STEP_DM,
                        &format!("Einladung nicht lesbar: {}", err.german()),
                    )
                }
            }
        }
        if links.is_empty() {
            return ok(STEP_DM, None, "keine offenen Einladungen");
        }
        let text = format!(
            "Hey, du hast Dev-Rechte auf dem Deutschen Deadlock Community Server bekommen.\nÖffne diese Links, um die Server in deinem Tailscale freizuschalten. Jeder Link funktioniert nur einmal, teile sie bitte mit niemandem:\n{}",
            links.join("\n")
        );
        match self.discord.send_dm(request.target_user_id, &text).await {
            Ok(()) => ok(STEP_DM, None, "Links per DM geschickt"),
            Err(_) => failed(
                STEP_DM,
                &format!(
                    "DM an <@{}> ging nicht raus. Die Links poste ich nicht öffentlich. Bitte DMs vom Server erlauben lassen und dann erneut versuchen.",
                    request.target_user_id
                ),
            ),
        }
    }

    async fn revoke_step(
        &self,
        request: &Request,
        key: &str,
        grant: Option<&Grant>,
        login: &Result<Option<String>, ApiError>,
    ) -> StepRecord {
        if key == STEP_ROLE {
            return match self
                .discord
                .remove_role(
                    self.config.guild_id,
                    request.target_user_id,
                    self.config.dev_role_id,
                )
                .await
            {
                Ok(()) => ok(key, None, "Rolle entfernt"),
                Err(err) => match self
                    .discord
                    .member_roles(self.config.guild_id, request.target_user_id)
                    .await
                {
                    Ok(None) => ok(key, None, "nicht mehr auf dem Server"),
                    _ => failed(key, &format!("Rolle nicht entfernt: {err}")),
                },
            };
        }
        if let Some(repo) = key.strip_prefix(GITHUB_PREFIX) {
            return self.revoke_github(request, key, repo, login).await;
        }
        if let Some(machine) = key.strip_prefix(TAILSCALE_PREFIX) {
            return self.revoke_tailscale(request, key, machine, grant).await;
        }
        failed(key, "unbekannter Schritt")
    }

    async fn revoke_github(
        &self,
        request: &Request,
        key: &str,
        repo: &str,
        login: &Result<Option<String>, ApiError>,
    ) -> StepRecord {
        let Some(github) = &self.github else {
            return failed(key, "GitHub-Zugang fehlt");
        };
        let login =
            match login {
                Ok(Some(login)) => login.as_str(),
                Ok(None) => return failed(
                    key,
                    "kein GitHub-Name bekannt, bitte die Anfrage mit GitHub-Namen neu schreiben",
                ),
                Err(err) => return failed(key, &err.german()),
            };
        if let Err(err) = github.remove_collaborator(repo, login).await {
            return failed(key, &err.german());
        }
        let pending = match github.pending_invitations(repo, login).await {
            Ok(pending) => pending,
            Err(err) => {
                return failed(
                    key,
                    &format!("offene Einladungen nicht lesbar: {}", err.german()),
                )
            }
        };
        for invitation in &pending {
            if let Err(err) = github.delete_invitation(repo, *invitation).await {
                return failed(
                    key,
                    &format!("Einladung nicht zurückgezogen: {}", err.german()),
                );
            }
        }
        if self.forget_grant(request, key).await.is_err() {
            return failed(
                key,
                "entfernt, aber nicht gespeichert, bitte erneut versuchen",
            );
        }
        ok(key, None, "Zugriff entfernt")
    }

    async fn revoke_tailscale(
        &self,
        request: &Request,
        key: &str,
        machine: &str,
        grant: Option<&Grant>,
    ) -> StepRecord {
        let Some(tailscale) = &self.tailscale else {
            return failed(key, "Tailscale-Zugang fehlt");
        };
        let Some(invite_id) = grant.and_then(|grant| grant.external_id.as_deref()) else {
            return ok(
                key,
                None,
                "keine vom Bot erstellte Freigabe, bitte in Tailscale prüfen",
            );
        };
        match tailscale.delete_invite(invite_id).await {
            Ok(()) | Err(ApiError::NotFound) => {}
            Err(err) => return failed(key, &err.german()),
        }
        let device = match tailscale.device_id(machine).await {
            Ok(device) => device,
            Err(err) => return failed(key, &format!("Server nicht gefunden: {}", err.german())),
        };
        match tailscale.invite_ids(&device).await {
            Ok(ids) if ids.iter().any(|id| id == invite_id) => {
                return failed(key, "Freigabe ist nach dem Löschen noch vorhanden")
            }
            Ok(_) => {}
            Err(err) => return failed(key, &format!("Prüfung fehlgeschlagen: {}", err.german())),
        }
        if self.forget_grant(request, key).await.is_err() {
            return failed(
                key,
                "entfernt, aber nicht gespeichert, bitte erneut versuchen",
            );
        }
        ok(key, Some(invite_id.to_owned()), "Freigabe entfernt")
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

struct Account {
    login: String,
    user_id: Option<u64>,
}

impl Account {
    fn of<'a>(grants: impl IntoIterator<Item = &'a Grant>) -> Option<Self> {
        grants.into_iter().find_map(|grant| {
            grant.github_login.clone().map(|login| Self {
                login,
                user_id: grant.github_user_id,
            })
        })
    }

    fn is(&self, user_id: u64, login: &str) -> bool {
        match self.user_id {
            Some(stored) => stored == user_id,
            None => self.login.eq_ignore_ascii_case(login),
        }
    }
}

fn ok(key: &str, external_id: Option<String>, detail: &str) -> StepRecord {
    StepRecord {
        key: key.to_owned(),
        ok: true,
        external_id,
        detail: detail.to_owned(),
    }
}

fn failed(key: &str, detail: &str) -> StepRecord {
    StepRecord {
        key: key.to_owned(),
        ok: false,
        external_id: None,
        detail: detail.to_owned(),
    }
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
