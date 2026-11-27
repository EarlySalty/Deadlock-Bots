//! Explicit provider adapters. No URL guessing or extraction from web pages.
//! Twitch uses only the documented Helix metadata and download endpoints.
//! YouTube and Medal require an approved original-byte adapter; no generic
//! scraping implementation or live configuration is provided.
use crate::worker::{ProviderEvidence, ProviderOriginalAdapter};
use crate::{
    ingress::{authorized_original, pin_addresses, Provider, ProviderReference},
    snowflake, Error, Result,
};
use reqwest::blocking::{Client, Response};
use serde_json::Value;
use std::{io::Read, net::ToSocketAddrs, time::Duration};
use url::Url;

/// Trusted size probe for the exact URL returned by the authorized API.
/// The production implementation pins DNS and rejects redirects.
pub trait OriginalSize: Send + Sync {
    fn bytes(&self, url: &Url) -> Result<u64>;
}
pub struct PinnedOriginalSize {
    pub max_bytes: u64,
}
fn client_for(url: &Url) -> Result<Client> {
    let host = url.host_str().ok_or(Error::Invalid)?;
    let addresses = (host, 443)
        .to_socket_addrs()
        .map_err(|_| Error::Provider)?
        .collect::<Vec<_>>();
    let pinned = pin_addresses(&addresses)?;
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve(host, pinned)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| Error::Provider)
}
impl OriginalSize for PinnedOriginalSize {
    fn bytes(&self, url: &Url) -> Result<u64> {
        // Caller has already constrained the original URL to a configured
        // allowlist; repeat the structural HTTPS check before DNS.
        let host = url.host_str().ok_or(Error::Invalid)?.to_owned();
        let url = authorized_original(url.as_str(), &[host])?;
        let r = client_for(&url)?
            .head(url)
            .header("Accept-Encoding", "identity")
            .send()
            .map_err(|_| Error::Provider)?;
        if r.status() != reqwest::StatusCode::OK
            || r.headers()
                .get("content-encoding")
                .is_some_and(|v| v != "identity")
        {
            return Err(Error::Provider);
        }
        let len = r
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or(Error::Provider)?;
        if len == 0 || len > self.max_bytes {
            return Err(Error::Limit);
        }
        Ok(len)
    }
}

/// Protected host configuration only; never deserialize this from HTTP.
/// The caller must explicitly enable the approved Helix procedure and obtain
/// scoped editor credentials. Do not derive hosts or credentials from URLs.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TwitchAccount {
    client_id: String,
    access_token: String,
    broadcaster_id: String,
    editor_id: String,
    original_hosts: Vec<String>,
}
struct TwitchAccounts {
    by_broadcaster: std::collections::BTreeMap<String, TwitchHelix>,
}
impl ProviderOriginalAdapter for TwitchAccounts {
    fn configured_creators(&self) -> Vec<String> {
        self.by_broadcaster.keys().cloned().collect()
    }
    fn supports_creator(&self, creator: &str) -> bool {
        self.by_broadcaster.contains_key(creator)
    }
    fn verified_direct_bytes(&self) -> bool {
        true
    }
    fn resolve_original(
        &self,
        reference: &ProviderReference,
        expected_creator: &str,
    ) -> Result<ProviderEvidence> {
        self.by_broadcaster
            .get(expected_creator)
            .ok_or(Error::Forbidden)?
            .resolve_original(reference, expected_creator)
    }
}
/// Build the runtime registry without any network call. None is a deliberately
/// disabled registry; malformed protected configuration fails closed. An
/// explicitly approved set of accounts is routed by the verified broadcaster,
/// never by a caller-selected token, editor ID or CDN hostname.
pub fn twitch_registry(
    config: Option<&str>,
    max_bytes: u64,
) -> Result<crate::worker::AuthorizedOriginals> {
    let Some(config) = config else {
        return Ok(crate::worker::AuthorizedOriginals::default());
    };
    if config.len() > 128 * 1024 || max_bytes == 0 {
        return Err(Error::Invalid);
    }
    let accounts: Vec<TwitchAccount> = serde_json::from_str(config).map_err(|_| Error::Invalid)?;
    if accounts.is_empty() || accounts.len() > 128 {
        return Err(Error::Invalid);
    }
    let mut by_broadcaster = std::collections::BTreeMap::new();
    let mut hosts = std::collections::BTreeSet::new();
    for account in accounts {
        hosts.extend(account.original_hosts.iter().cloned());
        let broadcaster = account.broadcaster_id;
        let adapter = TwitchHelix::new(
            account.client_id,
            account.access_token,
            broadcaster.clone(),
            account.editor_id,
            account.original_hosts,
            std::sync::Arc::new(PinnedOriginalSize { max_bytes }),
        )?;
        if by_broadcaster.insert(broadcaster, adapter).is_some() {
            return Err(Error::Invalid);
        }
    }
    crate::worker::AuthorizedOriginals::new(vec![crate::worker::AuthorizedProvider {
        provider: Provider::Twitch,
        original_hosts: hosts.into_iter().collect(),
        adapter: std::sync::Arc::new(TwitchAccounts { by_broadcaster }),
    }])
}

