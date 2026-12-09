use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use reqwest::redirect::Policy;
use reqwest::StatusCode;

pub const LOGIN: &str = "/api/auth/discord/login";
pub const JOIN: &str = "/beitreten/";
pub const BRAND_TOKENS_CSS: &str = "/brand/tokens.css";
pub const BRAND_NAV_CSS: &str = "/brand/nav.css";
pub const BRAND_NAV_JS: &str = "/brand/nav.js";

const INTERVAL: Duration = Duration::from_secs(10 * 60);
const UNKNOWN: u8 = 0;
const PRESENT: u8 = 1;
const MISSING: u8 = 2;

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

const ROUTES: [Route; 5] = [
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
];

static STATE: [AtomicU8; 5] = [
    AtomicU8::new(UNKNOWN),
    AtomicU8::new(UNKNOWN),
    AtomicU8::new(UNKNOWN),
    AtomicU8::new(UNKNOWN),
    AtomicU8::new(UNKNOWN),
];

pub struct MissingRoute {
    pub path: &'static str,
    pub label: &'static str,
}

fn index_of(path: &str) -> Option<usize> {
    ROUTES.iter().position(|route| route.path == path)
}

pub fn failed(path: &str) -> bool {
    index_of(path).is_some_and(|index| STATE[index].load(Ordering::Relaxed) == MISSING)
}

pub fn login_available() -> bool {
    !failed(LOGIN)
}

pub fn join_available() -> bool {
    !failed(JOIN)
}

pub fn checked() -> bool {
    STATE
        .iter()
        .all(|state| state.load(Ordering::Relaxed) != UNKNOWN)
}

pub fn missing() -> Vec<MissingRoute> {
    ROUTES
        .iter()
        .zip(STATE.iter())
        .filter(|(_, state)| state.load(Ordering::Relaxed) == MISSING)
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
            for (route, state) in ROUTES.iter().zip(STATE.iter()) {
                let present = probe(&client, &origin, route).await;
                state.store(if present { PRESENT } else { MISSING }, Ordering::Relaxed);
            }
            tokio::time::sleep(INTERVAL).await;
        }
    });
}

async fn probe(client: &reqwest::Client, origin: &str, route: &Route) -> bool {
    let url = format!("{origin}{}", route.path);
    match client.get(&url).send().await {
        Ok(response) if matches(route.expect, response.status()) => true,
        Ok(response) => {
            tracing::error!(route = route.path, status = %response.status(), "Clip Studio: externe Route fehlt");
            false
        }
        Err(error) => {
            tracing::error!(route = route.path, %error, "Clip Studio: externe Route nicht erreichbar");
            false
        }
    }
}
