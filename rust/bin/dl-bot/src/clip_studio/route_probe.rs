use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use reqwest::redirect::Policy;
use reqwest::StatusCode;

pub const LOGIN: &str = "/api/auth/discord/login";
pub const JOIN: &str = "/beitreten/";
pub const IMPRINT: &str = "/twitch/impressum";
pub const PRIVACY: &str = "/twitch/datenschutz";
pub const BRAND_TOKENS_CSS: &str = "/brand/tokens.css";
pub const BRAND_NAV_CSS: &str = "/brand/nav.css";
pub const BRAND_NAV_JS: &str = "/brand/nav.js";
pub const BRAND_WORLD_CSS: &str = "/brand/world.css";
pub const BRAND_FAVICON: &str = "/brand/logo/favicon-64.png";

const INTERVAL: Duration = Duration::from_secs(10 * 60);
const ATTEMPTS: u32 = 3;
const BACKOFF: Duration = Duration::from_secs(5);
const FAILED_PASSES: u32 = 3;

#[derive(Clone, Copy)]
enum Expect {
    Ok,
    Redirect,
}

struct Route {
    path: &'static str,
    label: &'static str,
    expect: Expect,
}

const ROUTES: [Route; 6] = [
    Route {
        path: LOGIN,
        label: "Discord-Anmeldung",
        expect: Expect::Redirect,
    },
    Route {
        path: JOIN,
        label: "Seite zum Server-Beitritt",
        expect: Expect::Ok,
    },
    Route {
        path: BRAND_TOKENS_CSS,
        label: "Marken-Farben",
        expect: Expect::Ok,
    },
    Route {
        path: BRAND_NAV_CSS,
        label: "Navigation (Stil)",
        expect: Expect::Ok,
    },
    Route {
        path: BRAND_NAV_JS,
        label: "Navigation (Skript)",
        expect: Expect::Ok,
    },
    Route {
        path: BRAND_WORLD_CSS,
        label: "Seitengestaltung",
        expect: Expect::Ok,
    },
];

static FAILURES: [AtomicU32; 6] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];

pub struct MissingRoute {
    pub path: &'static str,
    pub label: &'static str,
}

pub fn missing() -> Vec<MissingRoute> {
    ROUTES
        .iter()
        .zip(FAILURES.iter())
        .filter(|(_, failures)| failures.load(Ordering::Relaxed) >= FAILED_PASSES)
        .map(|(route, _)| MissingRoute {
            path: route.path,
            label: route.label,
        })
        .collect()
}

fn matches(expect: Expect, status: StatusCode) -> bool {
    match expect {
        Expect::Ok => status.is_success(),
        Expect::Redirect => status.is_redirection(),
    }
}

pub fn spawn(origin: String, timeout: Duration) {
    tokio::spawn(async move {
        let client = match reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_millis(
                dl_core::runtime_config::HTTP_CONNECT_TIMEOUT_MS,
            ))
            .timeout(timeout)
            .redirect(Policy::none())
            .build()
        {
            Ok(client) => client,
            Err(error) => {
                tracing::error!(%error, "Clip Studio: Routenprüfung nicht gestartet");
                return;
            }
        };
        loop {
            for (route, failures) in ROUTES.iter().zip(FAILURES.iter()) {
                record(
                    route,
                    failures,
                    probe_with_retries(&client, &origin, route).await,
                );
            }
            tokio::time::sleep(INTERVAL).await;
        }
    });
}

fn record(route: &Route, failures: &AtomicU32, present: bool) {
    if present {
        failures.store(0, Ordering::Relaxed);
        return;
    }
    let count = failures.fetch_add(1, Ordering::Relaxed).saturating_add(1);
    if count == FAILED_PASSES {
        tracing::error!(
            route = route.path,
            passes = count,
            "Clip Studio: externe Route fehlt dauerhaft"
        );
    }
}

async fn probe_with_retries(client: &reqwest::Client, origin: &str, route: &Route) -> bool {
    for attempt in 1..=ATTEMPTS {
        if probe(client, origin, route).await {
            return true;
        }
        if attempt < ATTEMPTS {
            tokio::time::sleep(BACKOFF * attempt).await;
        }
    }
    false
}

async fn probe(client: &reqwest::Client, origin: &str, route: &Route) -> bool {
    let url = format!("{origin}{}", route.path);
    match client.get(&url).send().await {
        Ok(response) if matches(route.expect, response.status()) => true,
        Ok(response) => {
            tracing::warn!(route = route.path, status = %response.status(), "Clip Studio: externe Route antwortet falsch");
            false
        }
        Err(error) => {
            tracing::warn!(route = route.path, %error, "Clip Studio: externe Route nicht erreichbar");
            false
        }
    }
}
