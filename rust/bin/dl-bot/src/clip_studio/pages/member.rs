use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::Utc;
use dl_clip_studio::consent;
use dl_clip_studio::model::{Action, Clip, ClipState, Publication, PublicationState, SubjectKind};
use dl_clip_studio::privacy;
use dl_clip_studio::store::{clips, publications};
use dl_clip_studio::voting;
use maud::{html, Markup};
use serde::Deserialize;

use super::fragments::{self, api};
use super::{berlin_date, gate, login_url, path, Ctx, Nav, PageParams, PagePath};
use crate::clip_studio::auth::Access;
use crate::clip_studio::route_probe;
use crate::clip_studio::Shared;

#[derive(Debug, Default, Deserialize)]
pub struct PageQuery {
    pub before: Option<i64>,
}

fn video_card(publication: &Publication) -> Markup {
    let date = publication.public_at.map(berlin_date).unwrap_or_default();
    html! {
        li class="ccs-vcard" {
            a href=(path(&format!("/abstimmung/{}", publication.id))) {
                span class="ccs-frame" aria-hidden="true" {
                    (super::icon("film"))
                    span class="ccs-frame-date" { (date) }
                }
                span class="ccs-vcard-body" {
                    strong { "Community-Video vom " (date) }
                    @if let Some(closes) = publication.vote_closes_at {
                        @if closes > Utc::now() {
                            span class="ccs-badge ccs-badge-open" { "Abstimmung offen bis " (berlin_date(closes)) }
                        } @else {
                            span class="ccs-meta" { "Abstimmung beendet" }
                        }
                    }
                }
            }
        }
    }
}

fn video_grid(rows: &[Publication]) -> Markup {
    html! {
        ul class="ccs-vgrid" {
            @for publication in rows { (video_card(publication)) }
        }
    }
}

fn video_placeholder() -> Markup {
    html! {
        div class="ccs-vgrid-empty" {
            div class="ccs-ghosts" aria-hidden="true" {
                @for _ in 0..3 { span class="ccs-frame ccs-ghost" { (super::icon("film")) } }
            }
            p class="ccs-ghost-text" {
                strong { "Noch ist kein Community-Video erschienen." }
                span class="ccs-meta" { "Das erste Video erscheint hier, sobald das Team es veröffentlicht." }
            }
        }
    }
}

fn more_link(next: Option<i64>, base: &str) -> Markup {
    html! {
        @if let Some(next) = next {
            p { a class="ccs-btn ccs-btn-quiet" href={ (base) "?before=" (next) } { "Ältere anzeigen" } }
        }
    }
}

fn hero_action(access: &Access, accepts_clips: bool) -> Markup {
    let (label, href) = match access {
        Access::Member(viewer) if accepts_clips && viewer.can(Action::Submit) => {
            ("Clip einreichen", path("/einreichen"))
        }
        Access::Member(_) => ("Meine Clips", path("/meine-clips")),
        Access::Anonymous => ("Mit Discord anmelden", login_url(&path("/einreichen"))),
        Access::Outsider(_) => ("Server beitreten", route_probe::JOIN.into()),
        Access::Unknown(_) => ("Seite neu laden", path("/")),
    };
    html! { a class="ccs-btn ccs-btn-primary ccs-btn-lg" href=(href) { (label) } }
}

const PITCH: &str = "Deine besten Deadlock-Momente im nächsten Community-Video. Reich Clips ein, stimm über die Highlights ab und finde dich im Abspann wieder.";
const PREPARING_PITCH: &str = "Das Team sammelt eure besten Deadlock-Momente für das erste Community-Video. Reich deinen Clip ein.";

const SUBMIT_STEP: (&str, &str) = (
    "Clip einreichen",
    "Lade deinen Deadlock-Moment hoch oder teile einen Link von Twitch, Medal oder YouTube.",
);

const PREPARING_STEPS: [(&str, &str); 3] = [
    SUBMIT_STEP,
    (
        "Das Team sieht ihn sich an",
        "Unter „Meine Clips“ steht, ob dein Clip angenommen ist. Bei einer Ablehnung steht der Grund dabei.",
    ),
    (
        "Video und Abstimmung folgen",
        "Wann das erste Community-Video erscheint, steht noch nicht fest. Erst dann startet auch die Abstimmung.",
    ),
];

