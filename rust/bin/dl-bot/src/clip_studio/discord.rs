use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use dl_central_db::kv;
use dl_clip_studio::model::{failure_code, shown_credit_name, ClipState, PublicationState};
use dl_clip_studio::store::{clips, publications};
use dl_clip_studio::voting;
use dl_community::panel_post;
use dl_discord::dm_gate::{DmError, DmFailureKind, DmIntent};
use serde_json::{json, Map, Value};
use serenity::all::{ChannelId, MessageId};

use super::media::Outcome;
use super::Studio;

const DM_FEATURE: &str = "clip_studio_creator";
const CREATOR_DM_NS: &str = "clip_studio:creator_dm";
const CHANNEL_MISSING: &str = "Kanal nicht eingestellt";
const LEGACY_PANEL_VIEW: &str = "clip_submission_v1";
const PANEL_VIEW: &str = "clip_studio_submit_panel";

fn link_button(label: &str, url: &str) -> Value {
    json!({ "type": 2, "style": 5, "label": label, "url": url })
}

fn message(content: String, buttons: Vec<(&str, String)>) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("content".into(), Value::String(content));
    body.insert("allowed_mentions".into(), json!({ "parse": [] }));
    if !buttons.is_empty() {
        let row: Vec<Value> = buttons
            .iter()
            .map(|(label, url)| link_button(label, url))
            .collect();
        body.insert(
            "components".into(),
            json!([{ "type": 1, "components": row }]),
        );
    }
    body
}

fn channel(id: Option<i64>) -> Option<u64> {
    id.and_then(|id| u64::try_from(id).ok())
        .filter(|id| *id > 0)
}

fn youtube_url(video_id: &str) -> String {
    format!("https://www.youtube.com/watch?v={video_id}")
}

pub fn stale(studio: &Studio, scheduled_at: DateTime<Utc>) -> bool {
    (Utc::now() - scheduled_at)
        .to_std()
        .is_ok_and(|age| age > studio.cfg.post_max_age)
}

fn ensure_fresh(studio: &Studio, scheduled_at: DateTime<Utc>) -> Result<(), String> {
    if stale(studio, scheduled_at) {
        return Err(failure_code::POST_STALE.to_string());
    }
    Ok(())
}

fn job_marker(job_id: i64) -> String {
    format!("clip_studio:post:{job_id}")
}

async fn post(
    studio: &Studio,
    job_id: i64,
    channel_id: Option<i64>,
    body: &Map<String, Value>,
    marker: &str,
) -> Result<Outcome, String> {
    let Some(channel_id) = channel(channel_id) else {
        return Ok(Outcome::Retry(CHANNEL_MISSING.into()));
    };
    crate::modglue::send_once_by_marker(
        &studio.pool,
        &studio.adapter,
        &job_marker(job_id),
        channel_id,
        body,
        marker,
    )
    .await
    .map_err(|error| error.text)?;
    Ok(Outcome::Done)
}

pub async fn forget_post(studio: &Studio, job_id: i64) {
    panel_post::clear_pending(&studio.pool, &job_marker(job_id)).await;
}

