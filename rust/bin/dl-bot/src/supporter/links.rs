use dl_discord::Scope;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use reqwest::StatusCode;
use serde_json::{json, Value};

use dl_core::runtime_config::supporter_wire::{
    self as wire, CHECKOUT_PATH, DISCORD_ID_FIELD, FUNDING_PATH, PORTAL_PATH, TIER_FIELD, TIP_PATH,
    TWITCH_CONNECT_PATH,
};
use dl_core::runtime_config::SUPPORTER_MAX_TIERS;

use super::{FundingSource, SupporterConfig};
use crate::serversync::support_publish::{
    format_whole_euro, tier_button_id, twitch_channel_list, SupportFunding, SupportPanelOptions,
    SUPPORT_BUTTON_BECOME, SUPPORT_BUTTON_MANAGE, SUPPORT_BUTTON_TIP, SUPPORT_BUTTON_TWITCH,
    SUPPORT_TIER_BUTTON_PREFIX,
};

const ACTION_ROW_MAX_BUTTONS: usize = 5;
const _: () = assert!(SUPPORTER_MAX_TIERS <= ACTION_ROW_MAX_BUTTONS);
const PUBLIC_ORIGIN: &str = "https://deutsche-deadlock-community.de/";
const STRIPE_HOST_SUFFIX: &str = ".stripe.com";
const LINK_URL_MAX_LEN: usize = 512;

#[derive(Clone, Copy)]
struct LinkService {
    name: &'static str,
    missing_token: &'static str,
    accept: fn(&str) -> bool,
}

const STEAM_BOT: LinkService = LinkService {
    name: "Steam Bot",
    missing_token: "interner Token für den Steam Bot fehlt",
    accept: is_stripe_url,
};
const TWITCH_DASHBOARD: LinkService = LinkService {
    name: "Twitch-Dashboard",
    missing_token: "interner Token für das Twitch-Dashboard fehlt",
    accept: is_public_url,
};

pub const REPLY_FAILED: &str =
    "Das hat gerade nicht geklappt. Versuch es bitte in ein paar Minuten noch einmal.";
pub const REPLY_UNAVAILABLE: &str =
    "Das ist gerade noch nicht freigeschaltet. Schau bitte später noch mal vorbei.";
pub const REPLY_BECOME: &str = "Such dir aus, wie viel du im Monat geben möchtest. Danach bekommst du deinen persönlichen Zahlungslink.";
pub const REPLY_TIER: &str = "Hier geht es zur Zahlung. Der Link gehört zu deinem Discord-Account, gib ihn bitte nicht weiter.";
pub const REPLY_TIER_GONE: &str =
    "Diesen Betrag gibt es so nicht mehr. Wähl bitte im Panel neu aus, wie viel du geben möchtest.";
pub const REPLY_ALREADY_SUBSCRIBED: &str =
    "Du hast schon ein laufendes Abo. Ändern oder kündigen kannst du es über das Panel.";
pub const REPLY_FIRST_PAYMENT_OPEN: &str = "Deine erste Zahlung ist noch offen, deshalb kann gerade kein zweites Abo starten. Die offene Rechnung findest du über die Abo-Verwaltung im Panel. Bleibt sie unbezahlt, verfällt der Versuch 23 Stunden nach dem Start und du kannst neu abschließen.";
pub const REPLY_TIP: &str = "Hier wählst du deinen Betrag selbst, den Mindestbetrag zeigt dir die Zahlungsseite. Der Link gehört zu deinem Discord-Account, gib ihn bitte nicht weiter.";
pub const REPLY_MANAGE: &str = "Hier kannst du dein Abo ändern oder kündigen.";
pub const REPLY_NO_SUBSCRIPTION: &str =
    "Zu deinem Discord-Account gibt es gerade kein laufendes Abo.";
const LABEL_TIP: &str = "Betrag wählen";
const LABEL_PAY: &str = "Weiter zur Zahlung";
const LABEL_MANAGE: &str = "Abo öffnen";
const LABEL_TWITCH: &str = "Weiter zu Twitch";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RoleNote {
    grant: bool,
    interval: Duration,
}

impl RoleNote {
    fn append(self, text: &str) -> String {
        if self.grant {
            format!(
                "{text}\n-# Die Rolle kommt nach der Zahlung beim nächsten Abgleich, der {} läuft.",
                cadence(self.interval)
            )
        } else {
            text.to_string()
        }
    }
}

fn cadence(interval: Duration) -> String {
    let seconds = interval.as_secs();
    let (count, one, many) = if seconds % 3600 == 0 {
        (seconds / 3600, "Stunde", "Stunden")
    } else if seconds % 60 == 0 {
        (seconds / 60, "Minute", "Minuten")
    } else {
        (seconds, "Sekunde", "Sekunden")
    };
    if count == 1 {
        format!("jede {one}")
    } else {
        format!("alle {count} {many}")
    }
}

pub fn reply_twitch() -> String {
    format!(
        "Verbinde hier deinen Twitch-Account. Danach prüft der Bot automatisch, ob du bei {} ein Abo hast.\n-# Der Link gilt nur kurz und nur für dich.",
        twitch_channel_list()
    )
}

fn tier_label(eur: u64) -> String {
    format!("{} im Monat", format_whole_euro(eur))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkOutcome {
    Url(String),
    NoSubscription,
    AlreadySubscribed,
    FirstPaymentOpen,
    Unavailable,
    UnknownTier,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    NotConfigured(&'static str),
    Failed(String),
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConfigured(missing) => write!(f, "nicht eingerichtet: {missing}"),
            Self::Failed(error) => f.write_str(error),
        }
    }
}

type LinkResult = Result<LinkOutcome, LinkError>;

#[async_trait::async_trait]
pub trait SupporterLinks: Send + Sync {
    async fn checkout(&self, discord_id: u64, tier: u64) -> LinkResult;
    async fn tip(&self, discord_id: u64) -> LinkResult;
    async fn portal(&self, discord_id: u64) -> LinkResult;
    async fn twitch_connect(&self, discord_id: u64) -> LinkResult;
}

pub struct HttpSupporterLinks {
    http: reqwest::Client,
    steam_base: String,
    steam_token: Option<String>,
    twitch_base: Option<String>,
    twitch_token: Option<String>,
    goal_cents: i64,
    panel: SupportPanelOptions,
}

