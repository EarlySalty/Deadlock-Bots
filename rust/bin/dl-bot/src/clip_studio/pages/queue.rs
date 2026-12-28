use dl_clip_studio::model::{Action, Clip, ClipState, PoolCounts};
use dl_clip_studio::privacy::{self, Owner};
use dl_clip_studio::store::clips;
use maud::{html, Markup};

use super::fragments::{self, api};
use super::{berlin_date, duration_label, joined, path};
use crate::clip_studio::auth::Viewer;
use crate::clip_studio::Studio;

const QUEUE_LENGTH: i64 = 6;

pub struct Queue {
    pub counts: PoolCounts,
    waiting: Vec<Clip>,
    submit_url: Option<String>,
}

impl Queue {
    pub async fn load(studio: &Studio) -> dl_clip_studio::Result<Self> {
        let guild_id = studio.guild_id();
        Ok(Self {
            counts: clips::pool_counts(&studio.pool, guild_id).await?,
            waiting: clips::list_waiting(&studio.pool, guild_id, QUEUE_LENGTH).await?,
            submit_url: studio
                .accepts_clips()
                .then(|| studio.cfg.page_url("/einreichen")),
        })
    }
}

fn copy_link(url: &str) -> Markup {
    html! {
        div class="ccs-joined ccs-copy" {
            label class="ccs-sr" for="submit-link" { "Link zum Einreichen" }
            input id="submit-link" type="text" readonly value=(url);
            button class="ccs-btn ccs-btn-primary" type="button" data-copy="submit-link" { "Link kopieren" }
        }
    }
}

fn invitation(submit_url: Option<&str>, viewer: &Viewer, open: &str) -> Markup {
    html! {
        @if let Some(url) = submit_url {
            p { (open) }
            (copy_link(url))
        } @else {
            p { "Einreichungen sind gerade pausiert, deshalb kommen keine neuen Clips dazu." }
            @if viewer.can(Action::Configure) {
                p { a class="ccs-btn" href=(path("/studio/einstellungen")) { "Zu den Einstellungen" } }
            }
        }
    }
}

fn reason_hint(clip: &Clip) -> &'static str {
    match privacy::owner(clip.creator_discord_id, clip.broadcaster_id.as_deref()) {
        Owner::Member => "Die Person sieht den Text in „Meine Clips“ und im Daten-Download.",
        Owner::Streamer => {
            "Wer diesen Twitch-Kanal verknüpft hat, sieht den Text im eigenen Daten-Download."
        }
        Owner::Nobody => {
            "Der Grund bleibt intern. Zu diesem Clip gibt es kein Konto, das ihn sehen könnte."
        }
    }
}

fn can_approve(clip: &Clip) -> bool {
    clip.media_path.is_some()
        && matches!(
            ClipState::parse(&clip.state),
            Some(ClipState::Quarantine | ClipState::Blocked)
        )
}

fn can_reject(clip: &Clip) -> bool {
    matches!(
        ClipState::parse(&clip.state),
        Some(ClipState::Quarantine | ClipState::Ready)
    )
}

pub fn decision(clip: &Clip, viewer: &Viewer, from: &str) -> Markup {
    let endpoint = format!("POST {}", api(&format!("/clips/{}/moderate", clip.id)));
    let approve = can_approve(clip);
    let reject = can_reject(clip);
    let reason_id = format!("reason-{from}-{}", clip.id);
    html! {
        @if viewer.can(Action::Moderate) && (approve || reject) {
            div class="ccs-decide" {
                @if approve {
                    form data-api=(endpoint) {
                        input type="hidden" name="rev" value=(clip.revision) data-int;
                        input type="hidden" name="from" value=(from);
                        input type="hidden" name="state" value="ready";
                        button class="ccs-btn ccs-btn-primary" { "Freigeben" }
                    }
                }
                @if reject {
                    details class="ccs-reject" {
                        summary class="ccs-btn ccs-btn-danger" { "Ablehnen" }
                        form class="ccs-stack" data-api=(endpoint) {
                            input type="hidden" name="rev" value=(clip.revision) data-int;
                            input type="hidden" name="from" value=(from);
                            input type="hidden" name="state" value="blocked";
                            label for=(reason_id) { "Grund für die Ablehnung" }
                            textarea id=(reason_id) name="reason" rows="2" maxlength="500" required aria-describedby={ (reason_id) "-hint" } {}
                            p id={ (reason_id) "-hint" } class="ccs-meta" { (reason_hint(clip)) }
                            button class="ccs-btn ccs-btn-danger" { "Clip ablehnen" }
                        }
                    }
                }
            }
        }
    }
}

