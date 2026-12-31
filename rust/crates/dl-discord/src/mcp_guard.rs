use std::collections::BTreeSet;
use std::fmt;
use std::future::Future;

use serde_json::{Map, Value};

use crate::dm_gate::dm_channel_recipient;

pub trait Lookup: Sync {
    fn lookup(&self, path: String) -> impl Future<Output = Option<Value>> + Send;
}

#[derive(Debug, Clone, Copy)]
pub struct Call<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a [(String, String)],
    pub body: Option<&'a Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Method,
    Path,
    ForeignServer,
    ForeignTarget,
    Unresolved,
    NoServer,
    Recipient,
    Value,
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = match self {
            Self::Method => "Methode nicht erlaubt.",
            Self::Path => "Pfad unzulässig. Erlaubt sind nur bekannte Discord-Pfadformen: Wörter in Kleinbuchstaben, IDs, @me und @original, ohne Kodierung, Versionspräfix, Punkt- oder Leersegmente; Query-Parameter gehören ins Feld query.",
            Self::ForeignServer => "Dieser Zugang gilt nur für unseren eigenen Server.",
            Self::ForeignTarget => "Das Ziel gehört nicht zu unserem Server.",
            Self::Unresolved => {
                "Das Ziel lässt sich keinem Server zuordnen (unbekannt, ohne Zugriff des Bots oder Discord nicht erreichbar)."
            }
            Self::NoServer => "Aufrufe ohne Server sind nur für die festen Lesepfade erlaubt.",
            Self::Recipient => "Private Nachrichten gehen nur an Mitglieder unseres Servers.",
            Self::Value => "Eine Angabe in Anfrage, Query oder Body ist ungültig.",
        };
        write!(formatter, "Abgelehnt: {reason}")
    }
}