impl HttpSupporterLinks {
    pub fn new(config: &SupporterConfig) -> Result<Arc<Self>, reqwest::Error> {
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_millis(
                dl_core::runtime_config::HTTP_CONNECT_TIMEOUT_MS,
            ))
            .timeout(config.request_timeout)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let links = Self {
            http,
            steam_base: config.steam_api_base.trim_end_matches('/').to_string(),
            steam_token: config.steam_token.clone(),
            twitch_base: config
                .twitch_api_base
                .as_deref()
                .map(|base| base.trim_end_matches('/').to_string()),
            twitch_token: config.twitch_token.clone(),
            goal_cents: config.goal_cents,
            panel: config.panel_options(),
        };
        links.log_setup();
        Ok(Arc::new(links))
    }

    fn log_setup(&self) {
        tracing::info!(
            steam_base = %self.steam_base,
            twitch_base = ?self.twitch_base,
            legacy_twitch_connect = self.panel.twitch,
            "Server-Unterstützer: Knöpfe eingerichtet"
        );
        if let Some(missing) = FundingSource::missing_config(self) {
            tracing::warn!(
                missing,
                "Server-Unterstützer: Abo, Einmalig und Verwalten antworten „noch nicht freigeschaltet“, der Monatsstand wird nicht abgeglichen"
            );
        }
        if self.twitch_base.is_some() && self.twitch_token.is_none() {
            tracing::warn!(
                missing = TWITCH_DASHBOARD.missing_token,
                "Server-Unterstützer: alter Twitch-Abo-Verknüpfungsdienst nicht eingerichtet; globale Twitch-Verknüpfung bleibt verfügbar"
            );
        }
    }

    async fn post(
        &self,
        base: &str,
        token: &str,
        path: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), LinkError> {
        let response = self
            .http
            .post(format!("{base}{path}"))
            .header(crate::serversync::TOKEN_HEADER, token)
            .json(&body)
            .send()
            .await
            .map_err(|error| LinkError::Failed(format!("{path} nicht erreichbar: {error}")))?;
        read_reply(path, response).await.map_err(LinkError::Failed)
    }

    async fn steam_link(&self, path: &str, body: Value) -> LinkResult {
        let token = required(self.steam_token.as_deref(), STEAM_BOT.missing_token)?;
        let (status, body) = self.post(&self.steam_base, token, path, body).await?;
        link_outcome(STEAM_BOT, path, status, &body)
    }
}

fn required<'a>(value: Option<&'a str>, missing: &'static str) -> Result<&'a str, LinkError> {
    value.ok_or(LinkError::NotConfigured(missing))
}

#[async_trait::async_trait]
impl SupporterLinks for HttpSupporterLinks {
    async fn checkout(&self, discord_id: u64, tier: u64) -> LinkResult {
        self.steam_link(
            CHECKOUT_PATH,
            json!({ DISCORD_ID_FIELD: discord_id, TIER_FIELD: tier }),
        )
        .await
    }

    async fn tip(&self, discord_id: u64) -> LinkResult {
        self.steam_link(TIP_PATH, json!({ DISCORD_ID_FIELD: discord_id }))
            .await
    }

    async fn portal(&self, discord_id: u64) -> LinkResult {
        self.steam_link(PORTAL_PATH, json!({ DISCORD_ID_FIELD: discord_id }))
            .await
    }

    async fn twitch_connect(&self, discord_id: u64) -> LinkResult {
        let Some(base) = self.twitch_base.as_deref() else {
            return Ok(LinkOutcome::Unavailable);
        };
        let token = required(self.twitch_token.as_deref(), TWITCH_DASHBOARD.missing_token)?;
        let (status, body) = self
            .post(
                base,
                token,
                TWITCH_CONNECT_PATH,
                json!({ DISCORD_ID_FIELD: discord_id }),
            )
            .await?;
        link_outcome(TWITCH_DASHBOARD, TWITCH_CONNECT_PATH, status, &body)
    }
}

#[async_trait::async_trait]
impl FundingSource for HttpSupporterLinks {
    async fn funding(&self) -> Result<SupportFunding, String> {
        let token = required(self.steam_token.as_deref(), STEAM_BOT.missing_token)
            .map_err(|error| error.to_string())?;
        let response = self
            .http
            .get(format!("{}{FUNDING_PATH}", self.steam_base))
            .header(crate::serversync::TOKEN_HEADER, token)
            .send()
            .await
            .map_err(|error| format!("{FUNDING_PATH} nicht erreichbar: {error}"))?;
        let (status, body) = read_reply(FUNDING_PATH, response).await?;
        if !status.is_success() {
            let code = error_code(&body);
            if token_rejected(status, code) {
                return Err(format!(
                    "{FUNDING_PATH} nimmt den internen Token nicht an: {status} {code}"
                ));
            }
            return Err(format!("{FUNDING_PATH} antwortet {status} {code}"));
        }
        parse_funding(&body, self.goal_cents)
    }

    fn missing_config(&self) -> Option<&'static str> {
        self.steam_token
            .is_none()
            .then_some(STEAM_BOT.missing_token)
    }

    fn goal_cents(&self) -> i64 {
        self.goal_cents
    }

    fn panel_options(&self) -> SupportPanelOptions {
        self.panel.clone()
    }
}

fn parse_funding(body: &Value, goal_cents: i64) -> Result<SupportFunding, String> {
    let raised_cents = body
        .get(wire::FUNDING_CENTS_FIELD)
        .and_then(Value::as_i64)
        .filter(|cents| *cents >= 0)
        .ok_or_else(|| format!("{FUNDING_PATH} ohne {}", wire::FUNDING_CENTS_FIELD))?;
    Ok(SupportFunding {
        raised_cents,
        goal_cents,
    })
}

async fn read_reply(
    path: &str,
    response: reqwest::Response,
) -> Result<(StatusCode, Value), String> {
    let status = response.status();
    match response.json::<Value>().await {
        Ok(body) => Ok((status, body)),
        Err(error) if status.is_success() => Err(format!(
            "{path} antwortet {status} mit unlesbarem Inhalt: {error}"
        )),
        Err(_) => Ok((status, Value::Null)),
    }
}

