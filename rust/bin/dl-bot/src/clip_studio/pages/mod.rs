pub mod fragments;
mod member;
mod studio;

use axum::http::HeaderMap;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::Router;
use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Europe::Berlin;
use dl_clip_studio::model::{Action, Role};
use maud::{html, Markup, DOCTYPE};

use super::auth::{self, Access, Viewer};
use super::{Shared, Studio, BASE};

pub fn berlin_date(at: DateTime<Utc>) -> String {
    at.with_timezone(&Berlin).format("%d.%m.%Y").to_string()
}

pub fn berlin_datetime(at: DateTime<Utc>) -> String {
    at.with_timezone(&Berlin)
        .format("%d.%m.%Y, %H:%M Uhr")
        .to_string()
}

pub fn berlin_input(at: DateTime<Utc>) -> String {
    at.with_timezone(&Berlin)
        .format("%Y-%m-%dT%H:%M")
        .to_string()
}

pub fn parse_berlin_input(raw: &str) -> Option<DateTime<Utc>> {
    let naive = NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%dT%H:%M").ok()?;
    Berlin
        .from_local_datetime(&naive)
        .earliest()
        .map(|at| at.with_timezone(&Utc))
}

pub fn duration_label(ms: Option<i32>) -> String {
    ms.map(|ms| {
        let seconds = ms.max(0) / 1000;
        format!("{}:{:02}", seconds / 60, seconds % 60)
    })
    .unwrap_or_else(|| "unbekannt".into())
}

pub fn path(rest: &str) -> String {
    format!("{BASE}{rest}")
}

fn login_url(next: &str) -> String {
    let encoded: String = url::form_urlencoded::byte_serialize(next.as_bytes()).collect();
    format!("/api/auth/discord/login?next={encoded}")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Home,
    Submit,
    Vote,
    Mine,
    Studio,
    Settings,
    None,
}

fn role_label(role: Role) -> &'static str {
    match role {
        Role::Owner => "Owner",
        Role::Cutter => "Cutter",
        Role::Mod => "Moderation",
        Role::Member => "Mitglied",
    }
}

fn nav_link(label: &str, href: String, current: bool) -> Markup {
    html! {
        a href=(href) aria-current=[current.then_some("page")] { (label) }
    }
}