impl std::error::Error for Refusal {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cleared {
    pub path: String,
    pub query: Vec<(String, String)>,
    only_server: Option<u64>,
}

impl Cleared {
    pub fn answer(&self, value: Value) -> Value {
        let Some(home) = self.only_server else {
            return value;
        };
        let home = home.to_string();
        let Value::Array(servers) = value else {
            return Value::Array(Vec::new());
        };
        Value::Array(
            servers
                .into_iter()
                .filter(|server| server["id"].as_str() == Some(home.as_str()))
                .collect(),
        )
    }
}

const FIXED_READ_PATHS: &[&str] = &[
    "users/@me",
    "applications/@me",
    "applications/{id}/commands",
    "applications/{id}/emojis",
    "oauth2/applications/@me",
];

const IRREGULAR_ROUTE_WORDS: &[&str] = &["oauth2", "widget.json", "widget.png"];

pub fn api_call_rules() -> String {
    let fixed: Vec<String> = FIXED_READ_PATHS
        .iter()
        .map(|path| format!("/{path}"))
        .collect();
    format!(
        "Erreichbar ist nur unser eigener Server: Server, Kanäle, Webhooks und Einladungen in \
         Pfad, query und body müssen zu ihm gehören. path ohne Versionspräfix, Query-Parameter \
         gehören ins Feld query. Ohne Server gehen nur GET /users/@me/guilds (zeigt nur unseren \
         Server) und GET auf {}. Private Nachrichten gehen nur an Mitglieder unseres Servers.",
        fixed.join(", ")
    )
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Check {
    PathChannel(u64),
    ServerChannel(u64),
    Webhook(u64),
    Invite(String),
    Member(u64),
}

#[derive(Debug)]
struct Plan {
    parts: Vec<String>,
    checks: BTreeSet<Check>,
    server_list: bool,
}

pub fn snowflake(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64().filter(|id| *id != 0),
        Value::String(text) => canonical_id(text),
        _ => None,
    }
}

pub fn requested_server(home: u64, requested: Option<&Value>) -> Result<String, Refusal> {
    match requested {
        None | Some(Value::Null) => Ok(home.to_string()),
        Some(Value::String(text)) if text.is_empty() => Ok(home.to_string()),
        Some(value) if snowflake(value) == Some(home) => Ok(home.to_string()),
        Some(_) => Err(Refusal::ForeignServer),
    }
}

pub async fn authorize(
    home: u64,
    discord: &impl Lookup,
    call: Call<'_>,
) -> Result<Cleared, Refusal> {
    let plan = classify(home, &call)?;
    for check in &plan.checks {
        verify(home, discord, check).await?;
    }
    let mut query = call.query.to_vec();
    if plan.server_list {
        query.retain(|(key, _)| !matches!(key.as_str(), "before" | "after" | "limit"));
        query.push(("after".into(), home.saturating_sub(1).to_string()));
        query.push(("limit".into(), "1".into()));
    }
    Ok(Cleared {
        path: format!("/{}", plan.parts.join("/")),
        query,
        only_server: plan.server_list.then_some(home),
    })
}

pub async fn channel_call(
    home: u64,
    discord: &impl Lookup,
    method: &str,
    channel: &str,
    suffix: &str,
    body: Option<&Value>,
) -> Result<(), Refusal> {
    canonical_id(channel).ok_or(Refusal::Value)?;
    let path = format!("/channels/{channel}{suffix}");
    let call = Call {
        method,
        path: &path,
        query: &[],
        body,
    };
    authorize(home, discord, call).await.map(|_| ())
}

fn canonical_id(text: &str) -> Option<u64> {
    text.parse::<u64>()
        .ok()
        .filter(|id| *id != 0 && id.to_string() == text)
}

fn classify(home: u64, call: &Call<'_>) -> Result<Plan, Refusal> {
    if !matches!(call.method, "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
        return Err(Refusal::Method);
    }
    let parts = parse_path(call.path)?;
    let names: Vec<&str> = parts.iter().map(String::as_str).collect();
    foreign_server_in_path(home, &names)?;
    let mut checks = BTreeSet::new();
    let mut server_list = false;
    let mut path_channel = None;
    let read = call.method == "GET";
    match names.as_slice() {
        ["guilds", server, ..] if canonical_id(server) == Some(home) => {}
        ["channels", channel, ..] => {
            let channel = canonical_id(channel).ok_or(Refusal::NoServer)?;
            path_channel = Some(channel);
            checks.insert(Check::PathChannel(channel));
        }
        ["webhooks", webhook, ..] => {
            let webhook = canonical_id(webhook).ok_or(Refusal::NoServer)?;
            checks.insert(Check::Webhook(webhook));
        }
        ["invites", code] => {
            checks.insert(Check::Invite((*code).to_owned()));
        }
        ["users", "@me", "guilds"] if read => server_list = true,
        ["users", "@me", "guilds", _, ..] => {}
        ["users", "@me", "channels"] if call.method == "POST" => {
            checks.insert(Check::Member(recipient(call.body)?));
        }
        ["applications", _, "guilds", _, ..] => {}
        _ if read && is_fixed_read_path(&names) => {}
        _ => return Err(Refusal::NoServer),
    }
    for (key, value) in call.query {
        reference(
            home,
            path_channel,
            key,
            &Value::String(value.clone()),
            &mut checks,
        )?;
    }
    match call.body {
        None => {}
        Some(body @ (Value::Object(_) | Value::Array(_))) => {
            body_references(home, path_channel, body, &mut checks)?;
        }
        Some(_) => return Err(Refusal::Value),
    }
    Ok(Plan {
        parts,
        checks,
        server_list,
    })
}

fn parse_path(path: &str) -> Result<Vec<String>, Refusal> {
    let raw: Vec<&str> = path.strip_prefix('/').unwrap_or(path).split('/').collect();
    raw.iter()
        .enumerate()
        .map(|(index, part)| {
            if is_reaction_emoji(&raw, index) {
                reaction_emoji(part)
            } else if is_token(&raw, index) {
                token(part)
            } else {
                word(part)
            }
        })
        .collect()
}

fn is_reaction_emoji(parts: &[&str], index: usize) -> bool {
    index == 5
        && parts.first() == Some(&"channels")
        && parts.get(2) == Some(&"messages")
        && parts.get(4) == Some(&"reactions")
}

fn is_token(parts: &[&str], index: usize) -> bool {
    match parts.first() {
        Some(&"webhooks") => index == 2,
        Some(&"invites") => index == 1,
        Some(&"guilds") => index == 3 && parts.get(2) == Some(&"templates"),
        _ => false,
    }
}

fn word(part: &str) -> Result<String, Refusal> {
    let literal = !part.is_empty()
        && part
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'-');
    if literal
        || IRREGULAR_ROUTE_WORDS.contains(&part)
        || matches!(part, "@me" | "@original")
        || canonical_id(part).is_some()
    {
        Ok(part.to_owned())
    } else {
        Err(Refusal::Path)
    }
}

