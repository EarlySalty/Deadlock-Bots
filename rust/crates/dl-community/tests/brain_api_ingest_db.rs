#![cfg(feature = "testing")]
use dl_brain::api_ingest::ingest_payloads;
use dl_central_db::test_pool;
use serde_json::{json, Value};

const QUOTED_NAME: &str = "Ümlaut \"Zitat\", {Klammer}";

fn item(id: i64, name: &str, cost: i64) -> Value {
    json!({
        "id": id, "name": name, "type": "upgrade", "item_slot_type": "spirit",
        "item_tier": 2, "cost": cost, "shopable": true, "disabled": false,
        "properties": {"SpiritPower": {"value": "12", "provided_property_type": "ETechPower"}}
    })
}

fn hero(id: i64, name: &str, health: i64) -> Value {
    json!({
        "id": id, "name": name, "hero_type": "marksman", "player_selectable": true,
        "starting_stats": {"max_health": {"value": health}}
    })
}

#[tokio::test]
#[ignore = "requires private migrated CENTRAL_TEST_DSN"]
async fn batched_ingest_updates_only_changed_entities_and_links_snapshots() {
    let db = test_pool().await.expect("test pool");
    let pool = db.pool();
    let heroes = json!([hero(900_001, "Infernus", 830), hero(900_002, "Seven", 700)]);
    let first = json!([
        item(900_100, "Mystic Shot", 1600),
        item(900_101, QUOTED_NAME, 800),
        item(900_100, "Mystic Shot", 1700)
    ]);
    let summary = ingest_payloads(pool, &first, &heroes)
        .await
        .expect("ingest payloads");
    assert_eq!((summary.items.updated, summary.items.unchanged), (3, 0));
    assert_eq!((summary.heroes.updated, summary.heroes.unchanged), (2, 0));

    let second = json!([
        item(900_100, "Mystic Shot", 1700),
        item(900_101, QUOTED_NAME, 900)
    ]);
    let summary = ingest_payloads(pool, &second, &heroes)
        .await
        .expect("ingest payloads");
    assert_eq!((summary.items.updated, summary.items.unchanged), (1, 1));
    assert_eq!((summary.heroes.updated, summary.heroes.unchanged), (0, 2));

    let back = json!([item(900_101, QUOTED_NAME, 800)]);
    let summary = ingest_payloads(pool, &back, &json!([]))
        .await
        .expect("ingest payloads");
    assert_eq!(summary.items.updated, 1);

    let states: Vec<(String, String, i64, bool)> = sqlx::query_as(
        "SELECT state.entity_name, snapshot.canonical_name, (state.payload->>'cost')::bigint,
                snapshot.external_id = state.entity_name
                  AND snapshot.entity_type = state.entity_type
                  AND snapshot.payload_hash = state.content_hash
                  AND snapshot.payload = state.payload
           FROM brain.current_entity_state AS state
           JOIN brain.entity_snapshots AS snapshot ON snapshot.id = state.winning_snapshot_id
          WHERE state.entity_name IN ('900100', '900101') ORDER BY state.entity_name",
    )
    .fetch_all(pool)
    .await
    .expect("read back");
    assert_eq!(
        states,
        [
            ("900100".into(), "Mystic Shot".into(), 1700, true),
            ("900101".into(), QUOTED_NAME.into(), 800, true),
        ]
    );
    let snapshots: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM brain.entity_snapshots WHERE external_id IN ('900100', '900101')",
    )
    .fetch_one(pool)
    .await
    .expect("read back");
    assert_eq!(snapshots, 4);

    let items: Vec<(i64, String, String, i64, bool)> = sqlx::query_as(
        "SELECT item_id, name, slot_type, tier, properties ? 'SpiritPower'
           FROM brain.item_catalog WHERE item_id IN (900100, 900101) ORDER BY item_id",
    )
    .fetch_all(pool)
    .await
    .expect("read back");
    assert_eq!(
        items,
        [
            (900_100, "Mystic Shot".into(), "spirit".into(), 2, true),
            (900_101, QUOTED_NAME.into(), "spirit".into(), 2, true),
        ]
    );
    let heroes: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT hero_id, name, base_health FROM brain.hero_catalog
          WHERE hero_id IN (900001, 900002) ORDER BY hero_id",
    )
    .fetch_all(pool)
    .await
    .expect("read back");
    assert_eq!(
        heroes,
        [
            (900_001, "Infernus".into(), 830),
            (900_002, "Seven".into(), 700)
        ]
    );
}