const STEPS: [(&str, &str); 3] = [
    SUBMIT_STEP,
    (
        "Community stimmt ab",
        "Zu jedem Community-Video läuft sieben Tage lang eine Abstimmung. Eine Stimme pro Video.",
    ),
    (
        "Highlight-Video und Abspann",
        "Das Team schneidet die besten Clips zum Video. Dein Name steht im Abspann, außer du reichst ohne Namensnennung ein.",
    ),
];

fn steps(running: bool) -> Markup {
    let steps = if running { STEPS } else { PREPARING_STEPS };
    html! {
        ol class="ccs-steps" {
            @for (index, (title, text)) in steps.iter().enumerate() {
                li class="ccs-step" {
                    span class="ccs-step-num" aria-hidden="true" { (index + 1) }
                    h3 { (title) }
                    p { (text) }
                }
            }
        }
    }
}

fn status_banner(title: &str, text: &str) -> Markup {
    html! {
        div class="ccs-status" role="status" {
            (super::icon("info"))
            p { strong { (title) } " " (text) }
        }
    }
}

pub async fn home(State(studio): State<Shared>, headers: HeaderMap) -> Response {
    let ctx = Ctx::load(studio, &headers).await;
    let latest = match publications::list_public(&ctx.studio.pool, None).await {
        Ok(page) => page.rows,
        Err(error) => return ctx.fail(error),
    };
    let settings = ctx.studio.settings();
    let latest: Vec<_> = latest.into_iter().take(6).collect();
    let running = ctx.studio.youtube_ready() || !latest.is_empty();
    let pitch = settings
        .pitch
        .as_deref()
        .unwrap_or(if running { PITCH } else { PREPARING_PITCH });
    let body = html! {
        section class="ccs-hero" {
            h1 { "Community-Clips" }
            p class="ccs-lead" {
                (pitch)
            }
            @if !settings.enabled {
                (status_banner("Einreichungen pausiert.", "Das Team nimmt gerade keine neuen Clips an."))
            }
            div class="ccs-actions" {
                (hero_action(&ctx.access, ctx.studio.accepts_clips()))
                @if !latest.is_empty() {
                    a class="ccs-btn ccs-btn-lg" href=(path("/abstimmung")) { "Zur Abstimmung" }
                }
            }
        }
        section class="ccs-section" aria-labelledby="ablauf" {
            (super::section_head("ablauf", "So läuft es ab"))
            (steps(running))
        }
        @if running {
            section class="ccs-section" aria-labelledby="neueste-videos" {
                (super::section_head("neueste-videos", "Neueste Videos"))
                @if latest.is_empty() { (video_placeholder()) } @else { (video_grid(&latest)) }
            }
        }
    };
    ctx.page("Übersicht", Nav::Home, &path("/"), body)
}

