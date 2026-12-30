use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::FromRow;
use sqlx::PgPool;

use crate::analytics::server_guild;
use crate::web::{err_text, ok_json, DashboardApp};

macro_rules! ledger_week {
    () => {
        "WITH week AS (SELECT * FROM bot.ai_decision_ledger WHERE decided_at >= $1 AND decided_at < $2 AND (guild_id = $3 OR guild_id IS NULL)) "
    };
}

#[derive(Debug, FromRow)]
struct ReportRow {
    period_start: DateTime<Utc>,
    period_end: DateTime<Utc>,
    report_text: String,
    kpis: Value,
}

#[derive(Debug, FromRow, Serialize)]
struct LedgerAgg {
    source: String,
    decision: String,
    count: i64,
}

#[derive(Debug, FromRow, Serialize)]
struct ReasonAgg {
    source: String,
    reason: String,
    count: i64,
}

pub async fn overview(
    State(app): State<DashboardApp>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = app.guard_full(&headers).await {
        return resp;
    }
    let guild = match server_guild(&params) {
        Ok(guild) => guild,
        Err(resp) => return resp,
    };
    match load_overview(app.pool(), guild).await {
        Ok(data) => ok_json(data),
        Err(resp) => resp,
    }
}

pub(crate) async fn load_overview(pool: &PgPool, guild: i64) -> Result<Value, Response> {
    let now = Utc::now();
    let start = now - Duration::days(7);

    let report = sqlx::query_as::<_, ReportRow>(
        "SELECT period_start, period_end, report_text, kpis
           FROM bot.brain_reports
          ORDER BY created_at DESC
          LIMIT 1",
    )
    .fetch_optional(pool);
    let (report, ledger, top_reasons) = tokio::join!(
        report,
        load_ledger(pool, guild, start, now),
        load_reasons(pool, guild, start, now),
    );
    let report = match report {
        Ok(row) => row,
        Err(err) => {
            tracing::error!(%err, "bot.brain_reports konnte nicht gelesen werden");
            return Err(err_text(
                500,
                "Die Daten konnten nicht geladen werden. Bitte versuche es später erneut.",
            ));
        }
    };

    let ledger = match ledger {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(%err, "bot.ai_decision_ledger konnte nicht aggregiert werden");
            return Err(err_text(
                500,
                "Die Daten konnten nicht geladen werden. Bitte versuche es später erneut.",
            ));
        }
    };
    let top_reasons = match top_reasons {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(%err, "bot.ai_decision_ledger Gründe unlesbar");
            return Err(err_text(
                500,
                "Die Daten konnten nicht geladen werden. Bitte versuche es später erneut.",
            ));
        }
    };

    let report_stale = report
        .as_ref()
        .is_none_or(|r| now - r.period_end > Duration::days(8));
    let effectiveness = match load_effectiveness(pool, guild, start, now).await {
        Ok(value) => value,
        Err(err) => {
            tracing::error!(%err, "Zweitgehirn-Wirkungsübersicht nicht lesbar");
            return Err(err_text(
                500,
                "Zweitgehirn-Auswertung konnte nicht geladen werden",
            ));
        }
    };
    let report = report.map(|r| {
        json!({
            "period_start": r.period_start.to_rfc3339(),
            "period_end": r.period_end.to_rfc3339(),
            "report_text": r.report_text,
            "kpis": r.kpis,
        })
    });
    Ok(json!({
        "report": report,
        "ledger_week": ledger,
        "top_reasons": top_reasons,
        "report_stale": report_stale,
        "effectiveness_week": effectiveness,
    }))
}

async fn load_effectiveness(
    pool: &PgPool,
    guild: i64,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar(concat!(
        ledger_week!(),
        "SELECT jsonb_build_object(
            'period_start', $1::timestamptz, 'period_end', $2::timestamptz,
            'decisions', count(*),
            'shadow_decisions', count(*) FILTER (WHERE action_taken = 'shadow'),
            'snapshots_created', count(*) FILTER (WHERE action_taken = 'snapshot_created'),
            'measured_outcomes', count(*) FILTER (WHERE outcome IN ('met', 'not_met')),
            'successful_outcomes', count(*) FILTER (WHERE outcome = 'met'))
         FROM week"
    ))
    .bind(start)
    .bind(end)
    .bind(guild)
    .fetch_one(pool)
    .await
}

