//! Exact provider allowlists, pinned DNS and no redirects or environment proxies.
//! No arbitrary link download; provider policy must separately authorize the original URL.
use crate::{authorize, snowflake, Check, Error, Gate, Result};
use std::{
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs},
    time::Duration,
};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Twitch,
    Discord,
    YouTube,
    Medal,
}
pub fn provider_link(raw: &str) -> Result<(Provider, Url)> {
    let u = parse_https(raw)?;
    let p = match u.host_str().ok_or(Error::Invalid)? {
        "clips.twitch.tv" | "www.twitch.tv" | "twitch.tv" => Provider::Twitch,
        "cdn.discordapp.com" | "media.discordapp.net" => Provider::Discord,
        "www.youtube.com" | "youtube.com" | "youtu.be" => Provider::YouTube,
        "medal.tv" | "www.medal.tv" => Provider::Medal,
        _ => return Err(Error::Provider),
    };
    Ok((p, u))
}
/// Link syntax alone is not provenance or permission to download. Only these
/// exact resource shapes are admitted to the separately authorized metadata port.
/// Never normalize a clip into a different resource (e.g. a YouTube Clip into its
/// parent video). Tracking query parameters have no effect on path-based IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderReference {
    pub provider: Provider,
    pub source_id: String,
}
fn opaque_id(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
pub fn provider_reference(raw: &str) -> Result<ProviderReference> {
    let (provider, u) = provider_link(raw)?;
    // URL parsing may remove dot segments. Reject those spellings up front;
    // neither encoded path separators nor encoded resource IDs are accepted.
    let raw_path = raw
        .strip_prefix("https://")
        .ok_or(Error::Invalid)?
        .split_once('/')
        .map(|(_, rest)| rest.split('?').next().unwrap_or(""))
        .unwrap_or("");
    if raw_path.contains('%') || raw_path.split('/').any(|s| matches!(s, "." | "..")) {
        return Err(Error::Invalid);
    }
    let path: Vec<_> = u
        .path()
        .strip_prefix('/')
        .ok_or(Error::Invalid)?
        .split('/')
        .collect();
    let host = u.host_str().ok_or(Error::Invalid)?;
    let id = match (provider, host, path.as_slice()) {
        (Provider::Twitch, "clips.twitch.tv", [id]) => (*id).to_owned(),
        (Provider::Twitch, "www.twitch.tv" | "twitch.tv", [channel, "clip", id])
            if opaque_id(channel, 64) =>
        {
            (*id).to_owned()
        }
        (Provider::YouTube, "youtu.be", [id]) if id.len() == 11 => (*id).to_owned(),
        (Provider::YouTube, "youtube.com" | "www.youtube.com", ["shorts", id])
            if id.len() == 11 =>
        {
            (*id).to_owned()
        }
        (Provider::YouTube, "youtube.com" | "www.youtube.com", ["watch"]) => {
            let ids: Vec<_> = u
                .query_pairs()
                .filter(|(k, _)| k == "v")
                .map(|(_, v)| v)
                .collect();
            if ids.len() != 1 || ids[0].len() != 11 {
                return Err(Error::Invalid);
            }
            ids[0].to_string()
        }
        (Provider::YouTube, "youtube.com" | "www.youtube.com", ["clip", id]) if id.len() > 11 => {
            (*id).to_owned()
        }
        (Provider::Medal, _, ["games", "deadlock", "clips", id])
        | (Provider::Medal, _, ["clips", id]) => (*id).to_owned(),
        _ => return Err(Error::Provider),
    };
    if !opaque_id(&id, 256) {
        return Err(Error::Invalid);
    }
    Ok(ProviderReference {
        provider,
        source_id: id,
    })
}

fn parse_https(raw: &str) -> Result<Url> {
    if raw.len() > 4096
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || raw.contains('\\')
    {
        return Err(Error::Invalid);
    }
    let u = Url::parse(raw).map_err(|_| Error::Invalid)?;
    if u.scheme() != "https"
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port_or_known_default() != Some(443)
        || u.fragment().is_some()
        || !matches!(u.host(), Some(url::Host::Domain(_)))
    {
        return Err(Error::Invalid);
    }
    Ok(u)
}
fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0
        || a == 10
        || a == 127
        || a >= 224
        || (a == 100 && (64..=127).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && (b == 168 || b == 0 || (b == 88 && c == 99)))
        || (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
        || (a == 203 && b == 0 && c == 113))
}
fn public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    // Only currently globally routed unicast /3; reject transition and special ranges.
    s[0] & 0xe000 == 0x2000 && s[0] != 0x2002 && s[0] != 0x2001 && s[0] != 0x3fff
}
pub fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => public_v4(v),
        IpAddr::V6(v) => public_v6(v),
    }
}
pub fn pin_addresses(addrs: &[SocketAddr]) -> Result<SocketAddr> {
    if addrs.is_empty() || addrs.iter().any(|a| a.port() != 443 || !public_ip(a.ip())) {
        return Err(Error::Forbidden);
    }
    Ok(addrs[0])
}
/// Validate the raw path before URL normalization can remove dot segments.
/// Both native modal and classic attachment paths bind the resolved snowflake.
pub fn discord_original(raw: &str, attachment_id: &str) -> Result<Url> {
    if !snowflake(attachment_id) {
        return Err(Error::Invalid);
    }
    let raw_path = raw
        .strip_prefix("https://cdn.discordapp.com")
        .and_then(|s| s.split('?').next())
        .filter(|s| s.starts_with('/'))
        .ok_or(Error::Provider)?;
    let u = parse_https(raw)?;
    if u.host_str() != Some("cdn.discordapp.com") || u.path() != raw_path {
        return Err(Error::Invalid);
    }
    let segments: Vec<_> = raw_path.split('/').skip(1).collect();
    if segments.len() != 4
        || !matches!(segments[0], "attachments" | "ephemeral-attachments")
        || !snowflake(segments[1])
        || segments[2] != attachment_id
        || !safe_filename(segments[3])
    {
        return Err(Error::Invalid);
    }
    // Validate expiry syntax even for durable replays, but only enforce time
    // when a new network fetch is necessary.
    discord_expiry(&u)?;
    Ok(u)
}