pub async fn submit(State(studio): State<Shared>, headers: HeaderMap) -> Response {
    let ctx = Ctx::load(studio, &headers).await;
    let here = path("/einreichen");
    let viewer = match gate(&ctx.access, Action::Submit, &here) {
        Ok(viewer) => viewer,
        Err(markup) => return ctx.page("Einreichen", Nav::Submit, &here, markup),
    };
    let settings = ctx.studio.settings();
    let license = settings
        .license_version
        .clone()
        .zip(settings.license_text.clone());
    let max_mb = super::megabytes(ctx.studio.cfg.max_upload_bytes);
    let body = html! {
        h1 { "Clip einreichen" }
        @if !settings.enabled {
            (super::empty_state(&ctx.studio, "pause", "Einreichungen pausiert", "Gerade nimmt das Team keine neuen Clips an.", "Sobald es weitergeht, sagt das Team im Ankündigungskanal Bescheid."))
        } @else if let Some((version, text)) = license {
            form class="ccs-panel ccs-stack ccs-submit" data-api=(format!("POST {}", api("/clips/link"))) data-upload="clip" data-finish=(api("/clips/upload")) data-choice {
                input type="hidden" name="license_version" value=(version);
                fieldset class="ccs-segments" {
                    legend { "Woher kommt dein Clip?" }
                    label { input type="radio" name="source" value="link" checked; span { "Link" } }
                    label { input type="radio" name="source" value="file"; span { "Datei" } }
                }
                fieldset class="ccs-source" data-choice-for="link" {
                    legend class="ccs-sr" { "Link" }
                    label for="clip-url" { "Link zum Clip" }
                    input id="clip-url" type="url" name="url" required inputmode="url" placeholder="https://clips.twitch.tv/…" autocomplete="off" aria-describedby="clip-url-hint";
                    p id="clip-url-hint" class="ccs-meta" { "Twitch-Clips, Medal-Clips oder YouTube-Videos in mindestens 720p." }
                }
                fieldset class="ccs-source" data-choice-for="file" hidden disabled {
                    legend class="ccs-sr" { "Datei" }
                    label for="clip-file" { "Videodatei" }
                    (fragments::file_picker("clip-file", html! {
                        input id="clip-file" class="ccs-file-input" type="file" name="file" required accept="video/mp4,video/quicktime,video/webm,video/x-matroska,.mkv" aria-describedby="clip-file-name clip-file-hint";
                    }))
                    p id="clip-file-hint" class="ccs-meta" { "MP4, MOV, WebM oder MKV, mindestens 720p, bis " (max_mb) " MB. Unterbrochene Uploads setzen beim nächsten Versuch fort." }
                }
                (hide_credit_box("hide-credit"))
                section aria-labelledby="license-title" {
                    h2 id="license-title" { "Nutzungsbedingungen" }
                    div class="ccs-license" tabindex="0" role="region" aria-labelledby="license-title" { (text) }
                    p class="ccs-meta" { (super::version_label(&version)) ". Angemeldet als " (viewer.session.name()) "." }
                }
                (accept_box(settings.license_checkbox.as_deref(), "accept"))
                progress class="ccs-progress" max="100" value="0" hidden {}
                button class="ccs-btn ccs-btn-primary ccs-btn-lg" { "Clip einreichen" }
            }
        } @else {
            (super::empty_state(&ctx.studio, "info", "Noch nicht bereit", "Die Nutzungsbedingungen fehlen noch. Das Team richtet sie gerade ein.", "Sobald sie stehen, kannst du hier Clips einreichen."))
        }
    };
    ctx.page("Einreichen", Nav::Submit, &here, body)
}

fn hide_credit_box(id: &str) -> Markup {
    html! {
        label class="ccs-check" for=(id) {
            input id=(id) type="checkbox" name="hide_credit" value="true";
            span { "Ohne Namensnennung: Mein Name erscheint nicht in der Videobeschreibung und nicht in der Ankündigung." }
        }
    }
}

fn accept_box(text: Option<&str>, id: &str) -> Markup {
    html! {
        label class="ccs-check" for=(id) {
            input id=(id) type="checkbox" name="accept" value="true" required;
            span { (text.unwrap_or("Ich habe die Nutzungsbedingungen gelesen und stimme zu.")) }
        }
    }
}

pub async fn votes(
    State(studio): State<Shared>,
    headers: HeaderMap,
    PageParams(query): PageParams<PageQuery>,
) -> Response {
    let ctx = Ctx::load(studio, &headers).await;
    let page = match publications::list_public(&ctx.studio.pool, query.before).await {
        Ok(page) => page,
        Err(error) => return ctx.fail(error),
    };
    let base = path("/abstimmung");
    let running = ctx.studio.youtube_ready() || !page.rows.is_empty() || query.before.is_some();
    let body = html! {
        h1 { "Abstimmung" }
        @if running {
            p class="ccs-lead" { "Jedes Community-Video ist sieben Tage lang zur Abstimmung offen. Eine Stimme pro Video, du kannst sie jederzeit ändern." }
        }
        @if !running {
            (super::empty_state(&ctx.studio, "vote", "Noch keine Abstimmung", "Das Team sammelt gerade Clips für das erste Community-Video. Einen Termin gibt es noch nicht.", html! {
                @if ctx.studio.accepts_clips() {
                    "Bis dahin kannst du " a class="ccs-touch" href=(path("/einreichen")) { "eigene Clips einreichen" } "."
                } @else {
                    "Einreichungen sind gerade pausiert."
                }
            }))
        } @else if page.rows.is_empty() && query.before.is_none() {
            (super::empty_state(&ctx.studio, "vote", "Gerade läuft keine Abstimmung", "Im Moment ist kein Community-Video zur Abstimmung offen.", "Sobald ein neues Video erscheint, startet hier die Abstimmung für sieben Tage."))
        } @else {
            (video_grid(&page.rows))
            (more_link(page.next_before_id, &base))
        }
    };
    ctx.page("Abstimmung", Nav::Vote, &base, body)
}

