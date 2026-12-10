use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::Utc;
use dl_clip_studio::consent;
use dl_clip_studio::model::{Action, Publication, PublicationState, SubjectKind};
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

fn publication_list(rows: &[Publication], empty: &str) -> Markup {
    html! {
        @if rows.is_empty() {
            p class="ccs-empty" { (empty) }
        } @else {
            ul class="ccs-list" {
                @for publication in rows {
                    li class="ccs-row" {
                        div class="ccs-grow" {
                            strong { "Community-Video vom " (publication.public_at.map(berlin_date).unwrap_or_default()) }
                            @if let Some(closes) = publication.vote_closes_at {
                                p class="ccs-meta" {
                                    @if closes > Utc::now() { "Abstimmung offen bis " (berlin_date(closes)) } @else { "Abstimmung beendet" }
                                }
                            }
                        }
                        a class="ccs-btn" href=(path(&format!("/abstimmung/{}", publication.id))) { "Öffnen" }
                    }
                }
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

fn hero_action(access: &Access) -> Markup {
    let (label, href) = match access {
        Access::Member(viewer) if viewer.can(Action::Submit) => {
            ("Clip einreichen", path("/einreichen"))
        }
        Access::Member(_) => ("Meine Clips", path("/meine-clips")),
        Access::Anonymous => ("Mit Discord anmelden", login_url(&path("/einreichen"))),
        Access::Outsider(_) => ("Server beitreten", route_probe::JOIN.into()),
        Access::Unknown(_) => ("Seite neu laden", path("/")),
    };
    html! { a class="world-button" href=(href) { (label) } }
}

fn alley_picture() -> Markup {
    let alley = route_probe::WORLD_ALLEY;
    html! {
        picture class="world-picture" {
            source type="image/avif" srcset={ (alley) "-960.avif 960w, " (alley) "-1920.avif 1920w" } sizes="(min-width: 1380px) 1380px, 100vw";
            img src={ (alley) "-1920.webp" } srcset={ (alley) "-960.webp 960w, " (alley) "-1920.webp 1920w" } sizes="(min-width: 1380px) 1380px, 100vw" alt="" width="1920" height="1080" fetchpriority="high";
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
    let body = html! {
        section class="ccs-hero world-hero world-small-hero" {
            (alley_picture())
            div class="world-wrap" {
                div class="world-copy" {
                    h1 { "Community-Clips" }
                    p {
                        (settings.pitch.clone().unwrap_or_else(|| "Deine besten Deadlock-Momente im nächsten Community-Video. Reich Clips ein, stimm über die Highlights ab und finde dich im Abspann wieder.".into()))
                    }
                    @if !settings.enabled { p class="ccs-callout" { "Einreichungen sind gerade pausiert." } }
                    div class="world-actions" {
                        (hero_action(&ctx.access))
                        a class="world-button world-button--outline" href=(path("/abstimmung")) { "Zur Abstimmung" }
                    }
                }
            }
        }
        section class="ccs-section" aria-labelledby="neueste-videos" {
            h2 class="ccs-label" id="neueste-videos" { span { "Neueste Videos" } i {} }
            div class="ccs-panel" {
                (publication_list(&latest.into_iter().take(5).collect::<Vec<_>>(), "Noch ist kein Community-Video erschienen."))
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
    let max_mb = ctx.studio.cfg.max_upload_bytes / (1024 * 1024);
    let body = html! {
        h1 { "Clip einreichen" }
        @if !settings.enabled {
            (super::notice("Einreichungen pausiert", "Gerade nimmt das Team keine neuen Clips an. Schau bald wieder vorbei.", None))
        } @else if let Some((version, text)) = license {
            section class="ccs-panel" {
                h2 { "Nutzungsbedingungen" }
                div class="ccs-license" { (text) }
                p class="ccs-meta" { "Version " (version) ". Angemeldet als " (viewer.session.name()) "." }
            }
            div class="ccs-split" {
                section class="ccs-panel" {
                    h2 { "Link einreichen" }
                    p class="ccs-meta" { "Twitch-Clips, Medal-Clips oder YouTube-Videos in mindestens 720p." }
                    form class="ccs-stack" data-api=(format!("POST {}", api("/clips/link"))) data-reset {
                        input type="hidden" name="license_version" value=(version);
                        label for="clip-url" { "Link zum Clip" }
                        input id="clip-url" type="url" name="url" required inputmode="url" placeholder="https://clips.twitch.tv/…" autocomplete="off";
                        (hide_credit_box("hide-credit-link"))
                        (accept_box(settings.license_checkbox.as_deref(), "accept-link"))
                        button class="ccs-btn ccs-btn-primary" { "Link einreichen" }
                    }
                }
                section class="ccs-panel" {
                    h2 { "Datei hochladen" }
                    p class="ccs-meta" { "MP4, MOV, WebM oder MKV, mindestens 720p, bis " (max_mb) " MB. Unterbrochene Uploads setzen beim nächsten Versuch fort." }
                    form class="ccs-stack" data-upload="clip" data-finish=(api("/clips/upload")) {
                        input type="hidden" name="license_version" value=(version);
                        label for="clip-file" { "Videodatei" }
                        (fragments::file_picker("clip-file", html! {
                            input id="clip-file" class="ccs-file-input" type="file" name="file" required accept="video/mp4,video/quicktime,video/webm,video/x-matroska,.mkv" aria-describedby="clip-file-name";
                        }))
                        (hide_credit_box("hide-credit-file"))
                        (accept_box(settings.license_checkbox.as_deref(), "accept-file"))
                        progress class="ccs-progress" max="100" value="0" hidden {}
                        button class="ccs-btn ccs-btn-primary" { "Hochladen und einreichen" }
                    }
                }
            }
        } @else {
            (super::notice("Noch nicht bereit", "Die Nutzungsbedingungen fehlen noch. Das Team richtet sie gerade ein.", None))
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
    let body = html! {
        h1 { "Abstimmung" }
        p class="ccs-lead" { "Jedes Community-Video ist sieben Tage lang zur Abstimmung offen. Eine Stimme pro Video, du kannst sie jederzeit ändern." }
        div class="ccs-panel" {
            (publication_list(&page.rows, "Gerade läuft keine Abstimmung."))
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
    let body = html! {
        h1 { "Meine Clips" }
        section class="ccs-panel" {
            h2 { "Eingereichte Clips" }
            @if page.rows.is_empty() {
                p class="ccs-empty" { "Du hast noch keine Clips eingereicht. " a href=(path("/einreichen")) { "Jetzt einreichen" } }
            } @else {
                ul class="ccs-list" { @for clip in &page.rows { (fragments::my_clip_row(clip)) } }
                (more_link(page.next_before_id, &here))
            }
        }
        section class="ccs-panel" id="consent" {
            h2 { "Zustimmung" }
            @match active {
                Some(row) => {
                    p { "Du hast den Nutzungsbedingungen (Version " (row.license_version) ") am " (berlin_date(row.granted_at)) " zugestimmt." }
                    form data-api=(format!("POST {}", api("/me/consent/revoke"))) data-confirm="Zustimmung widerrufen? Deine noch nicht verwendeten Clips werden zurückgezogen. Bereits veröffentlichte Videos prüft das Team." {
                        button class="ccs-btn ccs-btn-danger" { "Zustimmung widerrufen" }
                    }
                }
                None => p { "Es liegt keine aktive Zustimmung vor." }
            }
        }
        section class="ccs-panel" {
            h2 { "Deine Daten" }
            p { "Lade alle gespeicherten Daten zu deinem Konto herunter oder lösche sie vollständig." }
            div class="ccs-inline" {
                a class="ccs-btn" href=(api("/me/export")) { "Daten herunterladen" }
                form data-api=(format!("POST {}", api("/me/erase"))) data-confirm="Alle deine Clip-Studio-Daten endgültig löschen? Das lässt sich nicht rückgängig machen." {
                    input type="hidden" name="confirm" value="true";
                    button class="ccs-btn ccs-btn-danger" { "Alles löschen" }
                }
            }
        }
    };
    ctx.page("Meine Clips", Nav::Mine, &here, body)
}