fn header(access: &Access, active: Nav, here: &str) -> Markup {
    let viewer = access.viewer();
    let can = |action| viewer.is_some_and(|v: &Viewer| v.can(action));
    html! {
        header class="ccs-top" {
            div class="ccs-top-inner" {
                a class="ccs-brand" href=(path("/")) { "Community-Clips" }
                nav class="ccs-nav" aria-label="Clip Studio" {
                    (nav_link("Übersicht", path("/"), active == Nav::Home))
                    (nav_link("Einreichen", path("/einreichen"), active == Nav::Submit))
                    (nav_link("Abstimmung", path("/abstimmung"), active == Nav::Vote))
                    @if viewer.is_some() {
                        (nav_link("Meine Clips", path("/meine-clips"), active == Nav::Mine))
                    }
                    @if can(Action::ViewPool) {
                        (nav_link("Studio", path("/studio"), active == Nav::Studio))
                    }
                    @if can(Action::Configure) {
                        (nav_link("Einstellungen", path("/studio/einstellungen"), active == Nav::Settings))
                    }
                }
                div class="ccs-who" {
                    @match access {
                        Access::Anonymous => {
                            a class="ccs-btn ccs-btn-primary" href=(login_url(here)) { "Mit Discord anmelden" }
                        }
                        _ => {
                            @if let Some(session) = access.session() {
                                span class="ccs-who-name" { (session.name()) }
                            }
                            @if let Some(viewer) = viewer {
                                span class="ccs-chip" { (role_label(viewer.role)) }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub fn layout(
    studio: &Studio,
    access: &Access,
    title: &str,
    active: Nav,
    here: &str,
    body: Markup,
) -> Markup {
    html! {
        (DOCTYPE)
        html lang="de" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                meta name="robots" content="noindex";
                title { (title) " · Community-Clips" }
                link rel="stylesheet" href="/brand/tokens.css";
                link rel="stylesheet" href="/brand/nav.css";
                link rel="stylesheet" href=(studio.assets.css_url());
                script src="/brand/nav.js" defer data-footer="false" {}
                script src=(studio.assets.js_url()) defer {}
            }
            body class="brand-body ccs" data-base=(BASE) {
                a class="ccs-skip" href="#inhalt" { "Zum Inhalt springen" }
                (header(access, active, here))
                main id="inhalt" class="ccs-main" tabindex="-1" { (body) }
                div id="ccs-toast" class="ccs-toast" role="status" aria-live="polite" {}
            }
        }
    }
}

pub fn notice(title: &str, text: &str, action: Option<(&str, String)>) -> Markup {
    html! {
        section class="ccs-notice" {
            h1 { (title) }
            p { (text) }
            @if let Some((label, href)) = action {
                p { a class="ccs-btn ccs-btn-primary" href=(href) { (label) } }
            }
        }
    }
}

pub fn gate<'a>(access: &'a Access, action: Action, here: &str) -> Result<&'a Viewer, Markup> {
    match access {
        Access::Anonymous => Err(notice(
            "Anmeldung nötig",
            "Melde dich mit deinem Discord-Konto an, um diesen Bereich zu nutzen.",
            Some(("Mit Discord anmelden", login_url(here))),
        )),
        Access::Outsider(_) => Err(notice(
            "Nur für Mitglieder",
            "Dieser Bereich ist Mitgliedern der Deutschen Deadlock Community vorbehalten.",
            Some(("Server beitreten", "/beitreten/".into())),
        )),
        Access::Unknown(_) => Err(notice(
            "Mitgliedschaft nicht prüfbar",
            "Discord antwortet gerade nicht. Bitte lade die Seite gleich neu.",
            None,
        )),
        Access::Member(viewer) if viewer.can(action) => Ok(viewer),
        Access::Member(_) => Err(notice(
            "Kein Zugriff",
            "Für diesen Bereich fehlt dir die passende Rolle.",
            Some(("Zur Übersicht", path("/"))),
        )),
    }
}

pub fn error_page(studio: &Studio, access: &Access, error: dl_clip_studio::Error) -> Response {
    let fail = super::Fail::from(error);
    let body = notice(
        "Das hat nicht geklappt",
        &fail.message,
        Some(("Zur Übersicht", path("/"))),
    );
    (
        fail.status,
        layout(studio, access, "Fehler", Nav::None, &path("/"), body),
    )
        .into_response()
}

pub struct Ctx {
    pub studio: Shared,
    pub access: Access,
}

impl Ctx {
    pub async fn load(studio: Shared, headers: &HeaderMap) -> Self {
        let access = auth::resolve(&studio, headers).await;
        Self { studio, access }
    }

    pub fn page(&self, title: &str, active: Nav, here: &str, body: Markup) -> Response {
        layout(&self.studio, &self.access, title, active, here, body).into_response()
    }

    pub fn fail(&self, error: dl_clip_studio::Error) -> Response {
        error_page(&self.studio, &self.access, error)
    }
}

async fn root_redirect() -> Redirect {
    Redirect::permanent(&path("/"))
}

const LEGACY_REDIRECTS: &[(&str, &str)] = &[
    ("/submit", "/einreichen"),
    ("/submit/", "/einreichen"),
    ("/vote", "/abstimmung"),
    ("/vote/", "/abstimmung"),
    ("/vote/{*rest}", "/abstimmung"),
    ("/privacy", "/meine-clips"),
    ("/privacy/", "/meine-clips"),
    ("/self", "/meine-clips"),
    ("/self/", "/meine-clips"),
    ("/self/{*rest}", "/meine-clips"),
    ("/login", "/"),
    ("/oauth-complete", "/"),
    ("/review", "/studio"),
    ("/review/", "/studio"),
    ("/review/{*rest}", "/studio"),
    ("/team", "/studio"),
    ("/team/", "/studio"),
    ("/team/{*rest}", "/studio"),
    ("/owner", "/studio/einstellungen"),
    ("/owner/", "/studio/einstellungen"),
    ("/owner/{*rest}", "/studio/einstellungen"),
    ("/studio/", "/studio"),
    ("/{guild}/", "/studio"),
    ("/{guild}/ops.html", "/studio"),
];

fn legacy_redirects(router: Router<Shared>) -> Router<Shared> {
    LEGACY_REDIRECTS.iter().fold(router, |router, (old, new)| {
        let target = path(new);
        router.route(
            &path(old),
            get(move || async move { Redirect::permanent(&target) }),
        )
    })
}

pub fn router() -> Router<Shared> {
    legacy_redirects(Router::new())
        .route(BASE, get(root_redirect))
        .route(&path("/"), get(member::home))
        .route(&path("/einreichen"), get(member::submit))
        .route(&path("/abstimmung"), get(member::votes))
        .route(&path("/abstimmung/{publication}"), get(member::vote))
        .route(&path("/meine-clips"), get(member::mine))
        .route(&path("/studio"), get(studio::pool))
        .route(&path("/studio/projekte/{id}"), get(studio::project))
        .route(&path("/studio/veroeffentlichen/{id}"), get(studio::publish))
        .route(&path("/studio/einstellungen"), get(studio::settings))
}
