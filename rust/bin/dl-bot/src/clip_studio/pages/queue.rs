use dl_clip_studio::model::{Action, Clip, ClipState, PoolCounts};
use maud::{html, Markup};

use super::super::auth::Viewer;
use super::fragments::{self, api};
use super::{berlin_date, duration_label};

pub const QUEUE_LENGTH: i64 = 6;

pub struct Queue<'a> {
    pub counts: PoolCounts,
    pub waiting: &'a [Clip],
    pub submit_url: &'a str,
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
                            p id={ (reason_id) "-hint" } class="ccs-meta" { "Die Person sieht den Text in „Meine Clips“." }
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
                        (fragments::thumb(clip.id, fragments::has_media(clip)))
                        div class="ccs-grow" {
                            strong { (clip.credit_name) }
                            p class="ccs-meta" {
                                (fragments::source_label(&clip.source_kind)) " · " (duration_label(clip.duration_ms))
                                " · eingereicht am " (berlin_date(clip.submitted_at))
                            }
                        }
                    }
                }
            }
            @if left > 0 {
                p class="ccs-meta" { "Und " (left) " weitere. Alle wartenden Clips findest du unten im Archiv." }
            }
        }
    }
}

pub fn work_queue(queue: &Queue<'_>, viewer: &Viewer) -> Markup {
    let shown = i64::try_from(queue.waiting.len()).unwrap_or(i64::MAX);
    html! {
        section id="queue" class="ccs-panel ccs-queue" aria-labelledby="queue-title" {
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
                    p { "Bisher hat niemand einen Clip eingereicht. Teile diesen Link mit der Community, dann erscheint der erste Clip hier." }
                    (copy_link(queue.submit_url))
                }
                None => {
                    h2 id="queue-title" { "Alles entschieden" }
                    p { "Gerade wartet kein Clip auf eine Entscheidung. Mit diesem Link reichen Mitglieder neue Clips ein." }
                    (copy_link(queue.submit_url))
                }
            }
        }
    }
}