fn token(part: &str) -> Result<String, Refusal> {
    let valid = !part.is_empty()
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    valid.then(|| part.to_owned()).ok_or(Refusal::Path)
}

fn reaction_emoji(part: &str) -> Result<String, Refusal> {
    let mut decoded = Vec::with_capacity(part.len());
    let mut bytes = part.bytes();
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            decoded.push(byte);
            continue;
        }
        let mut digit = || {
            bytes
                .next()
                .and_then(|value| char::from(value).to_digit(16))
                .ok_or(Refusal::Path)
        };
        let high = digit()?;
        let low = digit()?;
        decoded.push(u8::try_from(high * 16 + low).map_err(|_| Refusal::Path)?);
    }
    let text = std::str::from_utf8(&decoded).map_err(|_| Refusal::Path)?;
    let allowed = |value: char| {
        !value.is_ascii() || value.is_ascii_alphanumeric() || matches!(value, '_' | ':' | '#' | '*')
    };
    if text.is_empty() || !text.chars().all(allowed) {
        return Err(Refusal::Path);
    }
    Ok(decoded
        .iter()
        .map(|&byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b':') {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect())
}

fn foreign_server_in_path(home: u64, parts: &[&str]) -> Result<(), Refusal> {
    for pair in parts.windows(2) {
        if pair[0] == "guilds" && canonical_id(pair[1]) != Some(home) {
            return Err(Refusal::ForeignServer);
        }
    }
    Ok(())
}

fn is_fixed_read_path(parts: &[&str]) -> bool {
    FIXED_READ_PATHS.iter().any(|pattern| {
        let expected: Vec<&str> = pattern.split('/').collect();
        expected.len() == parts.len()
            && expected.iter().zip(parts).all(|(expected, part)| {
                if *expected == "{id}" {
                    canonical_id(part).is_some()
                } else {
                    expected == part
                }
            })
    })
}

fn recipient(body: Option<&Value>) -> Result<u64, Refusal> {
    body.and_then(dm_channel_recipient)
        .and_then(snowflake)
        .ok_or(Refusal::Recipient)
}

fn body_references(
    home: u64,
    path_channel: Option<u64>,
    value: &Value,
    checks: &mut BTreeSet<Check>,
) -> Result<(), Refusal> {
    match value {
        Value::Object(fields) => object_references(home, path_channel, fields, checks),
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| body_references(home, path_channel, item, checks)),
        _ => Ok(()),
    }
}

fn object_references(
    home: u64,
    path_channel: Option<u64>,
    fields: &Map<String, Value>,
    checks: &mut BTreeSet<Check>,
) -> Result<(), Refusal> {
    for (key, value) in fields {
        if !reference(home, path_channel, key, value, checks)? {
            body_references(home, path_channel, value, checks)?;
        }
    }
    Ok(())
}

