#![cfg(feature = "testing")]

use dl_central_db::testing::test_pool;

const RANK_NAME_MIGRATION: &str =
    include_str!("../migrations/20261230160000_tempvoice_rank_names.sql");

struct Participant {
    case: &'static str,
    rank: Option<&'static str>,
    rank_source: &'static str,
    created: &'static str,
    updated: &'static str,
    steam: Option<(i32, bool)>,
    expected: Option<&'static str>,
}

const BEFORE: &str = "2026-07-16T12:00:00Z";
const AFTER: &str = "2026-10-20T12:00:00Z";

const fn row(
    case: &'static str,
    rank: &'static str,
    rank_source: &'static str,
    created: &'static str,
    updated: &'static str,
    expected: &'static str,
) -> Participant {
    Participant {
        case,
        rank: Some(rank),
        rank_source,
        created,
        updated,
        steam: None,
        expected: Some(expected),
    }
}

const fn linked(mut participant: Participant, tier: i32, verified: bool) -> Participant {
    participant.steam = Some((tier, verified));
    participant
}

const PARTICIPANTS: [Participant; 22] = [
    row(
        "unambiguous alchemist written late",
        "Alchemist 4",
        "self",
        AFTER,
        AFTER,
        "Acolyte 4",
    ),
    row(
        "unambiguous arcanist written late",
        "arcanist",
        "steam",
        AFTER,
        AFTER,
        "Sentinel",
    ),
    row(
        "unambiguous archon written late",
        "Archon 1",
        "self",
        AFTER,
        AFTER,
        "Emissary 1",
    ),
    row(
        "old archon moves exactly one step",
        "archon",
        "self",
        BEFORE,
        BEFORE,
        "Emissary",
    ),
    row(
        "old ritualist moves exactly one step",
        "ritualist",
        "self",
        BEFORE,
        BEFORE,
        "Mystic",
    ),
    row(
        "untouched since before the change",
        "emissary 4",
        "self",
        BEFORE,
        BEFORE,
        "Ritualist 4",
    ),
    row(
        "case and suffix without space",
        "EMISSARY4",
        "self",
        BEFORE,
        BEFORE,
        "Ritualist4",
    ),
    row(
        "typed after the change",
        "Emissary",
        "self",
        AFTER,
        AFTER,
        "Emissary",
    ),
    row(
        "repeat signup on an old row",
        "emissary",
        "self",
        BEFORE,
        AFTER,
        "emissary",
    ),
    row(
        "old row edited later without proof",
        "emissary 4",
        "self",
        BEFORE,
        AFTER,
        "emissary 4",
    ),
    row(
        "role derived, edited later",
        "emissary",
        "discord_role",
        BEFORE,
        AFTER,
        "Ritualist",
    ),
    row(
        "role derived, created late",
        "ritualist",
        "discord_role",
        AFTER,
        AFTER,
        "Mystic",
    ),
    row(
        "typed over a role derived row",
        "Emissary 3",
        "discord_role",
        BEFORE,
        AFTER,
        "Emissary 3",
    ),
    row(
        "steam name from the new ladder",
        "emissary",
        "steam",
        AFTER,
        AFTER,
        "emissary",
    ),
    linked(
        row(
            "steam link proves the old ritualist",
            "Ritualist 2",
            "self",
            BEFORE,
            AFTER,
            "Mystic 2",
        ),
        5,
        true,
    ),
    linked(
        row(
            "steam link proves the old emissary",
            "emissary",
            "steam",
            BEFORE,
            AFTER,
            "Ritualist",
        ),
        6,
        true,
    ),
    linked(
        row(
            "steam link matches the new name",
            "ritualist",
            "self",
            BEFORE,
            AFTER,
            "ritualist",
        ),
        6,
        true,
    ),
    linked(
        row(
            "unverified steam link proves nothing",
            "emissary",
            "self",
            BEFORE,
            AFTER,
            "emissary",
        ),
        6,
        false,
    ),
    linked(
        row(
            "steam link never overrides a late row",
            "emissary",
            "self",
            AFTER,
            AFTER,
            "emissary",
        ),
        6,
        true,
    ),
    row(
        "new ladder name stays",
        "Mystic 2",
        "self",
        BEFORE,
        BEFORE,
        "Mystic 2",
    ),
    row(
        "word that only starts like a rank",
        "Archonten",
        "self",
        BEFORE,
        BEFORE,
        "Archonten",
    ),
    Participant {
        case: "no rank",
        rank: None,
        rank_source: "self",
        created: BEFORE,
        updated: BEFORE,
        steam: None,
        expected: None,
    },
];

#[tokio::test]
#[ignore = "requires CENTRAL_TEST_DSN; run via test-db-run"]
async fn scrim_ranks_convert_only_on_proof_of_the_old_ladder() {
    let db = test_pool().await.expect("create migrated test pool");
    let pool = db.pool();
    for (id, participant) in (1_i32..).zip(&PARTICIPANTS) {
        let discord_id = i64::from(id);
        sqlx::query(
            "INSERT INTO scrim.participants
                (id, discord_id, display_name, rank, rank_source, status, source, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, 'active', 'web_form', $6::timestamptz, $7::timestamptz)",
        )
        .bind(id)
        .bind(discord_id)
        .bind(participant.case)
        .bind(participant.rank)
        .bind(participant.rank_source)
        .bind(participant.created)
        .bind(participant.updated)
        .execute(pool)
        .await
        .expect("seed participant");
        if let Some((tier, verified)) = participant.steam {
            sqlx::query("INSERT INTO core.users (discord_id) VALUES ($1)")
                .bind(discord_id)
                .execute(pool)
                .await
                .expect("seed user");
            sqlx::query(
                "INSERT INTO core.steam_links
                    (discord_id, steam_id64, steam_id, verified, primary_account, deadlock_rank)
                 VALUES ($1, $1, $1::text, $2, TRUE, $3)",
            )
            .bind(discord_id)
            .bind(verified)
            .bind(tier)
            .execute(pool)
            .await
            .expect("seed steam link");
        }
    }

    sqlx::raw_sql(RANK_NAME_MIGRATION)
        .execute(pool)
        .await
        .expect("run rank name migration");

    let ranks: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT display_name, rank FROM scrim.participants ORDER BY id")
            .fetch_all(pool)
            .await
            .expect("read ranks");
    let expected: Vec<(String, Option<String>)> = PARTICIPANTS
        .iter()
        .map(|participant| {
            (
                participant.case.to_string(),
                participant.expected.map(str::to_string),
            )
        })
        .collect();
    assert_eq!(ranks, expected);
}