pub async fn announce(
    studio: &Studio,
    job_id: i64,
    publication_id: i64,
    scheduled_at: DateTime<Utc>,
) -> Result<Outcome, String> {
    ensure_fresh(studio, scheduled_at)?;
    let (publication, items) = match publications::get(&studio.pool, publication_id).await {
        Ok(found) => found,
        Err(dl_clip_studio::Error::NotFound) => return Ok(Outcome::Done),
        Err(error) => return Err(error.to_string()),
    };
    if publication.state != PublicationState::Public.as_str() {
        return Ok(Outcome::Done);
    }
    let Some(video_id) = publication.video_id.as_deref() else {
        return Ok(Outcome::Done);
    };
    let settings = studio.settings();
    let community = settings
        .community_name
        .clone()
        .unwrap_or_else(|| "der Community".into());
    let credits = items
        .iter()
        .filter_map(|item| item.public_credit())
        .filter(|name| !name.trim().is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(", ");
    let credit_line = if credits.is_empty() {
        String::new()
    } else {
        format!("\nMit Clips von: {credits}")
    };
    let content = format!(
        "Das neue Community-Video von {community} ist online.{credit_line}\n\nStimm bis {} für deinen Lieblingsclip ab.",
        publication
            .vote_closes_at
            .map(super::pages::berlin_date)
            .unwrap_or_default()
    );
    let vote_url = studio
        .cfg
        .page_url(&format!("/abstimmung/{publication_id}"));
    let body = message(
        content,
        vec![
            ("Video ansehen", youtube_url(video_id)),
            ("Jetzt abstimmen", vote_url.clone()),
        ],
    );
    let channel_id = settings.announce_channel_id;
    post(studio, job_id, channel_id, &body, &vote_url).await
}

async fn notify_once(
    studio: &Studio,
    pending_ns: &str,
    recipient: i64,
    body: &Map<String, Value>,
) -> Result<(), String> {
    let key = recipient.to_string();
    let noted = kv::get(&studio.pool, pending_ns, &key)
        .await
        .map_err(|error| error.to_string())?;
    if noted.is_some() {
        return Ok(());
    }
    let user_id = u64::try_from(recipient).map_err(|error| error.to_string())?;
    kv::set_if_absent(&studio.pool, pending_ns, &key, &Utc::now().to_rfc3339())
        .await
        .map_err(|error| error.to_string())?;
    let Err(error) = studio
        .adapter
        .deliver_dm(user_id, DmIntent::Proactive(DM_FEATURE), body)
        .await
    else {
        return Ok(());
    };
    tracing::info!(%error, pending_ns, "Clip Studio: Creator-DM nicht zugestellt");
    let refused = matches!(error, DmError::OptedOut)
        || matches!(
            error.discord(),
            Some(serenity::Error::Http(
                serenity::http::HttpError::UnsuccessfulRequest(response)
            )) if response.status_code.is_client_error()
        );
    if error.failure_kind() == DmFailureKind::Unclear || refused {
        return Ok(());
    }
    kv::delete(&studio.pool, pending_ns, &key)
        .await
        .map_err(|error| error.to_string())?;
    Err(error.to_string())
}

pub async fn notify_creators(
    studio: &Studio,
    job_id: i64,
    publication_id: i64,
    scheduled_at: DateTime<Utc>,
) -> Result<Outcome, String> {
    ensure_fresh(studio, scheduled_at)?;
    let (publication, items) = match publications::get(&studio.pool, publication_id).await {
        Ok(found) => found,
        Err(dl_clip_studio::Error::NotFound) => return Ok(Outcome::Done),
        Err(error) => return Err(error.to_string()),
    };
    let Some(video_id) = publication.video_id.as_deref() else {
        return Ok(Outcome::Done);
    };
    let recipients: BTreeSet<i64> = items
        .iter()
        .filter_map(|item| item.creator_discord_id)
        .collect();
    let body = message(
        "Dein Clip ist im neuen Community-Video gelandet. Danke fürs Einreichen.".to_string(),
        vec![
            ("Video ansehen", youtube_url(video_id)),
            ("Meine Clips", studio.cfg.page_url("/meine-clips")),
        ],
    );
    let mut outcome = Ok(Outcome::Done);
    for recipient in recipients {
        let pending_ns = format!("{CREATOR_DM_NS}:{job_id}");
        if let Err(error) = notify_once(studio, &pending_ns, recipient, &body).await {
            outcome = Err(error);
        }
    }
    outcome
}

pub async fn post_result(
    studio: &Studio,
    job_id: i64,
    publication_id: i64,
    scheduled_at: DateTime<Utc>,
) -> Result<Outcome, String> {
    ensure_fresh(studio, scheduled_at)?;
    let (publication, items) = match publications::get(&studio.pool, publication_id).await {
        Ok(found) => found,
        Err(dl_clip_studio::Error::NotFound) => return Ok(Outcome::Done),
        Err(error) => return Err(error.to_string()),
    };
    if publication.vote_result_posted_at.is_some()
        || publication.state != PublicationState::Public.as_str()
    {
        return Ok(Outcome::Done);
    }
    let ranked = voting::result(&studio.pool, publication_id)
        .await
        .map_err(|e| e.to_string())?;
    let name_of = |clip_id: i64| {
        items
            .iter()
            .find(|item| item.clip_id == clip_id)
            .map(|item| item.public_name())
            .unwrap_or_else(|| format!("Clip #{clip_id}"))
    };
    let lines: Vec<String> = ranked
        .iter()
        .map(|entry| {
            let votes = if entry.votes == 1 {
                "Stimme"
            } else {
                "Stimmen"
            };
            format!(
                "{}. {} ({} {votes})",
                entry.rank,
                name_of(entry.clip_id),
                entry.votes
            )
        })
        .collect();
    let content = if lines.is_empty() {
        "Die Abstimmung zum Community-Video ist beendet. Diesmal wurde keine Stimme abgegeben."
            .to_string()
    } else {
        format!(
            "Die Abstimmung zum Community-Video ist beendet. Die Top 3:\n{}",
            lines.join("\n")
        )
    };
    let result_url = studio
        .cfg
        .page_url(&format!("/abstimmung/{publication_id}#ergebnis"));
    let body = message(content, vec![("Ergebnis ansehen", result_url.clone())]);
    let channel_id = studio.settings().announce_channel_id;
    let outcome = post(studio, job_id, channel_id, &body, &result_url).await?;
    if matches!(outcome, Outcome::Done) {
        voting::mark_result_posted(&studio.pool, publication_id)
            .await
            .map_err(|e| e.to_string())?;
        studio
            .events
            .publish("publication", publication_id, publication.revision);
    }
    Ok(outcome)
}

pub async fn team_notify(
    studio: &Studio,
    job_id: i64,
    clip_id: i64,
    scheduled_at: DateTime<Utc>,
) -> Result<Outcome, String> {
    ensure_fresh(studio, scheduled_at)?;
    let clip = match clips::get(&studio.pool, clip_id).await {
        Ok(clip) => clip,
        Err(dl_clip_studio::Error::NotFound) => return Ok(Outcome::Done),
        Err(error) => return Err(error.to_string()),
    };
    let text = match ClipState::parse(&clip.state) {
        Some(ClipState::Ready) => format!(
            "Neuer Clip von {} ist bereit für das Studio.",
            shown_credit_name(&clip.credit_name, clip.credit_hidden)
        ),
        Some(ClipState::Quarantine) => format!(
            "Clip #{} von {} wartet auf Prüfung durch die Moderation.",
            clip.id,
            shown_credit_name(&clip.credit_name, clip.credit_hidden)
        ),
        _ => return Ok(Outcome::Done),
    };
    let studio_url = studio.cfg.page_url(&format!("/studio#job-{job_id}"));
    let body = message(text, vec![("Im Studio öffnen", studio_url.clone())]);
    let channel_id = studio.settings().team_channel_id;
    post(studio, job_id, channel_id, &body, &studio_url).await
}

pub async fn submit_panel(
    studio: &Studio,
    job_id: i64,
    channel_id: i64,
) -> Result<Outcome, String> {
    let settings = studio.settings();
    if settings.submit_channel_id != Some(channel_id) {
        return Ok(Outcome::Done);
    }
    let pitch = settings.pitch.clone().unwrap_or_else(|| {
        "Reich deine besten Deadlock-Momente für das nächste Community-Video ein.".into()
    });
    retire_panels(studio).await?;
    let mut body = message(
        format!("{pitch}\n\nEinreichen geht über die Website. Melde dich dort mit Discord an."),
        Vec::new(),
    );
    let submit_url = studio.cfg.page_url(&format!("/einreichen#panel-{job_id}"));
    let row = vec![
        link_button("Clip einreichen", &submit_url),
        dl_community::streamer_suggest::panel_button(),
    ];
    body.insert(
        "components".into(),
        json!([{ "type": 1, "components": row }]),
    );
    let Some(target) = channel(Some(channel_id)) else {
        return Ok(Outcome::Done);
    };
    let pending_ns = format!("{}:panel", job_marker(job_id));
    let message_id = crate::modglue::send_once_by_marker(
        &studio.pool,
        &studio.adapter,
        &pending_ns,
        target,
        &body,
        &submit_url,
    )
    .await
    .map_err(|error| error.text)?;
    sqlx::query(
        "INSERT INTO bot.persistent_views (message_id, channel_id, guild_id, view_type)
         VALUES ($1, $2, $3, $4) ON CONFLICT (message_id) DO NOTHING",
    )
    .bind(i64::try_from(message_id).map_err(|error| error.to_string())?)
    .bind(channel_id)
    .bind(studio.guild_id())
    .bind(PANEL_VIEW)
    .execute(&studio.pool)
    .await
    .map_err(|error| error.to_string())?;
    panel_post::clear_pending(&studio.pool, &pending_ns).await;
    Ok(Outcome::Done)
}

pub async fn panel_outdated(studio: &Studio, channel_id: i64) -> Result<bool, String> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM bot.persistent_views WHERE guild_id = $1 AND view_type = $2)
             OR NOT EXISTS(SELECT 1 FROM bot.persistent_views
                            WHERE guild_id = $1 AND view_type = $3 AND channel_id = $4)",
    )
    .bind(studio.guild_id())
    .bind(LEGACY_PANEL_VIEW)
    .bind(PANEL_VIEW)
    .bind(channel_id)
    .fetch_one(&studio.pool)
    .await
    .map_err(|error| error.to_string())
}

