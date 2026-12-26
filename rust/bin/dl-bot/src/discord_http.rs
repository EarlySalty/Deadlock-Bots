use std::{sync::Arc, time::Duration};

use dl_core::runtime_config::{
    DISCORD_CLIENT_TIMEOUT_MS, HTTP_CONNECT_TIMEOUT_MS, HTTP_POOL_IDLE_TIMEOUT_MS,
};
use dl_discord::DiscordAdapter;
use serenity::http::{Http, HttpBuilder};

const CONNECT_TIMEOUT: Duration = Duration::from_millis(HTTP_CONNECT_TIMEOUT_MS);
const REQUEST_TIMEOUT: Duration = Duration::from_millis(DISCORD_CLIENT_TIMEOUT_MS);
const POOL_IDLE_TIMEOUT: Duration = Duration::from_millis(HTTP_POOL_IDLE_TIMEOUT_MS);

pub fn adapter(token: &str) -> Arc<DiscordAdapter> {
    DiscordAdapter::with_clients(timed(token), Some(build(token, None)))
}

pub fn timed(token: &str) -> Http {
    build(token, Some(REQUEST_TIMEOUT))
}

fn build(token: &str, request_timeout: Option<Duration>) -> Http {
    let mut client = reqwest::Client::builder()
        .use_rustls_tls()
        .connect_timeout(CONNECT_TIMEOUT)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT);
    if let Some(request_timeout) = request_timeout {
        client = client.timeout(request_timeout);
    }
    match client.build() {
        Ok(client) => HttpBuilder::new(token).client(client).build(),
        Err(err) => {
            tracing::error!(%err, "Discord-HTTP-Client mit Zeitlimits nicht baubar");
            Http::new(token)
        }
    }
}
