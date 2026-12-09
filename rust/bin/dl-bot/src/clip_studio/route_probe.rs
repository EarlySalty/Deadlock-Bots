use std::time::Duration;

use reqwest::redirect::Policy;
use reqwest::StatusCode;

#[derive(Clone, Copy)]
enum Expect {
    Ok,
    Redirect,
}

const ROUTES: [(&str, Expect); 5] = [
    ("/brand/tokens.css", Expect::Ok),
    ("/brand/nav.css", Expect::Ok),
    ("/brand/nav.js", Expect::Ok),
    ("/api/auth/discord/login", Expect::Redirect),
    ("/beitreten/", Expect::Ok),
];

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
        for (route, expect) in ROUTES {
            probe(&client, &origin, route, expect).await;
        }
    });
}

async fn probe(client: &reqwest::Client, origin: &str, route: &str, expect: Expect) {
    let url = format!("{origin}{route}");
    match client.get(&url).send().await {
        Ok(response) if matches(expect, response.status()) => {
            tracing::info!(%url, status = %response.status(), "Clip Studio: externe Route erreichbar");
        }
        Ok(response) => {
            tracing::error!(%url, status = %response.status(), "Clip Studio: externe Route fehlt, siehe docs/community-clips-externe-routen.md");
        }
        Err(error) => {
            tracing::error!(%url, %error, "Clip Studio: externe Route nicht erreichbar, siehe docs/community-clips-externe-routen.md");
        }
    }
}