fn safe_filename(name: &str) -> bool {
    if name.is_empty() || matches!(name, "." | "..") {
        return false;
    }
    let bytes = name.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let Some(hex) = name.get(i + 1..i + 3) else {
                return false;
            };
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return false;
            }
            let Ok(b) = u8::from_str_radix(hex, 16) else {
                return false;
            };
            // No encoded separators, control characters or nested encoding.
            if b.is_ascii_control() || matches!(b, b'/' | b'\\' | b'%' | b'.' | b'?' | b'#') {
                return false;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    true
}

fn discord_expiry(u: &Url) -> Result<Option<u64>> {
    let mut expiry = None;
    for (name, value) in u.query_pairs() {
        if name == "ex" {
            if expiry.is_some()
                || value.is_empty()
                || value.len() > 16
                || !value.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(Error::Invalid);
            }
            expiry = Some(u64::from_str_radix(&value, 16).map_err(|_| Error::Invalid)?);
        }
    }
    Ok(expiry)
}

/// Discord signs URLs with a hexadecimal Unix expiry. Never refresh a URL
/// through an arbitrary user-supplied endpoint. URLs without an expiry parameter still
/// depend on the CDN returning a valid original.
pub fn discord_fresh(u: &Url, now: u64) -> Result<()> {
    if discord_expiry(u)?.is_some_and(|expiry| expiry <= now) {
        return Err(Error::Invalid);
    }
    Ok(())
}
/// Explicitly configured trusted provider adapter may authorize an exact CDN host.
/// It must obtain the original through a permitted API, not scrape arbitrary links.
pub fn authorized_original(raw: &str, allowed_hosts: &[String]) -> Result<Url> {
    let u = parse_https(raw)?;
    if !allowed_hosts
        .iter()
        .any(|h| Some(h.as_str()) == u.host_str())
    {
        return Err(Error::Provider);
    }
    Ok(u)
}
pub trait Fetch: Send + Sync {
    fn fetch(
        &self,
        url: &Url,
        expected: u64,
        max: u64,
        out: &mut dyn Write,
        gate: &dyn Gate,
        check: &Check<'_>,
    ) -> Result<()>;
}
pub struct PinnedHttps;
impl Fetch for PinnedHttps {
    fn fetch(
        &self,
        url: &Url,
        expected: u64,
        max: u64,
        out: &mut dyn Write,
        gate: &dyn Gate,
        check: &Check<'_>,
    ) -> Result<()> {
        authorize(gate, check)?;
        if expected == 0 || expected > max {
            return Err(Error::Limit);
        }
        let url = parse_https(url.as_str())?;
        let host = url.host_str().ok_or(Error::Invalid)?;
        let addresses: Vec<_> = (host, 443)
            .to_socket_addrs()
            .map_err(|_| Error::Provider)?
            .collect();
        let pinned = pin_addresses(&addresses)?;
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve(host, pinned)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|_| Error::Provider)?;
        authorize(gate, check)?;
        let response = client
            .get(url.clone())
            .header("Accept-Encoding", "identity")
            .send()
            .map_err(|_| Error::Provider)?;
        copy_response(
            response,
            host == "cdn.discordapp.com",
            expected,
            max,
            out,
            gate,
            check,
        )
    }
}