fn error_code(body: &Value) -> &str {
    body.get(wire::ERROR_FIELD)
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn held_outcome(body: &Value) -> LinkOutcome {
    match body.get(wire::STATUS_FIELD).and_then(Value::as_str) {
        Some(wire::STATUS_INCOMPLETE) => LinkOutcome::FirstPaymentOpen,
        _ => LinkOutcome::AlreadySubscribed,
    }
}

fn link_outcome(service: LinkService, path: &str, status: StatusCode, body: &Value) -> LinkResult {
    let code = error_code(body);
    match (status, code) {
        (StatusCode::NOT_FOUND, wire::NO_SUBSCRIPTION) => return Ok(LinkOutcome::NoSubscription),
        (StatusCode::CONFLICT, wire::ALREADY_SUBSCRIBED) => return Ok(held_outcome(body)),
        (StatusCode::BAD_REQUEST, wire::UNKNOWN_TIER) => {
            let service = service.name;
            tracing::error!(
                path,
                service,
                "Unterstützer-Stufe fehlt im {service}: supporter_tiers_eur und die Stripe-Preise passen nicht zusammen"
            );
            return Ok(LinkOutcome::UnknownTier);
        }
        (
            StatusCode::SERVICE_UNAVAILABLE,
            wire::SUPPORTER_NOT_CONFIGURED | wire::TIP_NOT_CONFIGURED | wire::PRICES_UNVERIFIED,
        ) => {
            let service = service.name;
            tracing::warn!(
                path,
                service,
                code,
                "Unterstützer-Link: {service} meldet nicht eingerichtet"
            );
            return Ok(LinkOutcome::Unavailable);
        }
        _ => log_token_rejection(path, status, code),
    }
    if !status.is_success() {
        return Err(LinkError::Failed(format!(
            "{path} antwortet {status} {code}"
        )));
    }
    body.get(wire::URL_FIELD)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| (service.accept)(url))
        .map(|url| LinkOutcome::Url(url.to_string()))
        .ok_or_else(|| LinkError::Failed(format!("{path} liefert keinen gültigen Link")))
}

fn token_rejected(status: StatusCode, code: &str) -> bool {
    status == StatusCode::UNAUTHORIZED
        || (status == StatusCode::SERVICE_UNAVAILABLE && code == wire::AUTH_NOT_CONFIGURED)
}

fn log_token_rejection(path: &str, status: StatusCode, code: &str) {
    if token_rejected(status, code) {
        tracing::error!(
            path,
            %status,
            code,
            "Server-Unterstützer: interner Token wird nicht angenommen"
        );
    }
}

fn url_host(url: &str) -> Option<&str> {
    if url
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\\')
        || url.chars().count() > LINK_URL_MAX_LEN
    {
        return None;
    }
    let rest = url.strip_prefix("https://")?;
    let host = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    (!host.contains('@') && !host.contains(':')).then_some(host)
}

fn is_stripe_url(url: &str) -> bool {
    url_host(url)
        .and_then(|host| host.strip_suffix(STRIPE_HOST_SUFFIX))
        .is_some_and(|label| !label.is_empty() && !label.ends_with('.'))
}

fn is_public_url(url: &str) -> bool {
    url_host(url).is_some() && url.starts_with(PUBLIC_ORIGIN)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SupportButton {
    Become,
    Tier,
    Tip,
    Manage,
    Twitch,
}

impl SupportButton {
    fn name(self) -> &'static str {
        match self {
            Self::Become => "become",
            Self::Tier => "checkout",
            Self::Tip => "tip",
            Self::Manage => "portal",
            Self::Twitch => "twitch",
        }
    }
}

struct SupportButtonHandler {
    links: Arc<dyn SupporterLinks>,
    button: SupportButton,
    tiers_eur: Arc<[u64]>,
    role_note: RoleNote,
}

#[async_trait::async_trait]
impl dl_discord::InteractionHandler for SupportButtonHandler {
    async fn handle(&self, interaction: dl_discord::BridgeInteraction) -> dl_discord::BridgeReply {
        let user_id = interaction.user_id;
        let result = match self.button {
            SupportButton::Become => Ok(tier_picker(&self.tiers_eur)),
            SupportButton::Tier => {
                tier_reply(
                    self.links.as_ref(),
                    user_id,
                    &interaction.custom_id,
                    &self.tiers_eur,
                    self.role_note,
                )
                .await
            }
            SupportButton::Tip => single_reply(
                self.links.tip(user_id).await,
                &self.role_note.append(REPLY_TIP),
                LABEL_TIP,
            ),
            SupportButton::Manage => {
                single_reply(self.links.portal(user_id).await, REPLY_MANAGE, LABEL_MANAGE)
            }
            SupportButton::Twitch => single_reply(
                self.links.twitch_connect(user_id).await,
                &reply_twitch(),
                LABEL_TWITCH,
            ),
        };
        match result {
            Ok(reply) => {
                tracing::info!(
                    user_id,
                    button = self.button.name(),
                    "Unterstützer-Knopf beantwortet"
                );
                reply
            }
            Err(LinkError::NotConfigured(missing)) => {
                tracing::warn!(
                    user_id,
                    button = self.button.name(),
                    missing,
                    "Unterstützer-Knopf: nicht eingerichtet"
                );
                dl_discord::BridgeReply::ephemeral_text(REPLY_UNAVAILABLE)
            }
            Err(LinkError::Failed(error)) => {
                tracing::warn!(user_id, button = self.button.name(), %error, "Unterstützer-Knopf: Link nicht erzeugt");
                dl_discord::BridgeReply::ephemeral_text(REPLY_FAILED)
            }
        }
    }
}

fn tier_picker(tiers_eur: &[u64]) -> dl_discord::BridgeReply {
    let buttons = tiers_eur
        .iter()
        .map(|eur| {
            json!({
                "type": 2,
                "style": 1,
                "label": tier_label(*eur),
                "custom_id": tier_button_id(*eur),
            })
        })
        .collect();
    button_reply(REPLY_BECOME, buttons)
}

fn tier_from_custom_id(custom_id: &str, tiers_eur: &[u64]) -> Option<u64> {
    tiers_eur
        .iter()
        .copied()
        .find(|eur| tier_button_id(*eur) == custom_id)
}

async fn tier_reply(
    links: &dyn SupporterLinks,
    user_id: u64,
    custom_id: &str,
    tiers_eur: &[u64],
    role_note: RoleNote,
) -> Result<dl_discord::BridgeReply, LinkError> {
    let Some(eur) = tier_from_custom_id(custom_id, tiers_eur) else {
        tracing::warn!(
            user_id,
            custom_id,
            "Unterstützer-Stufe nicht mehr angeboten, alter Knopf"
        );
        return Ok(dl_discord::BridgeReply::ephemeral_text(REPLY_TIER_GONE));
    };
    let label = format!("{LABEL_PAY} ({})", tier_label(eur));
    single_reply(
        links.checkout(user_id, eur).await,
        &role_note.append(REPLY_TIER),
        &label,
    )
}

fn single_reply(
    outcome: LinkResult,
    text: &str,
    label: &str,
) -> Result<dl_discord::BridgeReply, LinkError> {
    let reply = match outcome? {
        LinkOutcome::Url(url) => return Ok(button_reply(text, vec![link_button(label, &url)])),
        LinkOutcome::NoSubscription => REPLY_NO_SUBSCRIPTION,
        LinkOutcome::AlreadySubscribed => REPLY_ALREADY_SUBSCRIBED,
        LinkOutcome::FirstPaymentOpen => REPLY_FIRST_PAYMENT_OPEN,
        LinkOutcome::Unavailable | LinkOutcome::UnknownTier => REPLY_UNAVAILABLE,
    };
    Ok(dl_discord::BridgeReply::ephemeral_text(reply))
}