fn first_clip(clip: &Clip, viewer: &Viewer) -> Markup {
    html! {
        article class="ccs-next-clip" aria-labelledby="next-clip-name" {
            (fragments::player(clip))
            div class="ccs-next-clip-body" {
                h3 id="next-clip-name" { (clip.credit_name) }
                (fragments::clip_facts(clip))
                p { (fragments::original_link(clip)) }
                @if let Some(note) = clip.note.as_deref().filter(|note| !note.trim().is_empty()) {
                    p class="ccs-meta" { "Notiz: " (note) }
                }
                (decision(clip, viewer, "queue"))
            }
        }
    }
}

fn following(clips: &[Clip], left: i64) -> Markup {
    html! {
        @if !clips.is_empty() {
            h3 class="ccs-subhead" { "Danach" }
            ul class="ccs-list" {
                @for clip in clips {
                    li class="ccs-row ccs-row-tight" {
                        (fragments::thumb(clip.id, &clip.state, clip.media_path.is_some()))
                        div class="ccs-grow" {
                            strong { (clip.credit_name) }
                            p class="ccs-meta" {
                                (joined([
                                    Some(fragments::source_label(&clip.source_kind).into()),
                                    duration_label(clip.duration_ms),
                                    Some(format!("eingereicht am {}", berlin_date(clip.submitted_at))),
                                ]))
                            }
                        }
                    }
                }
            }
            @if left > 0 {
                p class="ccs-meta" {
                    "Und " (left) " weitere. "
                    a class="ccs-touch" href=(path("/studio?state=quarantine#archiv")) { "Alle wartenden Clips ansehen" }
                }
            }
        }
    }
}

pub fn work_queue(queue: &Queue, viewer: &Viewer) -> Markup {
    let shown = i64::try_from(queue.waiting.len()).unwrap_or(i64::MAX);
    let submit_url = queue.submit_url.as_deref();
    html! {
        section id="queue" class="ccs-panel ccs-queue" data-row=(api("/queue")) data-kind="queue" aria-labelledby="queue-title" {
            @match queue.waiting.split_first() {
                Some((first, rest)) => {
                    div class="ccs-queue-head" {
                        h2 id="queue-title" { "Zu entscheiden" }
                        span class="ccs-badge ccs-badge-quarantine" {
                            @if queue.counts.waiting == 1 { "1 Clip wartet" } @else { (queue.counts.waiting) " Clips warten" }
                        }
                    }
                    (first_clip(first, viewer))
                    (following(rest, queue.counts.waiting.saturating_sub(shown)))
                }
                None if queue.counts.total == 0 => {
                    h2 id="queue-title" { "Noch keine Clips" }
                    (invitation(submit_url, viewer, "Bisher hat niemand einen Clip eingereicht. Teile diesen Link mit der Community, dann erscheint der erste Clip hier."))
                }
                None => {
                    h2 id="queue-title" { "Alles entschieden" }
                    (invitation(submit_url, viewer, "Gerade wartet kein Clip auf eine Entscheidung. Mit diesem Link reichen Mitglieder neue Clips ein."))
                }
            }
        }
    }
}