fn reference(
    home: u64,
    path_channel: Option<u64>,
    key: &str,
    value: &Value,
    checks: &mut BTreeSet<Check>,
) -> Result<bool, Refusal> {
    let key = key.to_ascii_lowercase();
    let names_server = ["guild_id", "guild_ids"]
        .iter()
        .any(|suffix| key.ends_with(suffix));
    let names_channel = ["channel_id", "channel_ids"]
        .iter()
        .any(|suffix| key.ends_with(suffix))
        || matches!(
            key.as_str(),
            "parent_id" | "thread_id" | "category_id" | "exempt_channels"
        );
    if !names_server && !names_channel {
        return Ok(false);
    }
    let ids: Vec<u64> = match value {
        Value::Null => Vec::new(),
        Value::Array(items) => items
            .iter()
            .map(|item| snowflake(item).ok_or(Refusal::Value))
            .collect::<Result<_, _>>()?,
        single => vec![snowflake(single).ok_or(Refusal::Value)?],
    };
    for id in ids {
        if names_server {
            if id != home {
                return Err(Refusal::ForeignServer);
            }
        } else if Some(id) != path_channel {
            checks.insert(Check::ServerChannel(id));
        }
    }
    Ok(true)
}

async fn verify(home: u64, discord: &impl Lookup, check: &Check) -> Result<(), Refusal> {
    match check {
        Check::PathChannel(channel) => path_channel(home, discord, *channel).await,
        Check::ServerChannel(channel) => {
            let found = found(discord, format!("/channels/{channel}")).await?;
            on_home(home, &found["guild_id"])
        }
        Check::Webhook(webhook) => {
            let found = found(discord, format!("/webhooks/{webhook}")).await?;
            on_home(home, &found["guild_id"])
        }
        Check::Invite(code) => {
            let found = found(discord, format!("/invites/{code}")).await?;
            on_home(home, &found["guild"]["id"])
        }
        Check::Member(user) => member(home, discord, *user).await,
    }
}

async fn found(discord: &impl Lookup, path: String) -> Result<Value, Refusal> {
    discord.lookup(path).await.ok_or(Refusal::Unresolved)
}

fn on_home(home: u64, server: &Value) -> Result<(), Refusal> {
    match snowflake(server) {
        Some(server) if server == home => Ok(()),
        Some(_) => Err(Refusal::ForeignTarget),
        None => Err(Refusal::Unresolved),
    }
}

async fn path_channel(home: u64, discord: &impl Lookup, channel: u64) -> Result<(), Refusal> {
    let found = found(discord, format!("/channels/{channel}")).await?;
    if !found["guild_id"].is_null() || found["type"].as_u64() != Some(1) {
        return on_home(home, &found["guild_id"]);
    }
    let recipients = found["recipients"]
        .as_array()
        .filter(|recipients| !recipients.is_empty())
        .ok_or(Refusal::Recipient)?;
    for recipient in recipients {
        let user = snowflake(&recipient["id"]).ok_or(Refusal::Recipient)?;
        member(home, discord, user).await?;
    }
    Ok(())
}

async fn member(home: u64, discord: &impl Lookup, user: u64) -> Result<(), Refusal> {
    let found = discord
        .lookup(format!("/guilds/{home}/members/{user}"))
        .await
        .ok_or(Refusal::Recipient)?;
    if snowflake(&found["user"]["id"]) == Some(user) {
        Ok(())
    } else {
        Err(Refusal::Recipient)
    }
}

