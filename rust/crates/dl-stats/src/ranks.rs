//! Rang-Konstanten und -Lookup (public_stats.py).
//!
//! Bewusste Aufräumung gegenüber dem Original: Die Co-Player-Heuristik
//! (`_estimate_rank_from_co_players`) lieferte `low/mid/high`-Buckets,
//! die anschließend an JEDER Verwendungsstelle durch `if rank in RANK_ORDER`-
//! Checks wieder herausgefiltert wurden — sie war wirkungslos (stiller Bug).
//! Der Port lässt sie weg; das Verhalten ist identisch.

use std::collections::{HashMap, HashSet};

use sqlx::PgPool;

pub const RANK_ORDER: [&str; 11] = dl_core::ranks::KEYS;

/// `_get_user_rank`: verifizierter Steam-Link, primärer Account zuerst,
/// Stufe muss in der Rang-Tabelle liegen.
pub async fn load_ranks(
    pool: &PgPool,
    user_ids: HashSet<i64>,
) -> Result<HashMap<i64, &'static str>, sqlx::Error> {
    if user_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let user_ids: Vec<i64> = user_ids.into_iter().collect();
    let rows = sqlx::query_as::<_, (i64, i32)>(
        r#"
        SELECT requested.user_id, link.deadlock_rank
        FROM UNNEST($1::BIGINT[]) AS requested(user_id)
        CROSS JOIN LATERAL (
            SELECT deadlock_rank
            FROM core.steam_links
            WHERE discord_id = requested.user_id
              AND verified = TRUE
              AND deadlock_rank IS NOT NULL
            ORDER BY primary_account DESC, deadlock_rank_updated_at DESC NULLS LAST
            LIMIT 1
        ) link
        "#,
    )
    .bind(&user_ids)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(|(user_id, tier)| {
            dl_core::ranks::by_tier(i64::from(tier)).map(|rank| (user_id, rank.key))
        })
        .collect())
}

/// `_detect_lane_from_name` — Reihenfolge der Checks ist Vertrag
/// ("off" matcht z. B. auch "Off-Lane", neue Checks erst danach).
pub fn detect_lane(name: Option<&str>) -> Option<&'static str> {
    let n = name?.to_lowercase();
    if n.contains("mid") {
        Some("mid")
    } else if n.contains("off") {
        Some("off")
    } else if n.contains("safe") || n.contains("carry") {
        Some("safe")
    } else if n.contains("jungle") || n.contains("jg") {
        Some("jungle")
    } else if n.contains("new") || n.contains("neue") || n.contains("🆕") {
        Some("new_player")
    } else {
        None
    }
}

pub const LANES: [&str; 6] = ["mid", "off", "safe", "jungle", "new_player", "unknown"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lane_erkennung() {
        assert_eq!(detect_lane(Some("Midlane #2")), Some("mid"));
        assert_eq!(detect_lane(Some("Off-Lane")), Some("off"));
        assert_eq!(detect_lane(Some("Carry Duo")), Some("safe"));
        assert_eq!(detect_lane(Some("🆕 Anfänger")), Some("new_player"));
        assert_eq!(detect_lane(Some("Lobby 3")), None);
        assert_eq!(detect_lane(None), None);
    }
}
