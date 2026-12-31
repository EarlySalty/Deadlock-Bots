use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use dl_discord::DiscordAdapter;
use sqlx::PgPool;

use crate::brain_names::{BrainEmojiIndex, BrainName};

const CATALOG_APPLICATION_NAMESPACE: &str = "patchnotes_rust_v1";
const EMOJI_CDN: &str = "https://cdn.discordapp.com/emojis";
const EMOJI_MAX_BYTES: usize = 256 * 1024;
const UPLOAD_PAUSE: Duration = Duration::from_secs(1);
const FAILURES_BEFORE_PAUSE: usize = 5;
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(10 * 60);
const REFRESH_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

struct CatalogEmoji {
    english: String,
    german: Option<String>,
    emoji_name: String,
    source_id: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct SyncReport {
    created: usize,
    failed: usize,
}

#[async_trait::async_trait]
trait EmojiPort: Send + Sync {
    async fn list(&self) -> Result<BTreeMap<String, String>, String>;
    async fn create(&self, name: &str, source_id: &str) -> Result<String, String>;
    async fn replace_stored(
        &self,
        wanted: &BTreeMap<String, String>,
        present: &BTreeMap<String, String>,
    ) -> Result<(), String>;
    async fn store(&self, name: &str, emoji_id: &str) -> Result<(), String>;
}

async fn sync(
    port: &dyn EmojiPort,
    wanted: &BTreeMap<String, String>,
    pause: Duration,
) -> Result<SyncReport, String> {
    let mut present = stored_after_listing(port, wanted).await?;
    let mut report = SyncReport::default();
    let mut failures_in_a_row = 0;
    for (name, source_id) in wanted {
        if present.contains_key(name) {
            continue;
        }
        match port.create(name, source_id).await {
            Ok(emoji_id) => {
                port.store(name, &emoji_id).await?;
                present.insert(name.clone(), emoji_id);
                report.created += 1;
                failures_in_a_row = 0;
            }
            Err(error) => {
                tracing::warn!(%error, emoji = %name, "brain_emoji_upload_fehlgeschlagen");
                present = stored_after_listing(port, wanted).await?;
                if !present.contains_key(name) {
                    report.failed += 1;
                    failures_in_a_row += 1;
                }
                if failures_in_a_row >= FAILURES_BEFORE_PAUSE {
                    return Err(format!(
                        "{failures_in_a_row} Uploads in Folge fehlgeschlagen: {error}"
                    ));
                }
            }
        }
        tokio::time::sleep(pause).await;
    }
    Ok(report)
}

async fn stored_after_listing(
    port: &dyn EmojiPort,
    wanted: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut present = port.list().await?;
    present.retain(|name, _| wanted.contains_key(name));
    port.replace_stored(wanted, &present).await?;
    Ok(present)
}

struct DiscordEmojiPort {
    adapter: Arc<DiscordAdapter>,
    pool: PgPool,
    http: reqwest::Client,
    application_id: String,
}

fn database_error(error: sqlx::Error) -> String {
    format!("Emoji-Datenbank: {error}")
}

impl DiscordEmojiPort {
    async fn image(&self, source_id: &str) -> Result<Vec<u8>, String> {
        if source_id.is_empty() || !source_id.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err("ungültige Emoji-Kennung".into());
        }
        let mut response = self
            .http
            .get(format!("{EMOJI_CDN}/{source_id}.png"))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|error| error.to_string())?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
            if bytes.len() + chunk.len() > EMOJI_MAX_BYTES {
                return Err("Emoji-Bild ist zu groß".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}

#[async_trait::async_trait]
impl EmojiPort for DiscordEmojiPort {
    async fn list(&self) -> Result<BTreeMap<String, String>, String> {
        let emojis = self
            .adapter
            .rest(|http| http.get_application_emojis())
            .await
            .map_err(|error| error.to_string())?;
        Ok(emojis
            .into_iter()
            .map(|emoji| (emoji.name, emoji.id.to_string()))
            .collect())
    }

    async fn create(&self, name: &str, source_id: &str) -> Result<String, String> {
        let image = base64::engine::general_purpose::STANDARD.encode(self.image(source_id).await?);
        let body = serde_json::json!({
            "name": name,
            "image": format!("data:image/png;base64,{image}"),
        });
        self.adapter
            .rest_upload(|http| async move { http.create_application_emoji(&body).await })
            .await
            .map(|emoji| emoji.id.to_string())
            .map_err(|error| error.to_string())
    }

    async fn replace_stored(
        &self,
        wanted: &BTreeMap<String, String>,
        present: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        let mut transaction = self.pool.begin().await.map_err(database_error)?;
        let replaced: Vec<&str> = wanted.keys().map(String::as_str).collect();
        sqlx::query(
            "DELETE FROM brain.application_emojis WHERE application_id=$1 AND name=ANY($2)",
        )
        .bind(&self.application_id)
        .bind(replaced)
        .execute(&mut *transaction)
        .await
        .map_err(database_error)?;
        let (names, ids): (Vec<&str>, Vec<&str>) = present
            .iter()
            .map(|(name, id)| (name.as_str(), id.as_str()))
            .unzip();
        sqlx::query(
            "INSERT INTO brain.application_emojis(application_id,name,emoji_id) \
             SELECT $1, * FROM unnest($2::text[], $3::text[])",
        )
        .bind(&self.application_id)
        .bind(names)
        .bind(ids)
        .execute(&mut *transaction)
        .await
        .map_err(database_error)?;
        transaction.commit().await.map_err(database_error)
    }

    async fn store(&self, name: &str, emoji_id: &str) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO brain.application_emojis(application_id,name,emoji_id) VALUES($1,$2,$3) \
             ON CONFLICT(application_id,name) DO UPDATE SET emoji_id=EXCLUDED.emoji_id, updated_at=now()",
        )
        .bind(&self.application_id)
        .bind(name)
        .bind(emoji_id)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(database_error)
    }
}

