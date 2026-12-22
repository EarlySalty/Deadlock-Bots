//! Web-spezifische Konfiguration. ENV-Namen identisch zum Python-Original
//! (public_stats.py / tierlist_public.py), damit dieselbe systemd-Umgebung
//! beide Welten versorgt.

use std::time::Duration;

use dl_core::runtime_config::{
    AGENT_ACCESS_VALIDATE_TIMEOUT_DEFAULT_MS, AGENT_ACCESS_VALIDATE_TIMEOUT_MS_RANGE,
};

pub const AGENT_VALIDATE_TIMEOUT_KEY: &str = "AGENT_ACCESS_VALIDATE_TIMEOUT_MS";
pub const AGENT_VALIDATE_TIMEOUT_DEFAULT_MS: u64 = AGENT_ACCESS_VALIDATE_TIMEOUT_DEFAULT_MS;
pub const AGENT_VALIDATE_TIMEOUT_MIN_MS: u64 = *AGENT_ACCESS_VALIDATE_TIMEOUT_MS_RANGE.start();
pub const AGENT_VALIDATE_TIMEOUT_MAX_MS: u64 = *AGENT_ACCESS_VALIDATE_TIMEOUT_MS_RANGE.end();

#[derive(Debug, Clone)]
pub struct WebConfig {
    /// Session-Secret: PUBLIC_STATS_SESSION_SECRET → SESSIONS_ENCRYPTION_KEY
    pub session_secret: Option<String>,
    /// Secure-Flag für Cookies (PUBLIC_STATS_INSECURE_COOKIE / _COOKIE_SECURE)
    pub cookie_secure: bool,
    /// CORS-Allowlist für /api/public/* und /auth/* (PUBLIC_STATS_CORS_ORIGINS)
    pub cors_origins: Vec<String>,
    /// Interne Dashboard-Basis-URL (DASHBOARD_INTERNAL_API_BASE)
    pub dashboard_base: String,
    /// Token fürs OAuth-Relay: TURNIER_… → MAIN_BOT_… → TWITCH_…
    pub relay_token: Option<String>,
    /// Token für validate-session (der Endpunkt prüft spezifisch das Twitch-Token)
    pub twitch_token: Option<String>,
    /// Öffentliche Callback-URL des Stats-Auth-Flows (PUBLIC_STATS_CALLBACK_URL)
    pub stats_callback_url: String,
    /// Bind-Hosts (Python: PUBLIC_STATS_HOST env; Tierlist hardcoded 127.0.0.1)
    pub stats_host: String,
    pub tierlist_host: String,
    /// Verzeichnis mit activity_stats.html + rank_icons/ (DL_STATIC_DIR;
    /// Default zeigt auf das Bestands-Verzeichnis des Python-Originals)
    pub static_dir: String,
    /// Tierlist-Refresh-Loop aktiv? (DL_TIERLIST_REFRESH; beim Parallel-Test
    /// gegen die Prod-DB ausschalten, sonst schreiben zwei Welten Snapshots)
    pub tierlist_refresh_enabled: bool,
    pub agent_validate_timeout: Duration,
}