async fn retire_panels(studio: &Studio) -> Result<(), String> {
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT channel_id, message_id FROM bot.persistent_views
          WHERE guild_id = $1 AND view_type = ANY($2)",
    )
    .bind(studio.guild_id())
    .bind([LEGACY_PANEL_VIEW, PANEL_VIEW])
    .fetch_all(&studio.pool)
    .await
    .map_err(|error| error.to_string())?;
    for (channel_id, message_id) in rows {
        let (Ok(channel), Ok(message)) = (u64::try_from(channel_id), u64::try_from(message_id))
        else {
            continue;
        };
        let deleted = studio
            .adapter
            .http
            .delete_message(
                ChannelId::new(channel),
                MessageId::new(message),
                Some("Clip Studio: Einreichungs-Panel ersetzt"),
            )
            .await;
        match deleted {
            Ok(()) => {}
            Err(serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(resp)))
                if resp.status_code.as_u16() == 404 => {}
            Err(error) => return Err(format!("altes Panel nicht entfernt: {error}")),
        }
        sqlx::query("DELETE FROM bot.persistent_views WHERE message_id = $1")
            .bind(message_id)
            .execute(&studio.pool)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, RwLock};

    use dl_clip_studio::consent;
    use dl_clip_studio::model::{outbox_kind, MediaFacts, NewClip, OutboxJob, SourceKind};
    use dl_clip_studio::store::settings;
    use dl_core::runtime_config::ClipStudioOptions;
    use dl_discord::DiscordAdapter;
    use sqlx::PgPool;
    use tokio::sync::Notify;

    use super::super::{assets, auth, events, Config};
    use super::*;
    use crate::scrimglue::tests::{losing_answers, working_adapter};

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    const GUILD: i64 = 4242;

    async fn studio(pool: &PgPool, adapter: Arc<DiscordAdapter>) -> anyhow::Result<Studio> {
        let cfg = Config::from_options(
            &ClipStudioOptions {
                enabled: Some(true),
                guild_id: Some(GUILD as u64),
                storage_root: Some(PathBuf::from("/nonexistent")),
                ..ClipStudioOptions::default()
            },
            GUILD as u64,
            "http://127.0.0.1:1".into(),
        )?
        .ok_or_else(|| anyhow::anyhow!("disabled"))?;
        settings::ensure(pool, GUILD).await?;
        sqlx::query("UPDATE clip_studio.settings SET team_channel_id = 100 WHERE guild_id = $1")
            .bind(GUILD)
            .execute(pool)
            .await?;
        let current = settings::ensure(pool, GUILD).await?;
        Ok(Studio {
            pool: pool.clone(),
            adapter,
            cfg,
            settings: RwLock::new(current),
            events: events::Bus::new(),
            limiter: auth::Limiter::default(),
            http: reqwest::Client::new(),
            session_secret: None,
            internal_token: String::new(),
            vt_key: None,
            assets: assets::Assets::new(),
            media_wake: Notify::new(),
            fast_wake: Notify::new(),
            members_reconciled: AtomicBool::new(true),
        })
    }

    async fn ready_clip(studio: &Studio, external_id: &str) -> anyhow::Result<i64> {
        let license = studio
            .settings()
            .license_version
            .ok_or_else(|| anyhow::anyhow!("license"))?;
        let grant = consent::grant_manual(&studio.pool, 555, &license).await?;
        let id = clips::insert(
            &studio.pool,
            &NewClip {
                guild_id: GUILD,
                source_kind: SourceKind::File,
                source_url: None,
                external_id: Some(external_id.into()),
                creator_discord_id: Some(555),
                broadcaster_id: None,
                credit_name: "Nani".into(),
                credit_hidden: false,
                profile_url: None,
                consent_id: grant.id,
                source_created_at: None,
            },
        )
        .await?;
        let facts = MediaFacts {
            width: 1920,
            height: 1080,
            duration_ms: 12_000,
            sha256: [external_id.len() as u8; 32],
            media_path: format!("{id}.mp4"),
        };
        clips::set_media(&studio.pool, id, 1, &facts, ClipState::Ready).await?;
        Ok(id)
    }

    #[tokio::test]
    async fn two_clips_of_one_creator_each_get_their_own_notice() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let state = losing_answers(0);
        let studio = studio(db.pool(), working_adapter(&state).await).await?;
        let first = ready_clip(&studio, "a").await?;
        let second = ready_clip(&studio, "bb").await?;

        dl_community::panel_post::mark_pending(db.pool(), &job_marker(1))
            .await
            .map_err(|error| anyhow::anyhow!(error))?;
        team_notify(&studio, 2, second, Utc::now()).await?;
        team_notify(&studio, 1, first, Utc::now()).await?;
        assert_eq!(state.posts(), 2);

        team_notify(&studio, 2, second, Utc::now()).await?;
        assert_eq!(state.posts(), 2);
        for job_id in [1, 2] {
            assert!(panel_post::pending_since(db.pool(), &job_marker(job_id))
                .await
                .map_err(|error| anyhow::anyhow!(error))?
                .is_some());
            let job = OutboxJob {
                id: job_id,
                kind: outbox_kind::TEAM_NOTIFY.into(),
                ref_id: first,
                attempts: 1,
                first_due_at: Utc::now(),
                scheduled_at: Utc::now(),
            };
            super::super::jobs::settle(&studio, &job, Ok(Outcome::Done)).await;
            assert!(panel_post::pending_since(db.pool(), &job_marker(job_id))
                .await
                .map_err(|error| anyhow::anyhow!(error))?
                .is_none());
        }
        Ok(())
    }

    async fn dm_forbidden_adapter(
        attempts: Arc<std::sync::atomic::AtomicUsize>,
    ) -> Arc<DiscordAdapter> {
        use axum::http::{Method, StatusCode, Uri};
        use std::sync::atomic::Ordering::SeqCst;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = axum::Router::new().fallback(move |method: Method, uri: Uri| {
            let attempts = attempts.clone();
            async move {
                let path = uri.path().trim_start_matches("/api/v10");
                if method == Method::POST && path == "/users/@me/channels" {
                    return (
                        StatusCode::OK,
                        axum::Json(json!({
                            "id": "100", "type": 1,
                            "recipients": [{ "id": "555", "username": "user", "discriminator": "0", "avatar": null }]
                        })),
                    );
                }
                if method == Method::POST && path.ends_with("/messages") {
                    attempts.fetch_add(1, SeqCst);
                    return (
                        StatusCode::FORBIDDEN,
                        axum::Json(json!({ "message": "Cannot send messages to this user", "code": 50007 })),
                    );
                }
                (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({ "message": "Not Found", "code": 0 })),
                )
            }
        });
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        DiscordAdapter::local_simulator(addr)
    }

    #[tokio::test]
    async fn creator_dm_4xx_refusal_keeps_note_for_same_job_only_and_privacy_erases_it(
    ) -> TestResult {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let db = dl_central_db::testing::test_pool().await?;
        let _ = dl_central_db::dm_optout::initialize_suppression_keys(&format!(
            "1;1:{}",
            "11".repeat(32)
        ));
        dl_central_db::dm_optout::register_suppression_policy(db.pool()).await?;
        let attempts = Arc::new(AtomicUsize::new(0));
        let adapter = dm_forbidden_adapter(attempts.clone()).await;
        adapter.link_dm_gate(db.pool().clone());
        let studio = studio(db.pool(), adapter).await?;
        let body = message("Test DM".to_string(), Vec::new());
        let first_ns = format!("{CREATOR_DM_NS}:10");
        let second_ns = format!("{CREATOR_DM_NS}:11");

        notify_once(&studio, &first_ns, 555, &body)
            .await
            .map_err(|error| anyhow::anyhow!(error))?;
        assert_eq!(attempts.load(SeqCst), 1);
        assert!(kv::get(db.pool(), &first_ns, "555").await?.is_some());

        notify_once(&studio, &first_ns, 555, &body)
            .await
            .map_err(|error| anyhow::anyhow!(error))?;
        assert_eq!(attempts.load(SeqCst), 1);

        notify_once(&studio, &second_ns, 555, &body)
            .await
            .map_err(|error| anyhow::anyhow!(error))?;
        assert_eq!(attempts.load(SeqCst), 2);

        let summary =
            dl_community::privacy::delete_user_data(db.pool(), 555, "test".to_string(), 1_000)
                .await?;
        assert_eq!(summary.counts.get("kv_clip_studio_creator_dm"), Some(&2));
        assert!(kv::get(db.pool(), &first_ns, "555").await?.is_none());
        assert!(kv::get(db.pool(), &second_ns, "555").await?.is_none());
        Ok(())
    }
}