/// Each instance is bound to one verified broadcaster and authorized editor
/// credential. The host must obtain it from a scoped credential authority,
/// never from submission JSON. API authorization is additionally enforced by
/// Helix for the actual broadcaster/editor and download scope.
pub struct TwitchHelix {
    base: Url,
    client_id: String,
    token: String,
    broadcaster: String,
    editor: String,
    hosts: Vec<String>,
    size: std::sync::Arc<dyn OriginalSize>,
    #[cfg(test)]
    fixture: bool,
}
impl TwitchHelix {
    pub fn new(
        client_id: String,
        token: String,
        broadcaster: String,
        editor: String,
        hosts: Vec<String>,
        size: std::sync::Arc<dyn OriginalSize>,
    ) -> Result<Self> {
        if client_id.is_empty()
            || token.is_empty()
            || !snowflake(&broadcaster)
            || !snowflake(&editor)
            || hosts.is_empty()
            || reqwest::header::HeaderValue::from_str(&client_id).is_err()
            || reqwest::header::HeaderValue::from_str(&format!("Bearer {token}")).is_err()
        {
            return Err(Error::Invalid);
        }
        for host in &hosts {
            authorized_original(&format!("https://{host}/"), std::slice::from_ref(host))?;
        }
        Ok(Self {
            base: Url::parse("https://api.twitch.tv/helix/").map_err(|_| Error::Invalid)?,
            client_id,
            token,
            broadcaster,
            editor,
            hosts,
            size,
            #[cfg(test)]
            fixture: false,
        })
    }
    fn get(&self, route: &str, query: &[(&str, &str)]) -> Result<Value> {
        let url = self.base.join(route).map_err(|_| Error::Invalid)?;
        #[cfg(test)]
        let client = if self.fixture {
            Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(5))
                .build()
                .map_err(|_| Error::Provider)?
        } else {
            client_for(&url)?
        };
        #[cfg(not(test))]
        let client = client_for(&url)?;
        let response = client
            .get(url)
            .query(query)
            .header("Client-Id", &self.client_id)
            .bearer_auth(&self.token)
            .header("Accept", "application/json")
            .header("Accept-Encoding", "identity")
            .send()
            .map_err(|_| Error::Provider)?;
        json_response(response)
    }
}
fn json_response(response: Response) -> Result<Value> {
    match response.status().as_u16() {
        200 => {}
        401 | 403 => return Err(Error::Forbidden),
        404 => return Err(Error::NotFound),
        429 => return Err(Error::Provider),
        _ => return Err(Error::Provider),
    }
    if response
        .headers()
        .get("content-encoding")
        .is_some_and(|v| v != "identity")
    {
        return Err(Error::Provider);
    }
    const MAX: u64 = 1024 * 1024;
    let mut data = Vec::new();
    response
        .take(MAX + 1)
        .read_to_end(&mut data)
        .map_err(|_| Error::Provider)?;
    if data.len() as u64 > MAX {
        return Err(Error::Limit);
    }
    serde_json::from_slice(&data).map_err(|_| Error::Provider)
}
fn exactly_one(value: &Value) -> Result<&Value> {
    let data = value["data"].as_array().ok_or(Error::Provider)?;
    if data.len() != 1 {
        return Err(Error::Forbidden);
    }
    Ok(&data[0])
}
impl ProviderOriginalAdapter for TwitchHelix {
    fn configured_creators(&self) -> Vec<String> {
        vec![self.broadcaster.clone()]
    }
    fn supports_creator(&self, creator: &str) -> bool {
        creator == self.broadcaster
    }
    fn verified_direct_bytes(&self) -> bool {
        true
    }
    fn resolve_original(
        &self,
        reference: &ProviderReference,
        expected_creator: &str,
    ) -> Result<ProviderEvidence> {
        if reference.provider != Provider::Twitch
            || expected_creator != self.broadcaster
            || crate::ingress::provider_reference(&format!(
                "https://clips.twitch.tv/{}",
                reference.source_id
            ))? != *reference
        {
            return Err(Error::Forbidden);
        }
        let metadata = self.get("clips", &[("id", &reference.source_id)])?;
        let clip = exactly_one(&metadata)?;
        if clip["id"].as_str() != Some(reference.source_id.as_str())
            || clip["broadcaster_id"].as_str() != Some(self.broadcaster.as_str())
            || clip["game_id"].as_str() != Some("2132205352")
            || !clip["creator_id"].as_str().is_some_and(snowflake)
        {
            return Err(Error::Forbidden);
        }
        let created_at = clip["created_at"]
            .as_str()
            .filter(|v| v.len() >= 20 && v.len() <= 40 && v.is_ascii())
            .ok_or(Error::Provider)?;
        let download = self.get(
            "clips/downloads",
            &[
                ("broadcaster_id", &self.broadcaster),
                ("editor_id", &self.editor),
                ("clip_id", &reference.source_id),
            ],
        )?;
        let row = exactly_one(&download)?;
        if row["clip_id"].as_str() != Some(reference.source_id.as_str()) {
            return Err(Error::Forbidden);
        }
        // Landscape is the deterministic preference; never derive a URL from
        // thumbnails or substitute a different resource when a variant fails.
        let original = row["landscape_download_url"]
            .as_str()
            .or_else(|| row["portrait_download_url"].as_str())
            .ok_or(Error::Provider)?;
        let url = authorized_original(original, &self.hosts)?;
        let bytes = self.size.bytes(&url)?;
        if bytes == 0 {
            return Err(Error::Invalid);
        }
        Ok(ProviderEvidence {
            provider: Provider::Twitch,
            source_id: reference.source_id.clone(),
            creator_id: self.broadcaster.clone(),
            game_id: "2132205352".into(),
            authorized_original_url: url.to_string(),
            expected_bytes: bytes,
            source_created_at: Some(created_at.to_owned()),
        })
    }
}