pub async fn vote(
    State(studio): State<Shared>,
    headers: HeaderMap,
    PagePath(publication_id): PagePath<i64>,
) -> Response {
    let ctx = Ctx::load(studio, &headers).await;
    let here = path(&format!("/abstimmung/{publication_id}"));
    let (publication, items) = match publications::get(&ctx.studio.pool, publication_id).await {
        Ok(found) => found,
        Err(error) => return ctx.fail(error),
    };
    if publication.state != PublicationState::Public.as_str() {
        return ctx.fail(dl_clip_studio::Error::NotFound);
    }
    let open = publication
        .vote_closes_at
        .is_some_and(|closes| closes > Utc::now());
    let panel =
        match gate(&ctx.access, Action::Vote, &here) {
            Ok(viewer) => {
                let tally =
                    match voting::tally_for(&ctx.studio.pool, publication_id, viewer.discord_id())
                        .await
                    {
                        Ok(tally) => tally,
                        Err(error) => return ctx.fail(error),
                    };
                let choices: Vec<(i64, String)> = items
                    .iter()
                    .map(|item| (item.clip_id, item.public_name()))
                    .collect();
                let result = if open || tally.is_some() {
                    Vec::new()
                } else {
                    match voting::result(&ctx.studio.pool, publication_id).await {
                        Ok(result) => result,
                        Err(error) => return ctx.fail(error),
                    }
                };
                fragments::vote_panel(&publication, tally.as_ref(), &choices, open, &result)
            }
            Err(markup) => markup,
        };
    let body = html! {
        h1 { "Community-Video vom " (publication.public_at.map(berlin_date).unwrap_or_default()) }
        @if let Some(video_id) = &publication.video_id {
            p { a class="ccs-btn" href={ "https://www.youtube.com/watch?v=" (video_id) } rel="noopener noreferrer" target="_blank" { "Video auf YouTube ansehen" } }
        }
        @if let Some(closes) = publication.vote_closes_at {
            p class="ccs-meta" { @if open { "Abstimmung offen bis " (super::berlin_datetime(closes)) "." } @else { "Abstimmung beendet am " (super::berlin_datetime(closes)) "." } }
        }
        (panel)
    };
    ctx.page("Abstimmung", Nav::Vote, &here, body)
}