async fn load_ledger(
    pool: &PgPool,
    guild: i64,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Vec<LedgerAgg>, sqlx::Error> {
    sqlx::query_as::<_, LedgerAgg>(concat!(
        ledger_week!(),
        "SELECT source, decision, COUNT(*)::BIGINT AS count
           FROM week
          GROUP BY source, decision
          ORDER BY source, decision"
    ))
    .bind(start)
    .bind(end)
    .bind(guild)
    .fetch_all(pool)
    .await
}

async fn load_reasons(
    pool: &PgPool,
    guild: i64,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Vec<ReasonAgg>, sqlx::Error> {
    sqlx::query_as::<_, ReasonAgg>(concat!(
        ledger_week!(),
        "SELECT source, reason, count FROM (
           SELECT source, reason, COUNT(*)::BIGINT AS count,
                  ROW_NUMBER() OVER (PARTITION BY source ORDER BY COUNT(*) DESC, reason) AS rn
             FROM week
            GROUP BY source, reason
         ) ranked
         WHERE rn <= 5
         ORDER BY source, count DESC, reason"
    ))
    .bind(start)
    .bind(end)
    .bind(guild)
    .fetch_all(pool)
    .await
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use axum::body::{to_bytes, Body};
    use axum::http::{header, Request, StatusCode};
    use serde_json::Value;
    use tower::ServiceExt;

    use super::*;
    use crate::authority::{MemberAccessInfo, MemberLookup};
    use crate::config::{AccessLevel, DashboardConfig};
    use crate::names::NameResolver;
    use crate::now_unix_f64;
    use crate::web::{router, SESSION_COOKIE};

    #[tokio::test]
    async fn zeilen_ohne_server_bleiben_unter_jedem_server_sichtbar(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = crate::db::test_pool().await?;
        sqlx::raw_sql(
            "INSERT INTO bot.ai_decision_ledger
            (decided_at, guild_id, source, input_summary, decision, reason, action_taken)
            VALUES
                (now(), NULL, 'loader', '', 'error', 'lade_t1:fehler', 'shadow'),
                (now(), 1, 'eins', '', 'yes', 'ok', 'shadow'),
                (now(), 2, 'zwei', '', 'yes', 'ok', 'shadow');",
        )
        .execute(db.pool())
        .await?;

        for (guild, own) in [(1, "eins"), (2, "zwei")] {
            let data = load_overview(db.pool(), guild)
                .await
                .map_err(|response| format!("Status {}", response.status()))?;
            for field in ["ledger_week", "top_reasons"] {
                let mut sources: Vec<&str> = data[field]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| row["source"].as_str())
                    .collect();
                sources.sort_unstable();
                let mut expected = [own, "loader"];
                expected.sort_unstable();
                assert_eq!(sources, expected, "{field} für {guild}");
            }
            assert_eq!(data["effectiveness_week"]["decisions"], 2, "{guild}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn shadow_und_treffen_sind_keine_ausgefuehrten_aktionen(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = crate::db::test_pool().await?;
        sqlx::raw_sql(
            "INSERT INTO bot.ai_decision_ledger
            (decided_at, guild_id, source, input_summary, decision, reason, action_taken, outcome)
            VALUES
                (now(), 1, 'test', '', 'yes', '', 'shadow', 'met'),
                (now(), 1, 'test', '', 'yes', '', 'shadow', 'not_met'),
                (now(), 1, 'test', '', 'yes', '', 'snapshot_created', NULL),
                (now(), 2, 'test', '', 'yes', '', 'shadow', 'met'),
                (now() - interval '10 days', 1, 'test', '', 'yes', '', 'shadow', 'met');",
        )
        .execute(db.pool())
        .await?;
        let now = Utc::now();
        let result = load_effectiveness(db.pool(), 1, now - Duration::days(7), now).await?;
        assert_eq!(result["decisions"], 3);
        assert_eq!(result["shadow_decisions"], 2);
        assert_eq!(result["snapshots_created"], 1);
        assert_eq!(result["measured_outcomes"], 2);
        assert_eq!(result["successful_outcomes"], 1);
        assert!(result.get("executed_actions").is_none());
        Ok(())
    }

    struct NoMemberLookup;

    #[async_trait::async_trait]
    impl MemberLookup for NoMemberLookup {
        async fn member_access(
            &self,
            _guild_id: Option<u64>,
            _user_id: u64,
        ) -> Option<MemberAccessInfo> {
            None
        }
    }

    struct NoNameResolver;

    #[async_trait::async_trait]
    impl NameResolver for NoNameResolver {
        async fn resolve(&self, _user_ids: &[u64]) -> HashMap<u64, String> {
            HashMap::new()
        }
    }

    async fn test_app(
        db: &dl_central_db::TestDb,
    ) -> Result<axum::Router, Box<dyn std::error::Error>> {
        let cfg = DashboardConfig::from_lookup(|key| match key {
            "DISCORD_OAUTH_CLIENT_ID" => Some("id".to_string()),
            "DISCORD_OAUTH_CLIENT_SECRET" => Some("secret".to_string()),
            _ => None,
        });
        let app = DashboardApp::new(
            cfg,
            db.pool().clone(),
            Arc::new(NoMemberLookup),
            Arc::new(NoNameResolver),
        )
        .await?;
        Ok(router(app))
    }

    fn auth_request(
        method: &str,
        uri: &str,
        session_id: &str,
        csrf: &str,
        body: Value,
    ) -> Result<Request<Body>, axum::http::Error> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                header::ORIGIN,
                "https://admin.deutsche-deadlock-community.de",
            )
            .header("X-CSRF-Token", csrf)
            .header(header::COOKIE, format!("{SESSION_COOKIE}={session_id}"))
            .body(Body::from(body.to_string()))
    }

    #[tokio::test]
    #[ignore = "benötigt CENTRAL_TEST_DSN"]
    async fn overview_verlangt_vollzugriff() -> Result<(), Box<dyn std::error::Error>> {
        let db = crate::db::test_pool().await?;
        let app = test_app(&db).await?;
        let response = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/brain/overview")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        Ok(())
    }

    #[tokio::test]
    async fn turnier_only_sieht_keine_internen_brain_daten(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = crate::db::test_pool().await?;
        let now = now_unix_f64();
        dl_central_db::kv::set(
            db.pool(),
            "dl_dashboard_admin_session",
            "limited",
            &json!({
                "user_id": 42, "username": "limited", "display_name": "Limited",
                "reason": "test", "access_level": AccessLevel::TurnierOnly.as_str(),
                "csrf_token": "test-csrf", "created_at": now, "last_seen_at": now,
                "expires_at": now + 3600.0,
            })
            .to_string(),
        )
        .await?;
        let app = test_app(&db).await?;
        let response = app
            .oneshot(auth_request(
                "GET",
                "/api/brain/overview",
                "limited",
                "test-csrf",
                json!({}),
            )?)
            .await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "benötigt CENTRAL_TEST_DSN"]
    async fn overview_liefert_keine_feeder_daten_mehr() -> Result<(), Box<dyn std::error::Error>> {
        let db = crate::db::test_pool().await?;
        let now = now_unix_f64();
        dl_central_db::kv::set(
            db.pool(),
            "dl_dashboard_admin_session",
            "full",
            &json!({
                "user_id": 42, "username": "admin", "display_name": "Admin",
                "reason": "test", "access_level": AccessLevel::Full.as_str(),
                "csrf_token": "test-csrf", "created_at": now, "last_seen_at": now,
                "expires_at": now + 3600.0,
            })
            .to_string(),
        )
        .await?;
        let app = test_app(&db).await?;
        let response = app
            .oneshot(auth_request(
                "GET",
                "/api/brain/overview",
                "full",
                "test-csrf",
                json!({}),
            )?)
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await?)?;
        for key in [
            "feeder_runs",
            "feeder_stale",
            "schema_missing",
            "plan_usage",
        ] {
            assert!(body.get(key).is_none(), "{key}");
        }
        assert!(body.get("effectiveness_week").is_some());
        Ok(())
    }
}