// Kept private: only the pinned HTTPS client can reach this from production.
// Loopback fixtures exercise the identical response checks without a DNS bypass.
fn copy_response(
    mut response: reqwest::blocking::Response,
    discord: bool,
    expected: u64,
    max: u64,
    out: &mut dyn Write,
    gate: &dyn Gate,
    check: &Check<'_>,
) -> Result<()> {
    if !response.status().is_success()
        || response.status() != reqwest::StatusCode::OK
        || response.content_length().is_some_and(|n| n != expected)
        || response
            .headers()
            .get("content-encoding")
            .is_some_and(|s| s != "identity")
    {
        return Err(Error::Provider);
    }
    // The declared type is only an additional rejection gate. Actual
    // container sniffing and full sandboxed decoding remain mandatory.
    if discord {
        if let Some(value) = response.headers().get(reqwest::header::CONTENT_TYPE) {
            let mime = value
                .to_str()
                .map_err(|_| Error::Invalid)?
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if !matches!(
                mime.as_str(),
                "video/mp4" | "video/webm" | "application/octet-stream"
            ) {
                return Err(Error::Invalid);
            }
        }
    }
    let mut total = 0;
    let mut buf = [0; 65536];
    loop {
        authorize(gate, check)?;
        let n = response.read(&mut buf).map_err(|_| Error::Provider)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > expected || total > max {
            return Err(Error::Limit);
        }
        out.write_all(&buf[..n])?;
    }
    if total != expected {
        return Err(Error::Invalid);
    }
    Ok(())
}
#[cfg(test)]
mod delta_media_reference_tests {
    use super::*;

    #[test]
    fn exact_resource_shapes() {
        for (raw, provider, id) in [
            (
                "https://clips.twitch.tv/Clip-id",
                Provider::Twitch,
                "Clip-id",
            ),
            (
                "https://www.twitch.tv/creator/clip/Clip-id",
                Provider::Twitch,
                "Clip-id",
            ),
            (
                "https://youtu.be/abcdefghijk",
                Provider::YouTube,
                "abcdefghijk",
            ),
            (
                "https://www.youtube.com/watch?v=abcdefghijk",
                Provider::YouTube,
                "abcdefghijk",
            ),
            (
                "https://www.youtube.com/shorts/abcdefghijk",
                Provider::YouTube,
                "abcdefghijk",
            ),
            (
                "https://www.youtube.com/clip/Clip-token-example",
                Provider::YouTube,
                "Clip-token-example",
            ),
            (
                "https://medal.tv/games/deadlock/clips/Medal-id",
                Provider::Medal,
                "Medal-id",
            ),
        ] {
            let reference = provider_reference(raw).unwrap();
            assert_eq!(reference.provider, provider);
            assert_eq!(reference.source_id, id);
        }
    }

    #[test]
    fn reject_non_resources_and_ambiguous_paths() {
        for raw in [
            "https://twitch.tv/creator",
            "https://twitch.tv/videos/123",
            "https://www.youtube.com/watch?v=abcdefghijk&v=abcdefghijk",
            "https://youtu.be/short",
            "https://www.youtube.com/playlist?list=abc",
            "https://medal.tv/games/other/clips/id",
            "https://clips.twitch.tv/a/../id",
            "https://clips.twitch.tv/%69d",
            "https://clips.twitch.tv/id%2Fother",
            "https://clips.twitch.tv.evil.invalid/id",
            "https://cdn.discordapp.com/attachments/1/2/a.mp4",
        ] {
            assert!(provider_reference(raw).is_err(), "{raw}");
        }
    }
}

#[cfg(test)]
mod response_tests {
    use super::*;
    use crate::{Action, Principal};
    struct Allow;
    impl Gate for Allow {
        fn allowed(&self, _: &Check<'_>) -> Result<()> {
            Ok(())
        }
    }
    #[test]
    fn loopback_response_gates() {
        for (status, mime, encoding, declared, expected, max, success) in [
            ("200 OK", "video/mp4", "identity", 3, 3, 3, true),
            ("200 OK", "text/html", "identity", 3, 3, 3, false),
            ("302 Found", "video/mp4", "identity", 3, 3, 3, false),
            ("200 OK", "video/mp4", "gzip", 3, 3, 3, false),
            ("200 OK", "video/mp4", "identity", 3, 2, 3, false),
            ("200 OK", "video/mp4", "identity", 3, 3, 2, false),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = [0; 4096];
                let _ = stream.read(&mut request).unwrap();
                write!(stream,"HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Encoding: {encoding}\r\nContent-Length: {declared}\r\nLocation: http://127.0.0.1:1/forbidden\r\nConnection: close\r\n\r\nabc").unwrap();
            });
            let client = reqwest::blocking::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap();
            let response = client.get(format!("http://{addr}/fixture")).send().unwrap();
            let principal = Principal {
                guild_id: "123".into(),
                actor_id: "discord:321".into(),
            };
            let check = Check {
                principal: &principal,
                action: Action::Import,
                resource: uuid::Uuid::new_v4(),
                revision: None,
                asset: None,
                lease: None,
            };
            let mut out = Vec::new();
            assert_eq!(
                copy_response(response, true, expected, max, &mut out, &Allow, &check).is_ok(),
                success
            );
            if success {
                assert_eq!(out, b"abc");
            } else {
                assert!(out.is_empty());
            }
            server.join().unwrap();
        }
    }
}