async fn catalog(pool: &PgPool) -> Result<Vec<CatalogEmoji>, String> {
    let rows: Vec<(String, Option<String>, String, Option<String>)> = sqlx::query_as(
        "WITH source AS (\
             SELECT v AS application_id FROM bot.kv_store WHERE ns=$1 AND k='catalog_application_id'\
         ), german AS MATERIALIZED (\
             SELECT payload->'values' AS names FROM brain.entity_snapshots \
             WHERE source='deadlock_data' AND entity_type='localization' AND external_id='german' \
             ORDER BY fetched_at DESC, id DESC LIMIT 1\
         ), assets AS (\
             SELECT DISTINCT ON (entity_type, payload->>'id') \
                 entity_type, payload->>'id' AS asset_id, payload->>'class_name' AS class_name \
             FROM brain.entity_snapshots \
             WHERE source='deadlock_assets_api' AND entity_type IN ('hero','item_or_ability') \
             ORDER BY entity_type, payload->>'id', fetched_at DESC, id DESC\
         ) \
         SELECT s.canonical_name, german.names->>assets.class_name, s.payload->>'emoji_name', e.emoji_id \
         FROM source \
         JOIN brain.application_catalog c ON c.application_id=source.application_id \
         JOIN brain.entity_snapshots s ON s.id=c.snapshot_id \
         LEFT JOIN assets ON assets.asset_id=c.external_id::text \
             AND assets.entity_type=CASE WHEN c.entity_type='hero' THEN 'hero' ELSE 'item_or_ability' END \
         LEFT JOIN german ON true \
         LEFT JOIN brain.application_emojis e \
             ON e.application_id=source.application_id AND e.name=s.payload->>'emoji_name' \
         WHERE s.canonical_name IS NOT NULL AND s.payload->>'emoji_name' IS NOT NULL \
         ORDER BY array_position(ARRAY['hero','item','ability'], c.entity_type), c.external_id",
    )
    .bind(CATALOG_APPLICATION_NAMESPACE)
    .fetch_all(pool)
    .await
    .map_err(database_error)?;
    Ok(rows
        .into_iter()
        .map(|(english, german, emoji_name, source_id)| CatalogEmoji {
            english,
            german,
            emoji_name,
            source_id,
        })
        .collect())
}

async fn stored(pool: &PgPool, application_id: &str) -> Result<HashMap<String, String>, String> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT name,emoji_id FROM brain.application_emojis WHERE application_id=$1",
    )
    .bind(application_id)
    .fetch_all(pool)
    .await
    .map(|rows| rows.into_iter().collect())
    .map_err(database_error)
}

async fn reload(
    index: &BrainEmojiIndex,
    pool: &PgPool,
    application_id: Option<&str>,
) -> Result<Vec<CatalogEmoji>, String> {
    let catalog = catalog(pool).await?;
    let own = match application_id {
        Some(application_id) => stored(pool, application_id).await?,
        None => HashMap::new(),
    };
    let names: Vec<BrainName> = catalog
        .iter()
        .map(|entry| BrainName {
            english: entry.english.clone(),
            german: entry.german.clone(),
            markup: own
                .get(&entry.emoji_name)
                .map(|id| format!("<:{}:{id}>", entry.emoji_name)),
        })
        .collect();
    index.replace(&names);
    Ok(catalog)
}

async fn refresh(
    index: &BrainEmojiIndex,
    adapter: &Arc<DiscordAdapter>,
    pool: &PgPool,
) -> Result<SyncReport, String> {
    let initialized = adapter.init_application_id().await;
    let application_id = adapter.application_id().map(|id| id.to_string());
    let catalog = reload(index, pool, application_id.as_deref()).await?;
    initialized.map_err(|error| error.to_string())?;
    let application_id = application_id.ok_or("Application-ID fehlt")?;
    let wanted: BTreeMap<String, String> = catalog
        .into_iter()
        .filter_map(|entry| Some((entry.emoji_name, entry.source_id?)))
        .collect();
    if wanted.is_empty() {
        return Err("kein Quell-Emoji im Katalog".into());
    }
    let port = DiscordEmojiPort {
        adapter: adapter.clone(),
        pool: pool.clone(),
        http: reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_millis(
                dl_core::runtime_config::HTTP_CONNECT_TIMEOUT_MS,
            ))
            .timeout(adapter.upload_timeout())
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())?,
        application_id: application_id.clone(),
    };
    let report = sync(&port, &wanted, UPLOAD_PAUSE).await;
    reload(index, pool, Some(&application_id)).await?;
    report
}