fn link_button(label: &str, url: &str) -> Value {
    json!({ "type": 2, "style": 5, "label": label, "url": url })
}

fn button_reply(text: &str, buttons: Vec<Value>) -> dl_discord::BridgeReply {
    dl_discord::BridgeReply {
        content: Some(text.to_string()),
        components: Some(json!([{ "type": 1, "components": buttons }])),
        ephemeral: true,
        allowed_mentions: Some(json!({ "parse": [] })),
        ..dl_discord::BridgeReply::default()
    }
}

pub fn register(
    router: &mut dl_discord::InteractionRouter,
    links: Arc<dyn SupporterLinks>,
    config: &SupporterConfig,
) {
    let tiers_eur: Arc<[u64]> = Arc::from(config.tiers_eur.as_slice());
    let role_note = RoleNote {
        grant: config.role_grant_apply,
        interval: config.interval,
    };
    let handler = |button| {
        Arc::new(SupportButtonHandler {
            links: links.clone(),
            button,
            tiers_eur: tiers_eur.clone(),
            role_note,
        })
    };
    for (custom_id, button) in [
        (SUPPORT_BUTTON_BECOME, SupportButton::Become),
        (SUPPORT_BUTTON_TIP, SupportButton::Tip),
        (SUPPORT_BUTTON_MANAGE, SupportButton::Manage),
        (SUPPORT_BUTTON_TWITCH, SupportButton::Twitch),
    ] {
        router.on_custom_id(custom_id, Scope::HomeOnly, handler(button));
    }
    router.on_prefix(
        SUPPORT_TIER_BUTTON_PREFIX,
        Scope::HomeOnly,
        handler(SupportButton::Tier),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Fixed {
        checkout: fn(u64) -> LinkResult,
        tip: LinkResult,
        portal: LinkResult,
        twitch: LinkResult,
        calls: Mutex<Vec<(&'static str, u64)>>,
    }

    fn fixed(checkout: fn(u64) -> LinkResult, other: LinkResult) -> Fixed {
        Fixed {
            checkout,
            tip: other.clone(),
            portal: other.clone(),
            twitch: other,
            calls: Mutex::default(),
        }
    }

    impl Fixed {
        fn record(&self, method: &'static str, discord_id: u64) {
            self.calls.lock().expect("calls").push((method, discord_id));
        }

        fn calls(&self) -> Vec<(&'static str, u64)> {
            self.calls.lock().expect("calls").clone()
        }

        fn count(&self, method: &str) -> usize {
            self.calls()
                .iter()
                .filter(|(called, _)| *called == method)
                .count()
        }
    }

    #[async_trait::async_trait]
    impl SupporterLinks for Fixed {
        async fn checkout(&self, discord_id: u64, tier: u64) -> LinkResult {
            self.record("checkout", discord_id);
            (self.checkout)(tier)
        }
        async fn tip(&self, discord_id: u64) -> LinkResult {
            self.record("tip", discord_id);
            self.tip.clone()
        }
        async fn portal(&self, discord_id: u64) -> LinkResult {
            self.record("portal", discord_id);
            self.portal.clone()
        }
        async fn twitch_connect(&self, discord_id: u64) -> LinkResult {
            self.record("twitch_connect", discord_id);
            self.twitch.clone()
        }
    }

    const TIERS: [u64; 5] = [5, 10, 20, 50, 1000];
    const TEST_INTERVAL: Duration = Duration::from_secs(600);
    const _: () = assert!(
        TEST_INTERVAL.as_secs() != dl_core::runtime_config::SUPPORTER_DEFAULT_SYNC_INTERVAL_SECONDS
    );
    const CLICKER: u64 = 4_242;

    fn failure() -> LinkError {
        LinkError::Failed("down".to_string())
    }

    fn stripe(tier: u64) -> LinkResult {
        Ok(LinkOutcome::Url(format!(
            "https://checkout.stripe.com/{tier}"
        )))
    }

    fn url(value: &str) -> LinkResult {
        Ok(LinkOutcome::Url(value.to_string()))
    }

    async fn click(links: Arc<dyn SupporterLinks>, custom_id: &str) -> dl_discord::BridgeReply {
        click_with_grant(links, custom_id, true).await
    }

    async fn click_with_grant(
        links: Arc<dyn SupporterLinks>,
        custom_id: &str,
        role_grant: bool,
    ) -> dl_discord::BridgeReply {
        let config = config_from(
            dl_core::runtime_config::CommunityOptions {
                supporter_tiers_eur: Some(TIERS.to_vec()),
                supporter_role_grant_apply: Some(role_grant),
                supporter_sync_interval_seconds: Some(TEST_INTERVAL.as_secs()),
                ..Default::default()
            },
            |_| None,
        );
        let mut router = dl_discord::InteractionRouter::new();
        register(&mut router, links, &config);
        router
            .resolve_component(custom_id)
            .expect("Knopf registriert")
            .handle(dl_discord::BridgeInteraction {
                user_id: CLICKER,
                custom_id: custom_id.to_string(),
                ..dl_discord::BridgeInteraction::default()
            })
            .await
    }

    fn reply_buttons(reply: &dl_discord::BridgeReply) -> Vec<Value> {
        reply
            .components
            .as_ref()
            .and_then(|rows| rows[0]["components"].as_array().cloned())
            .unwrap_or_default()
    }

    fn reply_urls(reply: &dl_discord::BridgeReply) -> Vec<String> {
        reply_buttons(reply)
            .iter()
            .filter_map(|button| button["url"].as_str().map(str::to_string))
            .collect()
    }

    fn reply_labels(reply: &dl_discord::BridgeReply) -> Vec<String> {
        reply_buttons(reply)
            .iter()
            .filter_map(|button| button["label"].as_str().map(str::to_string))
            .collect()
    }

    #[tokio::test]
    async fn supporter_werden_zeigt_alle_stufen_ohne_checkout() {
        let links = Arc::new(fixed(stripe, Err(failure())));
        let reply = click(links.clone(), SUPPORT_BUTTON_BECOME).await;
        assert!(reply.ephemeral);
        assert_eq!(reply.content.as_deref(), Some(REPLY_BECOME));
        let ids: Vec<String> = reply_buttons(&reply)
            .iter()
            .filter_map(|button| button["custom_id"].as_str().map(str::to_string))
            .collect();
        assert_eq!(
            ids,
            vec![
                "support:tier:5",
                "support:tier:10",
                "support:tier:20",
                "support:tier:50",
                "support:tier:1000"
            ]
        );
        assert_eq!(reply_labels(&reply)[4], "1.000 € im Monat");
        assert!(links.calls().is_empty());
    }

    #[tokio::test]
    async fn jeder_knopf_ruft_genau_seinen_dienst_fuer_den_klickenden() {
        let links = Arc::new(Fixed {
            checkout: stripe,
            tip: url("https://checkout.stripe.com/tip"),
            portal: url("https://billing.stripe.com/portal"),
            twitch: url("https://deutsche-deadlock-community.de/twitch/connect"),
            calls: Mutex::default(),
        });
        let note = RoleNote {
            grant: true,
            interval: TEST_INTERVAL,
        };
        for (custom_id, method, text, label, link) in [
            (
                SUPPORT_BUTTON_TIP,
                "tip",
                note.append(REPLY_TIP),
                LABEL_TIP.to_string(),
                "https://checkout.stripe.com/tip",
            ),
            (
                SUPPORT_BUTTON_MANAGE,
                "portal",
                REPLY_MANAGE.to_string(),
                LABEL_MANAGE.to_string(),
                "https://billing.stripe.com/portal",
            ),
            (
                SUPPORT_BUTTON_TWITCH,
                "twitch_connect",
                reply_twitch(),
                LABEL_TWITCH.to_string(),
                "https://deutsche-deadlock-community.de/twitch/connect",
            ),
            (
                "support:tier:20",
                "checkout",
                note.append(REPLY_TIER),
                format!("{LABEL_PAY} (20 € im Monat)"),
                "https://checkout.stripe.com/20",
            ),
        ] {
            let before = links.calls().len();
            let reply = click(links.clone(), custom_id).await;
            assert_eq!(reply.content.as_deref(), Some(text.as_str()), "{custom_id}");
            assert_eq!(reply_labels(&reply), vec![label], "{custom_id}");
            assert_eq!(reply_urls(&reply), vec![link.to_string()], "{custom_id}");
            assert_eq!(links.calls()[before..], [(method, CLICKER)], "{custom_id}");
        }
    }

    #[tokio::test]
    async fn stufenklick_holt_genau_einen_link() {
        let links = Arc::new(fixed(stripe, Err(failure())));
        let reply = click(links.clone(), "support:tier:50").await;
        assert_eq!(
            reply.content.as_deref(),
            Some(
                "Hier geht es zur Zahlung. Der Link gehört zu deinem Discord-Account, gib ihn bitte nicht weiter.\n-# Die Rolle kommt nach der Zahlung beim nächsten Abgleich, der alle 10 Minuten läuft."
            )
        );
        let manual = click_with_grant(links.clone(), "support:tier:50", false).await;
        assert_eq!(manual.content.as_deref(), Some(REPLY_TIER));
        assert!(!REPLY_TIER.contains("Rolle"));
        assert_eq!(
            reply_urls(&reply),
            vec!["https://checkout.stripe.com/50".to_string()]
        );
        assert_eq!(links.count("checkout"), 2);
        for stale in [
            "support:tier:3",
            "support:tier:",
            "support:tier:x",
            "support:tier:-5",
            "support:tier:+50",
            "support:tier:050",
            "support:tier:50 ",
        ] {
            let gone = click(links.clone(), stale).await;
            assert_eq!(gone.content.as_deref(), Some(REPLY_TIER_GONE), "{stale}");
        }
        assert_eq!(links.count("checkout"), 2);
    }

    #[tokio::test]
    async fn stufenklick_beantwortet_jede_antwort_des_steam_bots() {
        type Checkout = fn(u64) -> LinkResult;
        fn answer(status: StatusCode, body: Value) -> LinkResult {
            link_outcome(STEAM_BOT, CHECKOUT_PATH, status, &body)
        }
        let cases: [(Checkout, &str); 10] = [
            (
                |_| answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "x" })),
                REPLY_FAILED,
            ),
            (
                |_| answer(StatusCode::UNAUTHORIZED, json!({ "error": "unauthorized" })),
                REPLY_FAILED,
            ),
            (
                |_| {
                    answer(
                        StatusCode::CONFLICT,
                        json!({ "error": "already_subscribed" }),
                    )
                },
                REPLY_ALREADY_SUBSCRIBED,
            ),
            (
                |_| {
                    answer(
                        StatusCode::CONFLICT,
                        json!({ "error": "already_subscribed", "status": "incomplete" }),
                    )
                },
                REPLY_FIRST_PAYMENT_OPEN,
            ),
            (
                |_| answer(StatusCode::BAD_REQUEST, json!({ "error": "unknown_tier" })),
                REPLY_UNAVAILABLE,
            ),
            (
                |_| {
                    answer(
                        StatusCode::SERVICE_UNAVAILABLE,
                        json!({ "error": "prices_unverified" }),
                    )
                },
                REPLY_UNAVAILABLE,
            ),
            (
                |_| answer(StatusCode::NOT_FOUND, json!({ "error": "no_subscription" })),
                REPLY_NO_SUBSCRIPTION,
            ),
            (
                |_| answer(StatusCode::OK, json!({ "url": "https://evil.example/c" })),
                REPLY_FAILED,
            ),
            (
                |_| Err(LinkError::NotConfigured(STEAM_BOT.missing_token)),
                REPLY_UNAVAILABLE,
            ),
            (|_| Err(LinkError::Failed("down".to_string())), REPLY_FAILED),
        ];
        for (index, (checkout, expected)) in cases.into_iter().enumerate() {
            let links = Arc::new(fixed(checkout, Err(failure())));
            let reply = click(links.clone(), "support:tier:10").await;
            assert_eq!(reply.content.as_deref(), Some(expected), "{index}");
            assert!(reply.ephemeral);
            assert!(reply_buttons(&reply).is_empty(), "{index}");
            assert_eq!(links.calls(), vec![("checkout", CLICKER)], "{index}");
        }
    }

    #[tokio::test]
    async fn kein_abo_und_twitch_werden_freundlich_beantwortet() {
        let none = click(
            Arc::new(fixed(stripe, Ok(LinkOutcome::NoSubscription))),
            SUPPORT_BUTTON_MANAGE,
        )
        .await;
        assert_eq!(none.content.as_deref(), Some(REPLY_NO_SUBSCRIPTION));
        let twitch = click(
            Arc::new(fixed(
                stripe,
                url("https://deutsche-deadlock-community.de/twitch/x"),
            )),
            SUPPORT_BUTTON_TWITCH,
        )
        .await;
        assert_eq!(
            reply_urls(&twitch),
            vec!["https://deutsche-deadlock-community.de/twitch/x".to_string()]
        );
    }

    type Seen = Arc<Mutex<Vec<(&'static str, String, String, Option<String>, Value)>>>;

    async fn recording_service(
        service: &'static str,
        expected_token: &'static str,
        seen: Seen,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let app = axum::Router::new().fallback(
            move |method: axum::http::Method,
                  uri: axum::http::Uri,
                  headers: axum::http::HeaderMap,
                  body: axum::body::Bytes| {
                let seen = seen.clone();
                async move {
                    let path = uri.path().to_string();
                    let token = headers
                        .get(crate::serversync::TOKEN_HEADER)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_string);
                    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    let accepted = token.as_deref() == Some(expected_token);
                    seen.lock().expect("seen").extend([(
                        service,
                        method.to_string(),
                        path.clone(),
                        token,
                        body,
                    )]);
                    if !accepted {
                        return (
                            axum::http::StatusCode::UNAUTHORIZED,
                            axum::Json(json!({ wire::ERROR_FIELD: "unauthorized" })),
                        );
                    }
                    let url = match path.as_str() {
                        FUNDING_PATH => {
                            return (
                                axum::http::StatusCode::OK,
                                axum::Json(json!({ wire::FUNDING_CENTS_FIELD: 1234 })),
                            )
                        }
                        CHECKOUT_PATH => "https://checkout.stripe.com/c/pay/abo",
                        TIP_PATH => "https://checkout.stripe.com/c/pay/tip",
                        PORTAL_PATH => "https://billing.stripe.com/p/session/portal",
                        TWITCH_CONNECT_PATH => "https://deutsche-deadlock-community.de/twitch/abo",
                        _ => return (axum::http::StatusCode::NOT_FOUND, axum::Json(json!({}))),
                    };
                    (
                        axum::http::StatusCode::OK,
                        axum::Json(json!({ wire::URL_FIELD: url })),
                    )
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });
        (base, server)
    }

    const STEAM_TEST_TOKEN: &str = "steam-test-token";
    const TWITCH_TEST_TOKEN: &str = "twitch-test-token";
    const TEST_GOAL_CENTS: i64 = 31_400;
    const _: () =
        assert!(TEST_GOAL_CENTS != dl_core::runtime_config::SUPPORTER_DEFAULT_FUNDING_GOAL_CENTS);

    fn links_for(
        steam: &str,
        twitch: &str,
        steam_token: &str,
        twitch_token: &str,
    ) -> Arc<HttpSupporterLinks> {
        let community = dl_core::runtime_config::CommunityOptions {
            supporter_twitch_api_base: Some(twitch.to_string()),
            ..Default::default()
        };
        let mut config = SupporterConfig::new(&community, steam, |_| None);
        config.steam_token = Some(steam_token.to_string());
        config.twitch_token = Some(twitch_token.to_string());
        config.goal_cents = TEST_GOAL_CENTS;
        test_links(&config)
    }

    #[tokio::test]
    async fn jede_methode_ruft_ihren_dienst_und_pfad_mit_token_und_feldern_auf() {
        let seen: Seen = Arc::default();
        let (steam, steam_server) =
            recording_service(STEAM_BOT.name, STEAM_TEST_TOKEN, seen.clone()).await;
        let (twitch, twitch_server) =
            recording_service(TWITCH_DASHBOARD.name, TWITCH_TEST_TOKEN, seen.clone()).await;
        let links = links_for(&steam, &twitch, STEAM_TEST_TOKEN, TWITCH_TEST_TOKEN);
        let url = |text: &str| Ok(LinkOutcome::Url(text.to_string()));
        assert_eq!(
            links.checkout(CLICKER, 20).await,
            url("https://checkout.stripe.com/c/pay/abo")
        );
        assert_eq!(
            links.tip(CLICKER).await,
            url("https://checkout.stripe.com/c/pay/tip")
        );
        assert_eq!(
            links.portal(CLICKER).await,
            url("https://billing.stripe.com/p/session/portal")
        );
        assert_eq!(
            links.twitch_connect(CLICKER).await,
            url("https://deutsche-deadlock-community.de/twitch/abo")
        );
        let funding = links.funding().await.expect("funding");
        assert_eq!(
            (funding.raised_cents, funding.goal_cents),
            (1234, TEST_GOAL_CENTS)
        );
        let call = |service, method: &str, path: &str, body: Value| {
            let token = if service == STEAM_BOT.name {
                STEAM_TEST_TOKEN
            } else {
                TWITCH_TEST_TOKEN
            };
            (
                service,
                method.to_string(),
                path.to_string(),
                Some(token.to_string()),
                body,
            )
        };
        assert_eq!(
            seen.lock().expect("seen").clone(),
            vec![
                call(
                    STEAM_BOT.name,
                    "POST",
                    CHECKOUT_PATH,
                    json!({ "discord_id": CLICKER, "tier": 20 })
                ),
                call(
                    STEAM_BOT.name,
                    "POST",
                    TIP_PATH,
                    json!({ "discord_id": CLICKER })
                ),
                call(
                    STEAM_BOT.name,
                    "POST",
                    PORTAL_PATH,
                    json!({ "discord_id": CLICKER })
                ),
                call(
                    TWITCH_DASHBOARD.name,
                    "POST",
                    TWITCH_CONNECT_PATH,
                    json!({ "discord_id": CLICKER })
                ),
                call(STEAM_BOT.name, "GET", FUNDING_PATH, Value::Null),
            ]
        );

        let rejected = links_for(&steam, &twitch, "falscher-token", TWITCH_TEST_TOKEN);
        let funding = rejected.funding().await;
        assert!(
            funding
                .as_ref()
                .is_err_and(|error| error.contains("nimmt den internen Token nicht an")),
            "{:?}",
            funding.err()
        );
        steam_server.abort();
        twitch_server.abort();
    }

    fn config_from(
        community: dl_core::runtime_config::CommunityOptions,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> SupporterConfig {
        SupporterConfig::new(&community, "http://127.0.0.1:8783", lookup)
    }

    fn test_links(config: &SupporterConfig) -> Arc<HttpSupporterLinks> {
        HttpSupporterLinks::new(config).expect("Testclient")
    }

    #[tokio::test]
    async fn fehlende_einrichtung_bleibt_ohne_anfrage_und_ohne_falschen_host() {
        let config = config_from(Default::default(), |_| None);
        assert_eq!(config.steam_token, None);
        assert_eq!(config.twitch_api_base, None);
        assert!(!config.panel_options().twitch);
        let links = test_links(&config);
        for outcome in [
            links.checkout(42, 5).await,
            links.tip(42).await,
            links.portal(42).await,
        ] {
            assert_eq!(
                outcome,
                Err(LinkError::NotConfigured(STEAM_BOT.missing_token))
            );
        }
        assert_eq!(links.missing_config(), Some(STEAM_BOT.missing_token));
        assert!(links
            .funding()
            .await
            .is_err_and(|error| error.contains(STEAM_BOT.missing_token)));
        assert_eq!(links.twitch_connect(42).await, Ok(LinkOutcome::Unavailable));
        for custom_id in [
            "support:tier:5",
            SUPPORT_BUTTON_TIP,
            SUPPORT_BUTTON_MANAGE,
            SUPPORT_BUTTON_TWITCH,
        ] {
            let reply = click(test_links(&config), custom_id).await;
            assert_eq!(
                reply.content.as_deref(),
                Some(REPLY_UNAVAILABLE),
                "{custom_id}"
            );
            assert!(reply.ephemeral);
        }
    }

    #[test]
    fn panelwerte_kommen_aus_der_konfiguration() {
        let defaults = config_from(Default::default(), |_| None);
        assert_eq!(
            defaults.goal_cents,
            dl_core::runtime_config::SUPPORTER_DEFAULT_FUNDING_GOAL_CENTS
        );
        assert_eq!(
            defaults.tiers_eur,
            dl_core::runtime_config::SUPPORTER_DEFAULT_TIERS_EUR
        );
        assert!(!defaults.panel_options().role_grant);
        let set = config_from(
            dl_core::runtime_config::CommunityOptions {
                supporter_funding_goal_cents: Some(30_000),
                supporter_tiers_eur: Some(vec![5, 15]),
                supporter_twitch_api_base: Some("http://127.0.0.1:8769".to_string()),
                supporter_role_grant_apply: Some(true),
                ..Default::default()
            },
            |key| {
                (key == dl_core::runtime_config::TWITCH_TOKEN_NAME).then(|| "internal".to_string())
            },
        );
        assert_eq!(
            set.panel_options(),
            SupportPanelOptions {
                tiers_eur: vec![5, 15],
                twitch: true,
                role_grant: true,
            }
        );
        assert_eq!(set.goal_cents, 30_000);
        assert_eq!(set.steam_api_base, "http://127.0.0.1:8783");
        let base_without_token = config_from(
            dl_core::runtime_config::CommunityOptions {
                supporter_twitch_api_base: Some("http://127.0.0.1:8769".to_string()),
                ..Default::default()
            },
            |_| None,
        );
        assert!(!base_without_token.panel_options().twitch);
        let token_without_base = config_from(Default::default(), |key| {
            (key == dl_core::runtime_config::TWITCH_TOKEN_NAME).then(|| "internal".to_string())
        });
        assert!(!token_without_base.panel_options().twitch);
        assert_eq!(
            defaults.request_timeout,
            Duration::from_millis(dl_core::runtime_config::SUPPORTER_DEFAULT_REQUEST_TIMEOUT_MS)
        );
        let slow = config_from(
            dl_core::runtime_config::CommunityOptions {
                supporter_request_timeout_ms: Some(30_000),
                ..Default::default()
            },
            |_| None,
        );
        assert_eq!(slow.request_timeout, Duration::from_secs(30));
    }

    #[test]
    fn tokens_kommen_aus_genau_einer_quelle() {
        let config = config_from(Default::default(), |key| {
            (key == wire::SUPPORTER_TOKEN_NAMES[1]).then(|| "broker-wert-7d1".to_string())
        });
        assert_eq!(config.twitch_token, None);
        assert_eq!(config.steam_token.as_deref(), Some("broker-wert-7d1"));
        let config = config_from(Default::default(), |key| match key {
            key if key == wire::SUPPORTER_TOKEN_NAMES[1] => Some("broker".to_string()),
            key if key == dl_core::runtime_config::TWITCH_TOKEN_NAME => {
                Some(" twitch-wert-4c9 ".to_string())
            }
            _ => None,
        });
        assert_eq!(config.twitch_token.as_deref(), Some("twitch-wert-4c9"));
        assert_eq!(config.steam_token.as_deref(), Some("twitch-wert-4c9"));
        let blank = config_from(Default::default(), |key| match key {
            key if key == wire::SUPPORTER_TOKEN_NAMES[1] => Some("broker".to_string()),
            key if key == dl_core::runtime_config::TWITCH_TOKEN_NAME => Some("   ".to_string()),
            _ => None,
        });
        assert_eq!(blank.twitch_token, None);
        assert_eq!(blank.steam_token.as_deref(), Some("broker"));
    }

    #[test]
    fn antworttexte_nennen_werte_aus_dem_code_und_keine_panel_knoepfe() {
        assert!(!REPLY_TIP.chars().any(|ch| ch.is_ascii_digit()));
        let channels = twitch_channel_list();
        assert!(reply_twitch().contains(&format!("bei {channels} ein Abo")));
        for (interval, expected) in [
            (60, "jede Minute"),
            (300, "alle 5 Minuten"),
            (3600, "jede Stunde"),
            (7200, "alle 2 Stunden"),
            (90, "alle 90 Sekunden"),
        ] {
            assert_eq!(cadence(Duration::from_secs(interval)), expected);
        }
        let range = dl_core::runtime_config::SUPPORTER_SYNC_INTERVAL_SECONDS_RANGE;
        for configured in [*range.start(), TEST_INTERVAL.as_secs(), *range.end()] {
            let community = dl_core::runtime_config::CommunityOptions {
                supporter_sync_interval_seconds: Some(configured),
                ..Default::default()
            };
            let runtime = dl_core::runtime_config::RuntimeConfig {
                community: community.clone(),
                ..Default::default()
            };
            assert!(runtime.validate().is_ok(), "{configured}");
            assert_eq!(
                config_from(community, |_| None).interval,
                Duration::from_secs(configured),
                "{configured}"
            );
        }
        for configured in [0, *range.start() - 1, *range.end() + 1, u64::MAX] {
            let runtime = dl_core::runtime_config::RuntimeConfig {
                community: dl_core::runtime_config::CommunityOptions {
                    supporter_sync_interval_seconds: Some(configured),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert!(runtime.validate().is_err(), "{configured}");
        }
        let off = RoleNote {
            grant: false,
            interval: TEST_INTERVAL,
        };
        assert_eq!(off.append(REPLY_TIP), REPLY_TIP);
        for text in every_reply_text() {
            for label in [
                crate::serversync::support_publish::SUPPORT_BECOME_BUTTON_LABEL,
                crate::serversync::support_publish::SUPPORT_TIP_BUTTON_LABEL,
                crate::serversync::support_publish::SUPPORT_MANAGE_BUTTON_LABEL,
                crate::serversync::support_publish::SUPPORT_TWITCH_BUTTON_LABEL,
            ] {
                assert!(!text.contains(label), "{text}");
            }
        }
    }

    fn every_reply_text() -> Vec<String> {
        let mut texts: Vec<String> = [
            REPLY_FAILED,
            REPLY_UNAVAILABLE,
            REPLY_BECOME,
            REPLY_TIER,
            REPLY_TIER_GONE,
            REPLY_ALREADY_SUBSCRIBED,
            REPLY_FIRST_PAYMENT_OPEN,
            REPLY_TIP,
            REPLY_MANAGE,
            REPLY_NO_SUBSCRIPTION,
            LABEL_TIP,
            LABEL_PAY,
            LABEL_MANAGE,
            LABEL_TWITCH,
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        texts.push(reply_twitch());
        for grant in [false, true] {
            let note = RoleNote {
                grant,
                interval: TEST_INTERVAL,
            };
            texts.push(note.append(REPLY_TIER));
            texts.push(note.append(REPLY_TIP));
        }
        for eur in dl_core::runtime_config::SUPPORTER_DEFAULT_TIERS_EUR
            .iter()
            .chain(TIERS.iter())
        {
            texts.push(tier_label(*eur));
            texts.push(format!("{LABEL_PAY} ({})", tier_label(*eur)));
        }
        texts
    }

    #[test]
    fn antworttexte_enthalten_keine_verbotenen_woerter() {
        for text in every_reply_text() {
            assert_eq!(
                crate::serversync::support_publish::banned_copy_in(&text),
                None,
                "{text}"
            );
        }
    }

    #[test]
    fn antworten_der_dienste_werden_streng_gelesen() {
        let ok = json!({ "url": "https://checkout.stripe.com/c/pay/x" });
        assert_eq!(
            link_outcome(STEAM_BOT, "p", StatusCode::OK, &ok),
            Ok(LinkOutcome::Url(
                "https://checkout.stripe.com/c/pay/x".to_string()
            ))
        );
        let foreign = json!({ "url": "https://evil.example/stripe.com" });
        assert!(link_outcome(STEAM_BOT, "p", StatusCode::OK, &foreign).is_err());
        for bypass in [
            "https://evil.example\\.stripe.com/c",
            "https://evil.example\\@checkout.stripe.com/c",
            "https://evil.example@checkout.stripe.com/c",
            "https://checkout.stripe.com@evil.example/c",
            "https://checkout.stripe.com:8443/c",
            "https://evil.example:1.stripe.com/c",
            "https://evil.example:443@checkout.stripe.com/c",
            "https://.stripe.com/c",
            "https://checkout..stripe.com/c",
            "https://stripe.com/c",
            "https:///c",
        ] {
            assert!(!is_stripe_url(bypass), "{bypass}");
        }
        for ported in [
            "https://checkout.stripe.com:8443/c",
            "https://deutsche-deadlock-community.de:8443/x",
        ] {
            assert_eq!(url_host(ported), None, "{ported}");
        }
        assert!(is_public_url(
            "https://deutsche-deadlock-community.de/twitch/x"
        ));
        for foreign in [
            "https://deutsche-deadlock-community.de.evil.example/x",
            "https://deutsche-deadlock-community.de@evil.example/x",
            "https://deutsche-deadlock-community.de:8443/x",
            "http://deutsche-deadlock-community.de/x",
        ] {
            assert!(!is_public_url(foreign), "{foreign}");
        }
        let public_at_limit = format!(
            "{PUBLIC_ORIGIN}{}",
            "a".repeat(LINK_URL_MAX_LEN - PUBLIC_ORIGIN.chars().count())
        );
        assert!(is_public_url(&public_at_limit));
        for unusable in [
            format!("{public_at_limit}a"),
            format!("{PUBLIC_ORIGIN}twitch/x y"),
            format!("{PUBLIC_ORIGIN}twitch/x\\y"),
            format!("{PUBLIC_ORIGIN}twitch/x\ny"),
            format!("{PUBLIC_ORIGIN}twitch/x\u{7f}y"),
            format!("{PUBLIC_ORIGIN}twitch/x\0y"),
        ] {
            assert!(!is_public_url(&unusable), "{unusable}");
        }
        for control in ["\u{7f}", "\0", "\u{1b}"] {
            let url = format!("https://checkout.stripe.com/c/pay/x{control}");
            assert!(!is_stripe_url(&url), "{url:?}");
        }
        let long = format!(
            "https://checkout.stripe.com/{}",
            "a".repeat(LINK_URL_MAX_LEN)
        );
        assert!(!is_stripe_url(&long));
        let prefix = "https://checkout.stripe.com/";
        let at_limit = format!(
            "{prefix}{}",
            "ä".repeat(LINK_URL_MAX_LEN - prefix.chars().count())
        );
        assert!(at_limit.len() > LINK_URL_MAX_LEN);
        assert!(is_stripe_url(&at_limit));
        let over_limit = format!("{at_limit}a");
        assert!(!is_stripe_url(&over_limit));
        let admin = json!({ "url": "https://admin.deutsche-deadlock-community.de/twitch/x" });
        assert!(link_outcome(TWITCH_DASHBOARD, "p", StatusCode::OK, &admin).is_err());
        let coded = |status: StatusCode, code: &str| {
            link_outcome(STEAM_BOT, "p", status, &json!({ "error": code }))
        };
        assert_eq!(
            coded(StatusCode::NOT_FOUND, "no_subscription"),
            Ok(LinkOutcome::NoSubscription)
        );
        assert_eq!(
            coded(StatusCode::CONFLICT, "already_subscribed"),
            Ok(LinkOutcome::AlreadySubscribed)
        );
        assert_eq!(
            coded(StatusCode::BAD_REQUEST, "unknown_tier"),
            Ok(LinkOutcome::UnknownTier)
        );
        for code in [
            "prices_unverified",
            "tip_not_configured",
            "supporter_not_configured",
        ] {
            assert_eq!(
                coded(StatusCode::SERVICE_UNAVAILABLE, code),
                Ok(LinkOutcome::Unavailable),
                "{code}"
            );
        }
        for (status, code) in [
            (StatusCode::UNAUTHORIZED, "unauthorized"),
            (StatusCode::SERVICE_UNAVAILABLE, "auth_not_configured"),
            (StatusCode::SERVICE_UNAVAILABLE, "checkout_busy"),
            (StatusCode::BAD_GATEWAY, "stripe_error"),
            (StatusCode::INTERNAL_SERVER_ERROR, "database_error"),
            (StatusCode::NOT_FOUND, ""),
            (StatusCode::CONFLICT, "other"),
        ] {
            assert!(coded(status, code).is_err(), "{status} {code}");
        }
        assert_eq!(
            parse_funding(
                &json!({ "monthly_cents_active": 1500, "supporters": 3 }),
                25_000
            ),
            Ok(SupportFunding {
                raised_cents: 1500,
                goal_cents: 25_000
            })
        );
        assert!(parse_funding(&json!({}), 25_000).is_err());
        assert!(parse_funding(&json!({ "monthly_cents_active": -1 }), 25_000).is_err());
        assert!(parse_funding(&json!({ "monthly_cents_active": null }), 25_000).is_err());
    }
}