impl WebConfig {
    pub fn from_env() -> Self {
        Self::from_lookup(dl_core::runtime_config::lookup)
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let get = |key: &str| -> Option<String> {
            lookup(key)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };

        // Semantik wie public_stats._env_flag: gesetzt → Wert ∈ {1,true,yes,on};
        // nicht gesetzt → Default.
        let flag = |key: &str, default: bool| -> bool {
            match lookup(key) {
                None => default,
                Some(raw) => matches!(
                    raw.trim().to_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                ),
            }
        };

        let cookie_secure = if flag("PUBLIC_STATS_INSECURE_COOKIE", false) {
            false
        } else {
            flag("PUBLIC_STATS_COOKIE_SECURE", true)
        };

        let cors_origins = match get("PUBLIC_STATS_CORS_ORIGINS") {
            Some(csv) => csv
                .split(',')
                .map(|s| s.trim().trim_end_matches('/').to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            None => default_cors_origins(),
        };

        let agent_validate_timeout_ms = match lookup(AGENT_VALIDATE_TIMEOUT_KEY) {
            None => AGENT_VALIDATE_TIMEOUT_DEFAULT_MS,
            Some(raw) => match raw.trim().parse::<u64>() {
                Ok(ms) if AGENT_ACCESS_VALIDATE_TIMEOUT_MS_RANGE.contains(&ms) => ms,
                _ => {
                    tracing::warn!(
                        key = AGENT_VALIDATE_TIMEOUT_KEY,
                        default_ms = AGENT_VALIDATE_TIMEOUT_DEFAULT_MS,
                        min_ms = AGENT_VALIDATE_TIMEOUT_MIN_MS,
                        max_ms = AGENT_VALIDATE_TIMEOUT_MAX_MS,
                        "invalid agent validate timeout; using default"
                    );
                    AGENT_VALIDATE_TIMEOUT_DEFAULT_MS
                }
            },
        };

        Self {
            session_secret: get("PUBLIC_STATS_SESSION_SECRET")
                .or_else(|| get("SESSIONS_ENCRYPTION_KEY")),
            cookie_secure,
            cors_origins,
            dashboard_base: get("DASHBOARD_INTERNAL_API_BASE")
                .unwrap_or_else(|| "http://127.0.0.1:8766".to_string()),
            relay_token: get("TURNIER_INTERNAL_API_TOKEN")
                .or_else(|| get("MAIN_BOT_INTERNAL_TOKEN"))
                .or_else(|| get("TWITCH_INTERNAL_API_TOKEN")),
            twitch_token: get("TWITCH_INTERNAL_API_TOKEN"),
            stats_callback_url: get("PUBLIC_STATS_CALLBACK_URL").unwrap_or_else(|| {
                "https://deutsche-deadlock-community.de/aktivitaet/auth/discord/complete"
                    .to_string()
            }),
            stats_host: get("PUBLIC_STATS_HOST").unwrap_or_else(|| "127.0.0.1".to_string()),
            tierlist_host: get("TIERLIST_PUBLIC_HOST").unwrap_or_else(|| "127.0.0.1".to_string()),
            static_dir: get("DL_STATIC_DIR").unwrap_or_else(|| "service/static".to_string()),
            tierlist_refresh_enabled: flag("DL_TIERLIST_REFRESH", true),
            agent_validate_timeout: Duration::from_millis(agent_validate_timeout_ms),
        }
    }
}

fn default_cors_origins() -> Vec<String> {
    let mut origins = Vec::new();
    for port in 5173..=5175 {
        origins.push(format!("http://localhost:{port}"));
        origins.push(format!("http://127.0.0.1:{port}"));
    }
    origins
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn defaults() {
        let cfg = WebConfig::from_lookup(|_| None);
        assert!(cfg.session_secret.is_none());
        assert!(cfg.cookie_secure);
        assert_eq!(cfg.cors_origins.len(), 6);
        assert_eq!(cfg.dashboard_base, "http://127.0.0.1:8766");
        assert_eq!(cfg.stats_host, "127.0.0.1");
        assert!(cfg.tierlist_refresh_enabled);
        assert_eq!(
            cfg.agent_validate_timeout,
            Duration::from_millis(AGENT_VALIDATE_TIMEOUT_DEFAULT_MS)
        );
    }

    #[test]
    fn agent_validate_timeout_reaches_from_bot_config_and_warns_on_invalid() {
        use std::sync::{Arc, Mutex};
        use tracing::field::{Field, Visit};
        use tracing::span::{Attributes, Id, Record};
        use tracing::{Event, Level, Metadata, Subscriber};

        #[derive(Default)]
        struct Capture(Arc<Mutex<Vec<(Level, String)>>>);

        struct Collector(String);
        impl Visit for Collector {
            fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
                if !self.0.is_empty() {
                    self.0.push(' ');
                }
                self.0.push_str(&format!("{}={value:?}", field.name()));
            }
        }

        impl Subscriber for Capture {
            fn enabled(&self, _: &Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, _: &Attributes<'_>) -> Id {
                Id::from_u64(1)
            }
            fn record(&self, _: &Id, _: &Record<'_>) {}
            fn record_follows_from(&self, _: &Id, _: &Id) {}
            fn event(&self, event: &Event<'_>) {
                let mut collector = Collector(String::new());
                event.record(&mut collector);
                self.0
                    .lock()
                    .expect("lock")
                    .push((*event.metadata().level(), collector.0));
            }
            fn enter(&self, _: &Id) {}
            fn exit(&self, _: &Id) {}
        }

        let bot_cfg = dl_core::bot_config::BotConfig::parse(
            "schema_version=1\n[runtime.web]\nagent_validate_timeout_ms=1500\n",
        )
        .expect("bot config");
        let events = Arc::new(Mutex::new(Vec::new()));
        let subscriber = Capture(Arc::clone(&events));
        let expected_ms = 1_500;
        let cfg = tracing::subscriber::with_default(subscriber, || {
            WebConfig::from_lookup(|k| bot_cfg.runtime_value(k))
        });
        assert_eq!(
            cfg.agent_validate_timeout,
            Duration::from_millis(expected_ms)
        );
        assert!(events.lock().expect("lock").is_empty());

        for invalid in ["0", "50", "30001", "secret-raw-bad-val", ""] {
            let captured = Arc::new(Mutex::new(Vec::new()));
            let subscriber = Capture(Arc::clone(&captured));
            let map = HashMap::from([(AGENT_VALIDATE_TIMEOUT_KEY, invalid)]);
            let cfg = tracing::subscriber::with_default(subscriber, || {
                WebConfig::from_lookup(|k| map.get(k).map(|v| v.to_string()))
            });
            assert_eq!(
                cfg.agent_validate_timeout,
                Duration::from_millis(AGENT_VALIDATE_TIMEOUT_DEFAULT_MS),
                "invalid value {invalid}"
            );
            let logged = captured.lock().expect("lock");
            assert_eq!(logged.len(), 1, "expected 1 warn for {invalid}");
            assert_eq!(logged[0].0, Level::WARN);
            assert!(
                logged[0].1.contains(AGENT_VALIDATE_TIMEOUT_KEY),
                "missing key in warn: {}",
                logged[0].1
            );
            if invalid.len() > 2 {
                assert!(
                    !logged[0].1.contains(invalid),
                    "raw value leaked in warn: {}",
                    logged[0].1
                );
            }
        }
    }

    #[test]
    fn insecure_cookie_flag_gewinnt() {
        let map = HashMap::from([
            ("PUBLIC_STATS_INSECURE_COOKIE", "1"),
            ("PUBLIC_STATS_COOKIE_SECURE", "1"),
        ]);
        let cfg = WebConfig::from_lookup(|k| map.get(k).map(|v| v.to_string()));
        assert!(!cfg.cookie_secure);
    }

    #[test]
    fn token_fallback_kette() {
        let map = HashMap::from([("TWITCH_INTERNAL_API_TOKEN", "tw-token")]);
        let cfg = WebConfig::from_lookup(|k| map.get(k).map(|v| v.to_string()));
        assert_eq!(cfg.relay_token.as_deref(), Some("tw-token"));
        assert_eq!(cfg.twitch_token.as_deref(), Some("tw-token"));

        let map = HashMap::from([
            ("TURNIER_INTERNAL_API_TOKEN", "turnier"),
            ("TWITCH_INTERNAL_API_TOKEN", "tw"),
        ]);
        let cfg = WebConfig::from_lookup(|k| map.get(k).map(|v| v.to_string()));
        assert_eq!(cfg.relay_token.as_deref(), Some("turnier"));
        assert_eq!(cfg.twitch_token.as_deref(), Some("tw"));
    }

    #[test]
    fn cors_csv_wird_geparst() {
        let map = HashMap::from([(
            "PUBLIC_STATS_CORS_ORIGINS",
            "https://a.example, https://b.example/ ,",
        )]);
        let cfg = WebConfig::from_lookup(|k| map.get(k).map(|v| v.to_string()));
        assert_eq!(
            cfg.cors_origins,
            vec!["https://a.example", "https://b.example"]
        );
    }
}