pub fn spawn(index: Arc<BrainEmojiIndex>, adapter: Arc<DiscordAdapter>, pool: PgPool) {
    tokio::spawn(async move {
        loop {
            let wait = match refresh(&index, &adapter, &pool).await {
                Ok(report) if report.failed == 0 => {
                    tracing::info!(created = report.created, "brain_emoji_sync_fertig");
                    REFRESH_INTERVAL
                }
                Ok(report) => {
                    tracing::warn!(
                        created = report.created,
                        failed = report.failed,
                        "brain_emoji_sync_unvollstaendig"
                    );
                    RETRY_AFTER_FAILURE
                }
                Err(error) => {
                    tracing::warn!(%error, "brain_emoji_sync_fehlgeschlagen");
                    RETRY_AFTER_FAILURE
                }
            };
            tokio::time::sleep(wait).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct FakeState {
        discord: BTreeMap<String, String>,
        stored: BTreeMap<String, String>,
        attempts: Vec<String>,
        failing: Vec<String>,
        unconfirmed: Vec<String>,
    }

    #[derive(Default)]
    struct FakePort(Mutex<FakeState>);

    impl FakePort {
        fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
            self.0.lock().expect("Fake-Zustand")
        }
    }

    #[async_trait::async_trait]
    impl EmojiPort for FakePort {
        async fn list(&self) -> Result<BTreeMap<String, String>, String> {
            Ok(self.state().discord.clone())
        }

        async fn create(&self, name: &str, source_id: &str) -> Result<String, String> {
            let mut state = self.state();
            state.attempts.push(name.to_owned());
            if state.failing.iter().any(|failing| failing == name) {
                return Err("HTTP 500".into());
            }
            let id = format!("own-{source_id}");
            state.discord.insert(name.to_owned(), id.clone());
            if state.unconfirmed.iter().any(|lost| lost == name) {
                return Err("Antwort verloren".into());
            }
            Ok(id)
        }

        async fn replace_stored(
            &self,
            wanted: &BTreeMap<String, String>,
            present: &BTreeMap<String, String>,
        ) -> Result<(), String> {
            let mut state = self.state();
            state.stored.retain(|name, _| !wanted.contains_key(name));
            state.stored.extend(present.clone());
            Ok(())
        }

        async fn store(&self, name: &str, emoji_id: &str) -> Result<(), String> {
            self.state()
                .stored
                .insert(name.to_owned(), emoji_id.to_owned());
            Ok(())
        }
    }

    fn wanted(names: &[&str]) -> BTreeMap<String, String> {
        names
            .iter()
            .map(|name| ((*name).to_owned(), format!("src-{name}")))
            .collect()
    }

    #[tokio::test]
    async fn a_partial_run_resumes_and_a_finished_one_uploads_nothing() {
        let port = FakePort::default();
        port.state().discord.insert("foreign".into(), "keep".into());
        port.state().stored.insert("other".into(), "row".into());
        port.state().failing.push("b".into());
        let wanted = wanted(&["a", "b", "c"]);

        let first = sync(&port, &wanted, Duration::ZERO).await;
        assert_eq!(
            first,
            Ok(SyncReport {
                created: 2,
                failed: 1
            })
        );
        port.state().failing.clear();
        port.state().attempts.clear();

        let second = sync(&port, &wanted, Duration::ZERO).await;
        assert_eq!(
            second,
            Ok(SyncReport {
                created: 1,
                failed: 0
            })
        );
        assert_eq!(port.state().attempts, ["b"]);
        port.state().attempts.clear();

        let third = sync(&port, &wanted, Duration::ZERO).await;
        assert_eq!(third, Ok(SyncReport::default()));
        assert!(port.state().attempts.is_empty());
        assert_eq!(port.state().discord.get("foreign"), Some(&"keep".into()));
        assert_eq!(port.state().stored.len(), 4);
        assert_eq!(port.state().stored.get("other"), Some(&"row".into()));
    }

    #[tokio::test]
    async fn an_upload_with_a_lost_reply_is_taken_from_the_listing() {
        let port = FakePort::default();
        port.state().unconfirmed.push("a".into());

        let report = sync(&port, &wanted(&["a"]), Duration::ZERO).await;

        assert_eq!(report, Ok(SyncReport::default()));
        assert_eq!(port.state().stored.get("a"), Some(&"own-src-a".into()));
    }

    #[tokio::test]
    async fn repeated_failures_stop_the_run() {
        let port = FakePort::default();
        let names = ["a", "b", "c", "d", "e", "f", "g"];
        port.state().failing = names.map(str::to_owned).to_vec();

        assert!(sync(&port, &wanted(&names), Duration::ZERO).await.is_err());
        assert_eq!(port.state().attempts.len(), FAILURES_BEFORE_PAUSE);
    }
}
