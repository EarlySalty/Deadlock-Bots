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
pub fn discord_original(raw: &str, attachment_id: &str) -> Result<Url> {
    if !snowflake(attachment_id) {
        return Err(Error::Invalid);
    }
    let (p, u) = provider_link(raw)?;
    let segments: Vec<_> = u.path_segments().ok_or(Error::Invalid)?.collect();
    if p != Provider::Discord
        || segments.len() != 4
        || segments[0] != "attachments"
        || !snowflake(segments[1])
        || segments[2] != attachment_id
        || segments[3].is_empty()
        || segments[3].contains('%')
            && (segments[3].to_ascii_lowercase().contains("%2f")
                || segments[3].to_ascii_lowercase().contains("%5c"))
    {
        return Err(Error::Invalid);
    }
    // media.discordapp.net may transform content; originals only from CDN.
    if u.host_str() != Some("cdn.discordapp.com") {
        return Err(Error::Provider);
    }
    Ok(u)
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
        let mut response = client
            .get(url)
            .header("Accept-Encoding", "identity")
            .send()
            .map_err(|_| Error::Provider)?;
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
}