pub fn is_destructive(method: &str, path: &str) -> bool {
    if method.eq_ignore_ascii_case("DELETE") {
        return true;
    }
    let p = path.to_lowercase();
    p.contains("/bans/")
        || p.ends_with("/bans")
        || p.contains("/prune")
        || p.contains("bulk-delete")
        || p.contains("bulk-ban")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;

    use super::*;
    use crate::dm_gate::dm_channel_body;

    const HOME: u64 = 20;
    const OTHER: u64 = 10;

    struct Discord(HashMap<&'static str, Value>);

    impl Lookup for Discord {
        async fn lookup(&self, path: String) -> Option<Value> {
            self.0.get(path.as_str()).cloned()
        }
    }

    fn discord() -> Discord {
        Discord(HashMap::from([
            ("/channels/200", json!({"guild_id":"20","type":0})),
            ("/channels/201", json!({"guild_id":"20","type":4})),
            ("/channels/100", json!({"guild_id":"10","type":0})),
            (
                "/channels/300",
                json!({"type":1,"recipients":[{"id":"42"}]}),
            ),
            (
                "/channels/301",
                json!({"type":1,"recipients":[{"id":"43"}]}),
            ),
            (
                "/channels/302",
                json!({"type":3,"recipients":[{"id":"42"}]}),
            ),
            ("/webhooks/500", json!({"guild_id":"20"})),
            ("/webhooks/501", json!({"guild_id":"10"})),
            ("/invites/HomeCode", json!({"guild":{"id":"20"}})),
            ("/invites/OtherCode", json!({"guild":{"id":"10"}})),
            ("/invites/GroupCode", json!({"channel":{"id":"302"}})),
            ("/guilds/20/members/42", json!({"user":{"id":"42"}})),
        ]))
    }

    fn with_access_tokens(mut body: Value) -> Value {
        body["access_tokens"] = json!(["a"]);
        body
    }

    async fn decide(method: &str, path: &str, body: Value) -> Result<Cleared, Refusal> {
        let body = (!body.is_null()).then_some(body);
        authorize(
            HOME,
            &discord(),
            Call {
                method,
                path,
                query: &[],
                body: body.as_ref(),
            },
        )
        .await
    }

    #[tokio::test]
    async fn home_calls_pass_with_the_validated_path() {
        for (method, path, body) in [
            ("GET", "/guilds/20", Value::Null),
            ("GET", "guilds/20/channels", Value::Null),
            ("GET", "/guilds/20/members/42", Value::Null),
            ("GET", "/guilds/20/threads/active", Value::Null),
            ("PATCH", "/guilds/20/members/42", json!({"channel_id":null})),
            (
                "PATCH",
                "/guilds/20/members/42",
                json!({"channel_id":"200"}),
            ),
            (
                "PATCH",
                "/guilds/20/channels",
                json!([{"id":"200","parent_id":"201"}]),
            ),
            ("GET", "/channels/200/messages", Value::Null),
            ("GET", "/channels/200/messages/999", Value::Null),
            (
                "POST",
                "/channels/200/messages",
                json!({"content":"x","message_reference":{"message_id":"9","channel_id":"200","guild_id":"20"}}),
            ),
            (
                "PUT",
                "/channels/200/messages/9/reactions/%F0%9F%91%8D/@me",
                Value::Null,
            ),
            (
                "PUT",
                "/channels/200/messages/9/reactions/dl_gold:12/@me",
                Value::Null,
            ),
            (
                "POST",
                "/channels/200/followers",
                json!({"webhook_channel_id":"200"}),
            ),
            ("GET", "/channels/300/messages", Value::Null),
            ("POST", "/channels/300/messages", json!({"content":"x"})),
            ("GET", "/webhooks/500", Value::Null),
            (
                "POST",
                "/webhooks/500/Token_-9/messages/@original",
                Value::Null,
            ),
            ("GET", "/invites/HomeCode", Value::Null),
            ("DELETE", "/users/@me/guilds/20", Value::Null),
            ("POST", "/users/@me/channels", dm_channel_body(42)),
            (
                "PUT",
                "/applications/7/guilds/20/commands",
                json!([{"name":"x"}]),
            ),
            ("GET", "/users/@me", Value::Null),
            ("GET", "/applications/@me", Value::Null),
            ("GET", "/applications/7/commands", Value::Null),
            ("GET", "/applications/7/emojis", Value::Null),
            ("GET", "/oauth2/applications/@me", Value::Null),
            ("GET", "/applications/7/guilds/20/commands", Value::Null),
            ("GET", "/channels/200", Value::Null),
            ("GET", "/channels/200/threads/archived/public", Value::Null),
            ("GET", "/channels/200/threads/archived/private", Value::Null),
            ("GET", "/guilds/20/emojis", Value::Null),
            ("GET", "/guilds/20/members/@me", Value::Null),
            ("GET", "/guilds/20/roles", Value::Null),
            ("GET", "/users/@me/guilds", Value::Null),
            ("GET", "/guilds/20/widget.json", Value::Null),
            ("GET", "/guilds/20/widget.png", Value::Null),
            ("PUT", "/guilds/20/templates/Ab3_x-9Z", Value::Null),
        ] {
            let cleared = decide(method, path, body.clone()).await;
            assert!(cleared.is_ok(), "{method} {path} {body} {cleared:?}");
        }
        let cleared = decide(
            "PUT",
            "channels/200/messages/9/reactions/👍/@me",
            Value::Null,
        )
        .await
        .expect("Emoji");
        assert_eq!(
            cleared.path,
            "/channels/200/messages/9/reactions/%F0%9F%91%8D/@me"
        );
    }

    #[tokio::test]
    async fn everything_else_is_refused_with_its_reason() {
        use Refusal::{
            ForeignServer, ForeignTarget, Method, NoServer, Path, Recipient, Unresolved,
            Value as Bad,
        };
        for (method, path, body, reason) in [
            ("HEAD", "/guilds/20", Value::Null, Method),
            ("GET", "/guilds/10", Value::Null, ForeignServer),
            ("GET", "/guilds/10/channels", Value::Null, ForeignServer),
            ("DELETE", "/users/@me/guilds/10", Value::Null, ForeignServer),
            (
                "PUT",
                "/applications/7/guilds/10/commands",
                Value::Null,
                ForeignServer,
            ),
            ("GET", "/channels/200/guilds/10", Value::Null, ForeignServer),
            ("GET", "/guilds/templates/abc", Value::Null, ForeignServer),
            ("GET", "/channels/100", Value::Null, ForeignTarget),
            ("GET", "/channels/100/messages", Value::Null, ForeignTarget),
            (
                "DELETE",
                "/channels/100/messages/9",
                Value::Null,
                ForeignTarget,
            ),
            ("GET", "/channels/999/messages", Value::Null, Unresolved),
            ("GET", "/channels/302/messages", Value::Null, Unresolved),
            ("GET", "/channels/301/messages", Value::Null, Recipient),
            ("GET", "/webhooks/501", Value::Null, ForeignTarget),
            (
                "POST",
                "/webhooks/501/token",
                json!({"content":"x"}),
                ForeignTarget,
            ),
            ("GET", "/webhooks/599", Value::Null, Unresolved),
            ("GET", "/invites/OtherCode", Value::Null, ForeignTarget),
            ("DELETE", "/invites/GroupCode", Value::Null, Unresolved),
            ("GET", "/guilds/%31%30", Value::Null, Path),
            ("GET", "/guilds%2F10", Value::Null, Path),
            ("GET", "/guilds//10", Value::Null, Path),
            ("GET", "//guilds/10", Value::Null, Path),
            ("GET", "/guilds/20/../10", Value::Null, Path),
            ("GET", "/channels/200/%2e%2e/100", Value::Null, Path),
            ("GET", "/channels/200/./messages", Value::Null, Path),
            ("GET", "/channels/200\\..\\100", Value::Null, Path),
            ("GET", "/channels/200/\tmessages", Value::Null, Path),
            ("GET", "/channels/200/messages/", Value::Null, Path),
            ("GET", "/guilds/20?guild_id=10", Value::Null, Path),
            ("GET", "/guilds/20#x", Value::Null, Path),
            (
                "GET",
                "https://discord.com/api/v10/guilds/10",
                Value::Null,
                Path,
            ),
            ("GET", "/v10/guilds/10", Value::Null, Path),
            ("GET", "/api/v10/guilds/10", Value::Null, Path),
            ("GET", "/api/guilds/20", Value::Null, NoServer),
            ("GET", "/Guilds/10", Value::Null, Path),
            ("GET", "/CHANNELS/100", Value::Null, Path),
            ("GET", "/guilds/020", Value::Null, Path),
            (
                "PUT",
                "/channels/200/messages/9/reactions/%2e%2e/@me",
                Value::Null,
                Path,
            ),
            (
                "PUT",
                "/channels/200/messages/9/reactions/%2F..%2F/@me",
                Value::Null,
                Path,
            ),
            (
                "POST",
                "/channels/200/messages",
                json!({"message_reference":{"message_id":"9","channel_id":"100"}}),
                ForeignTarget,
            ),
            (
                "POST",
                "/channels/200/messages",
                json!({"message_reference":{"type":1,"message_id":"9","channel_id":"999"}}),
                Unresolved,
            ),
            (
                "POST",
                "/channels/200/messages",
                json!({"message_reference":{"message_id":"9","guild_id":10}}),
                ForeignServer,
            ),
            (
                "POST",
                "/channels/200/followers",
                json!({"webhook_channel_id":"100"}),
                ForeignTarget,
            ),
            (
                "PATCH",
                "/channels/200",
                json!({"parent_id":"100"}),
                ForeignTarget,
            ),
            (
                "PATCH",
                "/webhooks/500",
                json!({"channel_id":"100"}),
                ForeignTarget,
            ),
            (
                "PATCH",
                "/guilds/20/members/42",
                json!({"channel_id":"100"}),
                ForeignTarget,
            ),
            (
                "POST",
                "/guilds/20/auto-moderation/rules",
                json!({"actions":[{"metadata":{"channel_id":"100"}}]}),
                ForeignTarget,
            ),
            (
                "POST",
                "/channels/200/send-soundboard-sound",
                json!({"source_guild_id":"10"}),
                ForeignServer,
            ),
            (
                "PATCH",
                "/guilds/20",
                json!({"system_channel_id":{"id":"100"}}),
                Bad,
            ),
            ("POST", "/channels/200/messages", json!("text"), Bad),
            (
                "POST",
                "/users/@me/channels",
                dm_channel_body(43),
                Recipient,
            ),
            (
                "POST",
                "/users/@me/channels",
                with_access_tokens(dm_channel_body(42)),
                Recipient,
            ),
            ("PUT", "/applications/7/commands", json!([]), NoServer),
            (
                "POST",
                "/applications/7/commands",
                json!({"name":"x"}),
                NoServer,
            ),
            (
                "PATCH",
                "/applications/@me",
                json!({"description":"x"}),
                NoServer,
            ),
            (
                "PUT",
                "/applications/7/role-connections/metadata",
                json!([]),
                NoServer,
            ),
            ("POST", "/applications/7/emojis", json!({}), NoServer),
            ("PATCH", "/users/@me", json!({"username":"x"}), NoServer),
            ("GET", "/users/@me/channels", Value::Null, NoServer),
            ("POST", "/guilds", json!({"name":"x"}), NoServer),
            ("GET", "/guilds", Value::Null, NoServer),
            ("GET", "/users/43", Value::Null, NoServer),
            ("GET", "/gateway/bot", Value::Null, NoServer),
            ("GET", "/applications/7", Value::Null, NoServer),
            ("GET", "/applications/7/commands/8", Value::Null, NoServer),
            ("GET", "/users/@me/connections", Value::Null, NoServer),
            ("GET", "/channels/@me", Value::Null, NoServer),
            ("GET", "/stickers/9", Value::Null, NoServer),
            (
                "POST",
                "/stage-instances",
                json!({"channel_id":"200"}),
                NoServer,
            ),
            ("GET", "/oauth2/@me", Value::Null, NoServer),
            ("POST", "/oauth2/token", json!({}), NoServer),
            (
                "PATCH",
                "/oauth2/applications/@me",
                json!({"description":"x"}),
                NoServer,
            ),
            ("GET", "/oauth2/guilds/10", Value::Null, ForeignServer),
            ("GET", "/OAuth2/applications/@me", Value::Null, Path),
            ("GET", "/oauth3/applications/@me", Value::Null, Path),
            ("GET", "/oauth2/applications/%40me", Value::Null, Path),
            ("GET", "/widget.json", Value::Null, NoServer),
            ("GET", "/guilds/10/widget.json", Value::Null, ForeignServer),
            ("GET", "/guilds/20/widget.jsonx", Value::Null, Path),
            (
                "PUT",
                "/guilds/10/templates/Ab3",
                Value::Null,
                ForeignServer,
            ),
            ("PUT", "/guilds/20/templates/A%2e", Value::Null, Path),
            ("GET", "/guilds/20/channels/Ab3", Value::Null, Path),
        ] {
            assert_eq!(
                decide(method, path, body.clone()).await,
                Err(reason),
                "{method} {path} {body}"
            );
        }
    }

    #[tokio::test]
    async fn query_references_are_checked_and_the_server_list_is_cut_to_home() {
        for (key, value, allowed) in [
            ("thread_id", "200", true),
            ("thread_id", "100", false),
            ("channel_id", "100", false),
            ("guild_id", "10", false),
            ("limit", "100", true),
        ] {
            let query = [(key.to_owned(), value.to_owned())];
            let cleared = authorize(
                HOME,
                &discord(),
                Call {
                    method: "GET",
                    path: "/guilds/20/messages/search",
                    query: &query,
                    body: None,
                },
            )
            .await;
            assert_eq!(cleared.is_ok(), allowed, "{key}={value}");
        }
        let query = [
            ("with_counts".to_owned(), "true".to_owned()),
            ("after".to_owned(), "500".to_owned()),
        ];
        let cleared = authorize(
            HOME,
            &discord(),
            Call {
                method: "GET",
                path: "/users/@me/guilds",
                query: &query,
                body: None,
            },
        )
        .await
        .expect("Serverliste");
        assert_eq!(
            cleared.query,
            [("with_counts", "true"), ("after", "19"), ("limit", "1")]
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
        );
        assert_eq!(
            cleared.answer(json!([{"id":"10","name":"a"},{"id":"20","name":"b"}])),
            json!([{"id":"20","name":"b"}])
        );
        assert_eq!(cleared.answer(json!({"id":"10"})), json!([]));
    }

    #[test]
    fn a_requested_server_is_home_or_refused() {
        for requested in [
            None,
            Some(json!(null)),
            Some(json!("")),
            Some(json!("20")),
            Some(json!(20)),
        ] {
            assert_eq!(
                requested_server(HOME, requested.as_ref()),
                Ok(HOME.to_string()),
                "{requested:?}"
            );
        }
        for requested in [
            json!(OTHER),
            json!("10"),
            json!("+20"),
            json!(" 20"),
            json!(true),
            json!(["20"]),
        ] {
            assert_eq!(
                requested_server(HOME, Some(&requested)),
                Err(Refusal::ForeignServer),
                "{requested}"
            );
        }
    }

    #[test]
    fn banning_and_deleting_need_a_confirmation() {
        for (method, path) in [
            ("DELETE", "/channels/20"),
            ("PUT", "/guilds/10/bans/30"),
            ("POST", "/guilds/10/bulk-ban"),
            ("POST", "/guilds/10/prune"),
            ("POST", "/channels/20/messages/bulk-delete"),
        ] {
            assert!(is_destructive(method, path), "{method} {path}");
        }
        assert!(!is_destructive("POST", "/channels/20/messages"));
    }
}
