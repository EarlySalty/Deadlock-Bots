use std::future::Future;
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::web::DashboardApp;

const PART_TIME_LIMIT: Duration = Duration::from_secs(3);
const OVERVIEW_MEMBER_EVENTS: i64 = 50;

#[derive(Clone, Copy)]
pub(crate) struct PageRights {
    pub(crate) read: bool,
    pub(crate) full: bool,
}

pub(crate) async fn load(app: &DashboardApp, rights: PageRights) -> Value {
    let (
        server_stats,
        member_events,
        voice_history,
        clips,
        scrims,
        scrim_defaults,
        scrim_runtime,
        brain,
    ) = tokio::join!(
        part("server_stats", rights.read, async {
            crate::server_stats::load_server_stats(app, None).await.ok()
        }),
        part("member_events", rights.read, async {
            crate::analytics::load_member_events(app.pool(), None, None, OVERVIEW_MEMBER_EVENTS)
                .await
                .map_err(|err| tracing::error!(%err, "Mitglieder-Ereignisse laden fehlgeschlagen"))
                .ok()
        }),
        part("voice_history", rights.read, async {
            crate::analytics::load_overview_voice(app.pool())
                .await
                .map_err(|err| tracing::error!(%err, "Voice-Verlauf laden fehlgeschlagen"))
                .ok()
        }),
        part("clips", rights.full, async {
            crate::clips::load_counts(app.pool())
                .await
                .map_err(|err| tracing::error!(%err, "Clip-Zahlen laden fehlgeschlagen"))
                .ok()
                .map(|counts| json!(counts))
        }),
        part("scrims", rights.full, async {
            crate::scrims::load_overview(app.pool(), app.lagebild_enabled())
                .await
                .map_err(|err| tracing::error!(%err, "scrims_overview fehlgeschlagen"))
                .ok()
        }),
        part("scrim_defaults", rights.full, async {
            crate::scrims::load_match_request_defaults(app.pool())
                .await
                .map_err(
                    |err| tracing::error!(%err, "Scrim-Slot-Presets konnten nicht geladen werden"),
                )
                .ok()
        }),
        part("scrim_runtime", rights.full, async {
            crate::scrims::load_runtime_control(app.pool())
                .await
                .map_err(|err| tracing::error!(%err, "scrim_runtime_control fehlgeschlagen"))
                .ok()
        }),
        part("brain", rights.full, async {
            crate::brain::load_overview(app.pool()).await.ok()
        }),
    );
    let parts: Map<String, Value> = [
        ("server_stats", server_stats),
        ("member_events", member_events),
        ("voice_history", voice_history),
        ("clips", clips),
        ("scrims", scrims),
        ("scrim_defaults", scrim_defaults),
        ("scrim_runtime", scrim_runtime),
        ("brain", brain),
    ]
    .into_iter()
    .filter_map(|(name, value)| value.map(|value| (name.to_string(), value)))
    .collect();
    Value::Object(parts)
}

async fn part(
    name: &'static str,
    allowed: bool,
    load: impl Future<Output = Option<Value>>,
) -> Option<Value> {
    if !allowed {
        return None;
    }
    match tokio::time::timeout(PART_TIME_LIMIT, load).await {
        Ok(value) => value,
        Err(_) => {
            tracing::warn!(part = name, "Seitendaten: Zeitlimit überschritten");
            None
        }
    }
}

pub(crate) fn script_json(value: &Value) -> String {
    value
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}
