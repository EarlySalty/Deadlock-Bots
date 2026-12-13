use serenity::all::{Http, RoleId};
use sqlx::PgPool;

pub const VIP_ROLE_ID: u64 = 1_304_416_311_383_818_240;
pub const BOOSTER_ROLE_ID: u64 = 1_414_182_925_460_836_443;
pub const SUPPORTER_ROLE_ID: u64 = 1_483_135_384_098_570_363;
pub const ROLES: [u64; 3] = [VIP_ROLE_ID, BOOSTER_ROLE_ID, SUPPORTER_ROLE_ID];

pub fn newly_supporting(before: &[RoleId], after: &[RoleId]) -> Option<u64> {
    if before.iter().any(|r| ROLES.contains(&r.get())) {
        return None;
    }
    after.iter().map(|r| r.get()).find(|r| ROLES.contains(r))
}

pub const WELCOME: &str = "Hey, ein fettes Danke für deine Unterstützung ❤️

Du hilfst direkt dabei mit, den Server, die Bots, die Website und unsere ganzen Community-Projekte am Laufen zu halten.

**Worauf du ab sofort Zugriff hast:**

**VIP & Supporter Bereich**
In <#1304416200410796073> und im Voice <#1304416228093329449> hast du deinen eigenen Bereich zum entspannten Quatschen, Zocken und Austauschen.

**Turnier-Chat**
In <#1474543558793887937> kannst du rund um Turniere und Casts direkt mitlesen und mitschreiben.

**Mit Streamern zocken & Streamer-Area**
Als vertrauenswürdiges Mitglied kannst du direkt in <#1326984426906714236> und <#1569397094840672436> joinen und mit den Streamern zusammen zocken. Außerdem kannst du in <#1428062025145385111> und <#1318329964713611385> mit reinschauen und sehen, was wir für die Streamer bauen. Kleiner Hinweis für die Streamer-VCs: Schau kurz, ob gerade ein Platz frei ist oder frag entspannt rein, wenn ein Stream läuft.

**Hinter die Kulissen**
Wenn neue Features, Community-Clips oder neue Ideen anstehen, bekommst du hier früh Einblick und kannst mitreden.

**Kleiner Discord-Tipp:** Falls dir einer der Kanäle links nicht direkt angezeigt wird, aktiviere ihn oben unter **Kanäle & Rollen** oder klicke in den Server-Einstellungen auf **Alle Kanäle anzeigen**.

Viel Spaß und nochmal danke, dass du den Server unterstützt! ❤️";

pub async fn send(pool: &PgPool, http: &Http, user_id: u64, role: u64) -> Result<(), String> {
    send_inner(pool, http, user_id, role)
        .await
        .map_err(|e| e.to_string())
}

async fn send_inner(
    pool: &PgPool,
    http: &Http,
    user_id: u64,
    role: u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let id = i64::try_from(user_id)?;
    let mut tx = pool.begin().await?;
    dl_central_db::lock_user_privacy(&mut tx, id).await?;
    sqlx::query("SELECT core.dm_suppression_lock($1)")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if dl_central_db::dm_optout::lookup_dm_in_transaction(&mut tx, id).await? {
        return Ok(());
    }
    let claimed = sqlx::query("INSERT INTO core.supporter_welcome_dms(user_id, trigger_role, status) VALUES ($1, $2, 'claimed') ON CONFLICT DO NOTHING")
        .bind(id).bind(role.to_string()).execute(&mut *tx).await?.rows_affected() == 1;
    tx.commit().await?;
    if !claimed {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    dl_central_db::lock_user_privacy(&mut tx, id).await?;
    sqlx::query("SELECT core.dm_suppression_lock($1)")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if dl_central_db::dm_optout::lookup_dm_in_transaction(&mut tx, id).await? {
        return Ok(());
    }
    let present: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM core.supporter_welcome_dms WHERE user_id=$1)",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if !present {
        return Ok(());
    }
    let timeout =
        std::time::Duration::from_millis(dl_core::runtime_config::DISCORD_CALL_TIMEOUT_MS);
    let outcome = tokio::time::timeout(timeout, async {
        let channel = crate::dm_gate::open_proactive_dm_under_lock(&mut tx, http, user_id).await?;
        let mut body = serde_json::json!({"content": WELCOME, "allowed_mentions": {"parse": []}})
            .as_object()
            .cloned()
            .ok_or_else(|| std::io::Error::other("Invalid DM body"))?;
        crate::dm_gate::attach_optout_button(&mut body);
        http.send_message(channel, Vec::new(), &body).await?;
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await;
    let status = match &outcome {
        Ok(Ok(())) => "sent",
        Ok(Err(error)) if error.downcast_ref::<serenity::Error>().or_else(|| error.downcast_ref::<crate::dm_gate::DmError>().and_then(|e| e.discord())).is_some_and(|e| matches!(e, serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(r)) if r.status_code.as_u16() == 403 || r.error.code == 50007)) => "dm_closed",
        _ => "failed",
    };
    sqlx::query("UPDATE core.supporter_welcome_dms SET status=$2 WHERE user_id=$1")
        .bind(id)
        .bind(status)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    if status == "failed" {
        return Err("Supporter welcome delivery failed; claim retained".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_supporting_role_only() {
        for role in ROLES {
            let gained = [RoleId::new(role)];
            assert_eq!(newly_supporting(&[], &gained), Some(role));
            for previous in ROLES {
                assert_eq!(newly_supporting(&[RoleId::new(previous)], &gained), None);
            }
        }
        assert_eq!(newly_supporting(&[], &[RoleId::new(7)]), None);
        assert!(!WELCOME.contains('\u{2014}'));
        assert!(WELCOME.chars().count() <= 2000);
    }
}
