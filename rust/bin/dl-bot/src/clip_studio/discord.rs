use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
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

async fn send_once(
    studio: &Studio,
    pending_ns: &str,
    channel_id: u64,
    body: &Map<String, Value>,
    marker: &str,
) -> Result<u64, String> {
    if let Some(since) = panel_post::pending_since(&studio.pool, pending_ns).await? {
        let found = crate::modglue::find_own_marked_message(
            &studio.adapter,
            channel_id,
            marker,
            Some(since),
        )
        .await?;
        if let Some(message_id) = found {
            return Ok(message_id);
        }
    }
    panel_post::mark_pending(&studio.pool, pending_ns).await?;
    match studio
        .adapter
        .send_raw_bounded_typed(channel_id, body)
        .await
    {
        Ok(message_id) => Ok(message_id),
        Err(error) => {
            let error = DmError::send_message(*error);
            if error.failure_kind() == DmFailureKind::NotSent {
                panel_post::clear_pending(&studio.pool, pending_ns).await;
            }
            Err(error.to_string())
        }
    }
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
    send_once(studio, &job_marker(job_id), channel_id, body, marker).await?;
    Ok(Outcome::Done)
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
    if panel_post::pending_since(&studio.pool, pending_ns)
        .await?
        .is_some()
    {
        return Ok(());
    }
    let user_id = u64::try_from(recipient).map_err(|error| error.to_string())?;
    panel_post::mark_pending(&studio.pool, pending_ns).await?;
    let Err(error) = studio
        .adapter
        .deliver_dm(user_id, DmIntent::Proactive(DM_FEATURE), body)
        .await
    else {
        return Ok(());
    };
    tracing::info!(%error, pending_ns, "Clip Studio: Creator-DM nicht zugestellt");
    if error.failure_kind() == DmFailureKind::Unclear {
        return Ok(());
    }
    panel_post::clear_pending(&studio.pool, pending_ns).await;
    let refused = matches!(error, DmError::OptedOut)
        || matches!(
            error.discord(),
            Some(serenity::Error::Http(
                serenity::http::HttpError::UnsuccessfulRequest(response)
            )) if response.status_code.is_client_error()
        );
    if refused {
        return Ok(());
    }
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
        let pending_ns = format!("{}:{recipient}", job_marker(job_id));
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
        .page_url(&format!("/abstimmung/{publication_id}"));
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
    let body = message(
        text.clone(),
        vec![("Im Studio öffnen", studio.cfg.page_url("/studio"))],
    );
    let channel_id = studio.settings().team_channel_id;
    post(studio, job_id, channel_id, &body, &text).await
}

pub async fn submit_panel(studio: &Studio, channel_id: i64) -> Result<Outcome, String> {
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
    let submit_url = studio.cfg.page_url("/einreichen");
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
    let pending_ns = format!("clip_studio:submit_panel:{channel_id}");
    let message_id = send_once(studio, &pending_ns, target, &body, &submit_url).await?;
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