#[cfg(test)]
mod delta_media_helix_tests {
    use super::*;
    struct Size;
    impl OriginalSize for Size {
        fn bytes(&self, _: &Url) -> Result<u64> {
            Ok(123)
        }
    }
    #[test]
    fn configured_accounts_are_scoped_without_network() {
        let off = twitch_registry(None, 1024).unwrap();
        assert!(!off.enabled(Provider::Twitch));
        let one = serde_json::json!({"client_id":"fixture","access_token":"fixture-token",
            "broadcaster_id":"456","editor_id":"789","original_hosts":["cdn.example.invalid"]});
        let config = serde_json::json!([one.clone()]).to_string();
        let registry = twitch_registry(Some(&config), 1024).unwrap();
        assert!(registry.supports_creator(Provider::Twitch, "456"));
        assert!(!registry.supports_creator(Provider::Twitch, "789"));
        let dup = serde_json::json!([one.clone(), one]).to_string();
        assert!(twitch_registry(Some(&dup), 1024).is_err());
        let r = crate::ingress::provider_reference("https://clips.twitch.tv/Fixture").unwrap();
        assert!(matches!(
            registry.resolve_reference(&r, "999", "2132205352"),
            Err(Error::Forbidden)
        ));
    }
    #[test]
    fn official_metadata_and_download_shape_simulated() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for (prefix, body) in [
                (
                    "/helix/clips?id=Clip-id",
                    r#"{"data":[{"id":"Clip-id","broadcaster_id":"456","creator_id":"789","game_id":"2132205352","created_at":"2026-01-01T00:00:00Z"}]}"#,
                ),
                (
                    "/helix/clips/downloads?broadcaster_id=456&editor_id=456&clip_id=Clip-id",
                    r#"{"data":[{"clip_id":"Clip-id","landscape_download_url":"https://cdn.example.invalid/file.mp4","portrait_download_url":null}]}"#,
                ),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut b = [0];
                    assert_eq!(stream.read(&mut b).unwrap(), 1);
                    request.push(b[0]);
                    assert!(request.len() < 8192);
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with(&format!("GET {prefix} HTTP/1.1\r\n")));
                assert!(request
                    .to_ascii_lowercase()
                    .contains("authorization: bearer synthetic-fixture"));
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        let mut adapter = TwitchHelix::new(
            "fixture-client".into(),
            "synthetic-fixture".into(),
            "456".into(),
            "456".into(),
            vec!["cdn.example.invalid".into()],
            std::sync::Arc::new(Size),
        )
        .unwrap();
        adapter.base = Url::parse(&format!("http://{addr}/helix/")).unwrap();
        adapter.fixture = true;
        let reference =
            crate::ingress::provider_reference("https://clips.twitch.tv/Clip-id").unwrap();
        assert!(matches!(
            adapter.resolve_original(&reference, "999"),
            Err(Error::Forbidden)
        ));
        let evidence = adapter.resolve_original(&reference, "456").unwrap();
        assert_eq!(evidence.expected_bytes, 123);
        assert_eq!(evidence.source_id, "Clip-id");
        server.join().unwrap();
    }
}