pub async fn mine(
    State(studio): State<Shared>,
    headers: HeaderMap,
    PageParams(query): PageParams<PageQuery>,
) -> Response {
    let ctx = Ctx::load(studio, &headers).await;
    let here = path("/meine-clips");
    let Some(session) = ctx.access.session().cloned() else {
        let markup = match gate(&ctx.access, Action::Submit, &here) {
            Ok(_) => html! {},
            Err(markup) => markup,
        };
        return ctx.page("Meine Clips", Nav::Mine, &here, markup);
    };
    let discord_id = i64::try_from(session.user_id).unwrap_or_default();
    let page = match clips::list_by_creator(&ctx.studio.pool, discord_id, query.before).await {
        Ok(page) => page,
        Err(error) => return ctx.fail(error),
    };
    let ids: Vec<i64> = page.rows.iter().map(|clip| clip.id).collect();
    let rejections = match clips::rejections(&ctx.studio.pool, &ids).await {
        Ok(rejections) => rejections,
        Err(error) => return ctx.fail(error),
    };
    let has_data = match privacy::has_data(&ctx.studio.pool, discord_id).await {
        Ok(has_data) => has_data,
        Err(error) => return ctx.fail(error),
    };
    let consents = match consent::for_subject(
        &ctx.studio.pool,
        SubjectKind::Discord,
        &discord_id.to_string(),
    )
    .await
    {
        Ok(rows) => rows,
        Err(error) => return ctx.fail(error),
    };
    let active = consents.iter().find(|row| row.revoked_at.is_none());
    let first_page = query.before.is_none();
    let body = html! {
        h1 { "Meine Clips" }
        @if first_page && !page.rows.is_empty() {
            (stats(&page.rows, page.next_before_id.is_some()))
        }
        section class="ccs-section" aria-labelledby="eingereicht" {
            (super::section_head("eingereicht", "Eingereichte Clips"))
            div class="ccs-panel" {
                @if page.rows.is_empty() {
                    p class="ccs-empty" {
                        "Du hast noch keine Clips eingereicht. "
                        @if ctx.studio.accepts_clips() {
                            a class="ccs-touch" href=(path("/einreichen")) { "Jetzt einreichen" }
                        } @else {
                            "Einreichungen sind gerade pausiert."
                        }
                    }
                } @else {
                    ul class="ccs-list" { @for clip in &page.rows { (fragments::my_clip_row(clip, rejections.get(&clip.id), ctx.studio.cfg.max_upload_bytes)) } }
                    (more_link(page.next_before_id, &here))
                }
            }
        }
        @if active.is_some() || !page.rows.is_empty() {
            section class="ccs-section" id="consent" aria-labelledby="zustimmung" {
                (super::section_head("zustimmung", "Zustimmung"))
                div class="ccs-panel" {
                    @match active {
                        Some(row) => {
                            p { "Du hast den Nutzungsbedingungen (" (super::version_label(&row.license_version)) ") am " (berlin_date(row.granted_at)) " zugestimmt." }
                            form data-api=(format!("POST {}", api("/me/consent/revoke"))) data-confirm="Zustimmung widerrufen? Deine noch nicht verwendeten Clips werden zurückgezogen. Bereits veröffentlichte Videos bleiben online. Sollen sie weg, schreib dem Team." {
                                button class="ccs-btn" { "Zustimmung widerrufen" }
                            }
                        }
                        None => p { "Es liegt keine aktive Zustimmung vor." }
                    }
                }
            }
        }
        section class="ccs-privacy" aria-labelledby="deine-daten" {
            div class="ccs-privacy-head" {
                (super::icon("shield"))
                h2 id="deine-daten" { "Deine Daten" }
            }
            @if has_data {
                p { "Lade alles herunter, was zu deinem Konto gespeichert ist, oder lösche es." }
                div class="ccs-actions" {
                    a class="ccs-btn" href=(api("/me/export")) { "Daten herunterladen" }
                    form data-api=(format!("POST {}", api("/me/erase"))) data-confirm="Alle deine Clip-Studio-Daten endgültig löschen? Das lässt sich nicht rückgängig machen. Bereits veröffentlichte Videos bleiben online. Sollen sie weg, schreib vorher dem Team. Ein Sperrvermerk bleibt, damit deine Clips nicht ohne neue Zustimmung wieder übernommen werden." {
                        input type="hidden" name="confirm" value="true";
                        button class="ccs-btn ccs-btn-quiet" { "Alles löschen" }
                    }
                }
            } @else {
                p { "Zu deinem Konto sind hier keine Daten gespeichert, die du herunterladen oder löschen kannst. Hast du früher schon einmal gelöscht, bleibt ein Sperrvermerk, damit deine Clips nicht ohne neue Zustimmung wieder übernommen werden." }
            }
        }
    };
    ctx.page("Meine Clips", Nav::Mine, &here, body)
}

fn count_label(count: usize, more: bool) -> String {
    if more {
        format!("{count}+")
    } else {
        count.to_string()
    }
}

fn stats(rows: &[Clip], more: bool) -> Markup {
    let published = rows
        .iter()
        .filter(|clip| ClipState::parse(&clip.state) == Some(ClipState::Published))
        .count();
    html! {
        ul class="ccs-stats" {
            li class="ccs-stat" {
                span class="ccs-stat-label" { "Eingereicht" }
                strong class="ccs-stat-value" { (count_label(rows.len(), more)) }
                span class="ccs-meta" { "Clips insgesamt" }
            }
            li class="ccs-stat" {
                span class="ccs-stat-label" { "Im Video" }
                strong class="ccs-stat-value" { (count_label(published, more)) }
                span class="ccs-meta" { "Clips in einem Community-Video" }
            }
        }
    }
}
