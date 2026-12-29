pub mod fragments;
mod member;
pub mod queue;
pub mod steps;
mod studio;
pub use studio::publication_view;

use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::header::ACCEPT;
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::Router;
use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Europe::Berlin;
use dl_clip_studio::model::{Action, Role};
use maud::{html, Markup, DOCTYPE};
use serde::de::DeserializeOwned;

use super::auth::{self, Access, Viewer};
use super::{route_probe, Shared, Studio, BASE};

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

pub fn duration_label(ms: Option<i32>) -> Option<String> {
    ms.map(|ms| {
        let seconds = ms.max(0) / 1000;
        format!("{}:{:02}", seconds / 60, seconds % 60)
    })
}

pub fn megabytes(bytes: u64) -> u64 {
    bytes / (1024 * 1024)
}

pub fn joined(parts: impl IntoIterator<Item = Option<String>>) -> String {
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

pub fn version_label(version: &str) -> String {
    let number = version.strip_prefix("ddc-v").unwrap_or(version);
    format!("Version {number}")
}

pub fn path(rest: &str) -> String {
    format!("{BASE}{rest}")
}

pub fn login_url(next: &str) -> String {
    let encoded: String = url::form_urlencoded::byte_serialize(next.as_bytes()).collect();
    format!("{}?next={encoded}", route_probe::LOGIN)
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
        a class="ccs-tab" href=(href) aria-current=[current.then_some("page")] { (label) }
    }
}

pub fn icon(name: &str) -> Markup {
    html! {
        svg class="ccs-icon" viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false" {
            @match name {
                "info" => { circle cx="12" cy="12" r="10" {} path d="M12 16v-4" {} path d="M12 8h.01" {} }
                "pause" => { circle cx="12" cy="12" r="10" {} line x1="10" y1="15" x2="10" y2="9" {} line x1="14" y1="15" x2="14" y2="9" {} }
                "vote" => { path d="m9 12 2 2 4-4" {} path d="M5 7c0-1.1.9-2 2-2h10a2 2 0 0 1 2 2v12H5V7Z" {} path d="M22 19H2" {} }
                "film" => { rect x="3" y="3" width="18" height="18" rx="2" {} path d="M7 3v18M3 7.5h4M3 12h18M3 16.5h4M17 3v18M17 7.5h4M17 16.5h4" {} }
                "upload" => { path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" {} polyline points="17 8 12 3 7 8" {} line x1="12" y1="3" x2="12" y2="15" {} }
                "back" => { path d="m15 18-6-6 6-6" {} }
                "shield" => { path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" {} }
                "search" => { circle cx="11" cy="11" r="8" {} path d="m21 21-4.3-4.3" {} }
                _ => { circle cx="12" cy="12" r="10" {} }
            }
        }
    }
}

pub fn section_head(id: &str, title: &str) -> Markup {
    html! {
        div class="ccs-sechead" {
            span class="ccs-deco" aria-hidden="true" {}
            h2 id=(id) { (title) }
        }
    }
}

pub fn announce_url(studio: &Studio) -> Option<String> {
    studio.settings().announce_channel_id.map(|channel| {
        format!(
            "https://discord.com/channels/{}/{channel}",
            studio.cfg.guild_id
        )
    })
}

pub fn empty_state(
    studio: &Studio,
    icon_name: &str,
    title: &str,
    text: &str,
    next: impl maud::Render,
) -> Markup {
    html! {
        section class="ccs-empty-card" {
            span class="ccs-empty-icon" { (icon(icon_name)) }
            h2 { (title) }
            p { (text) }
            p class="ccs-next" { (next) }
            div class="ccs-actions ccs-actions-center" {
                @if let Some(url) = announce_url(studio) {
                    a class="ccs-btn" href=(url) rel="noopener noreferrer" target="_blank" { "Zum Ankündigungskanal" }
                }
                a class="ccs-btn ccs-btn-quiet" href=(path("/")) { "Zur Übersicht" }
            }
        }
    }
}

fn header(access: &Access, active: Nav, here: &str) -> Markup {
    let viewer = access.viewer();
    let can = |action| viewer.is_some_and(|v: &Viewer| v.can(action));
    let team = can(Action::ViewPool) || can(Action::Configure);
    html! {
        header class="ccs-top" {
            div class="ccs-top-inner" {
                div class="ccs-brandbox" {
                    a class="ccs-title" href=(path("/")) { "Community-Clips" }
                    a class="ccs-back" href="/" { (icon("back")) span { "Zur Hauptseite" } }
                }
                nav class="ccs-nav" aria-label="Clip Studio" {
                    div class="ccs-tabs" {
                        (nav_link("Übersicht", path("/"), active == Nav::Home))
                        @if matches!(access, Access::Anonymous) || viewer.is_some() {
                            (nav_link("Einreichen", path("/einreichen"), active == Nav::Submit))
                        }
                        (nav_link("Abstimmung", path("/abstimmung"), active == Nav::Vote))
                        @if access.session().is_some() {
                            (nav_link("Meine Clips", path("/meine-clips"), active == Nav::Mine))
                        }
                    }
                    @if team {
                        div class="ccs-tabs ccs-tabs-team" {
                            span class="ccs-team-label" { "Team" }
                            @if can(Action::ViewPool) {
                                (nav_link("Studio", path("/studio"), active == Nav::Studio))
                            }
                            @if can(Action::Configure) {
                                (nav_link("Einstellungen", path("/studio/einstellungen"), active == Nav::Settings))
                            }
                        }
                    }
                }
                div class="ccs-who" {
                    @match access {
                        Access::Anonymous => {
                            a class="ccs-btn ccs-btn-primary" href=(login_url(here)) { span class="ccs-long" { "Mit Discord anmelden" } span class="ccs-short" { "Anmelden" } }
                        }
                        _ => {
                            @if let Some(session) = access.session() {
                                span class="ccs-who-name" { (session.name()) }
                            }
                            @if let Some(viewer) = viewer {
                                span class="ccs-role" { (role_label(viewer.role)) }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn legal_footer() -> Markup {
    html! {
        footer class="ccs-foot" {
            nav class="ccs-foot-inner" aria-label="Rechtliches" {
                a href=(route_probe::IMPRINT) { "Impressum" }
                a href=(route_probe::PRIVACY) { "Datenschutz" }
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
    let wide = matches!(active, Nav::Studio | Nav::Settings);
    html! {
        (DOCTYPE)
        html lang="de" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                meta name="robots" content="noindex";
                title { (title) " · Community-Clips" }
                link rel="icon" type="image/png" href=(route_probe::BRAND_FAVICON);
                link rel="stylesheet" href=(route_probe::BRAND_TOKENS_CSS);
                link rel="stylesheet" href=(route_probe::BRAND_NAV_CSS);
                link rel="stylesheet" href=(route_probe::BRAND_WORLD_CSS);
                link rel="stylesheet" href=(studio.assets.css_url());
                script src=(route_probe::BRAND_NAV_JS) defer data-footer="false" {}
                script src=(studio.assets.js_url()) defer {}
            }
            body class="ccs" data-base=(BASE) {
                a class="ccs-skip" href="#inhalt" { "Zum Inhalt springen" }
                (header(access, active, here))
                main id="inhalt" class=(if wide { "ccs-main ccs-main-studio" } else { "ccs-main" }) tabindex="-1" { (body) }
                (legal_footer())
                div id="ccs-toast" class="ccs-toast" role="status" aria-live="polite" {}
            }
        }
    }
}

pub fn notice(title: &str, text: &str, action: Option<(&str, String)>) -> Markup {
    html! {
        section class="ccs-notice" {
            span class="ccs-empty-icon" { (icon("info")) }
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
            Some(("Server beitreten", route_probe::JOIN.into())),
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
    fail_page(studio, access, super::Fail::from(error))
}

pub fn fail_page(studio: &Studio, access: &Access, fail: super::Fail) -> Response {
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

pub fn download_failure(
    studio: &Studio,
    access: &Access,
    here: &str,
    fail: super::Fail,
) -> Response {
    if matches!(access, Access::Anonymous) || fail.status == StatusCode::UNAUTHORIZED {
        return Redirect::to(&login_url(here)).into_response();
    }
    let body = notice(
        "Download nicht möglich",
        &fail.message,
        Some(("Zurück", here.to_string())),
    );
    (
        fail.status,
        layout(
            studio,
            access,
            "Download nicht möglich",
            Nav::None,
            here,
            body,
        ),
    )
        .into_response()
}

fn not_found_page(studio: &Studio, access: &Access) -> Response {
    let body = notice(
        "Seite nicht gefunden",
        "Diese Adresse gibt es nicht oder nicht mehr. Vielleicht ist der Link veraltet oder unvollständig.",
        Some(("Zur Übersicht", path("/"))),
    );
    (
        StatusCode::NOT_FOUND,
        layout(
            studio,
            access,
            "Nicht gefunden",
            Nav::None,
            &path("/"),
            body,
        ),
    )
        .into_response()
}

fn wants_html(headers: &HeaderMap) -> bool {
    headers
        .get_all(ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|item| item.split(';').next().map(str::trim) == Some("text/html"))
}

async fn api_not_found(studio: &Shared, headers: &HeaderMap) -> Response {
    if !wants_html(headers) {
        return super::Fail::not_found().into_response();
    }
    let access = auth::resolve(studio, headers).await;
    not_found_page(studio, &access)
}

pub async fn fallback(State(studio): State<Shared>, uri: Uri, headers: HeaderMap) -> Response {
    if uri.path().starts_with(&path("/api/")) {
        return api_not_found(&studio, &headers).await;
    }
    let access = auth::resolve(&studio, &headers).await;
    not_found_page(&studio, &access)
}

pub async fn method_not_allowed(State(studio): State<Shared>, headers: HeaderMap) -> Response {
    if wants_html(&headers) {
        let access = auth::resolve(&studio, &headers).await;
        return not_found_page(&studio, &access);
    }
    super::Fail::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "Diese Aktion ist hier nicht möglich.",
    )
    .into_response()
}

pub struct ApiPath<T>(pub T);

impl<T> FromRequestParts<Shared> for ApiPath<T>
where
    T: DeserializeOwned + Send,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &Shared) -> Result<Self, Response> {
        match Path::<T>::from_request_parts(parts, state).await {
            Ok(Path(value)) => Ok(Self(value)),
            Err(_) => Err(api_not_found(state, &parts.headers).await),
        }
    }
}

pub struct PagePath<T>(pub T);

impl<T> FromRequestParts<Shared> for PagePath<T>
where
    T: DeserializeOwned + Send,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &Shared) -> Result<Self, Response> {
        match Path::<T>::from_request_parts(parts, state).await {
            Ok(Path(value)) => Ok(Self(value)),
            Err(_) => {
                let access = auth::resolve(state, &parts.headers).await;
                Err(not_found_page(state, &access))
            }
        }
    }
}

pub struct PageParams<T>(pub T);

impl<T> FromRequestParts<Shared> for PageParams<T>
where
    T: DeserializeOwned + Send,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &Shared) -> Result<Self, Response> {
        match Query::<T>::try_from_uri(&parts.uri) {
            Ok(Query(value)) => Ok(Self(value)),
            Err(_) => {
                let access = auth::resolve(state, &parts.headers).await;
                Err(not_found_page(state, &access))
            }
        }
    }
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
    ("/submit/index.html", "/einreichen"),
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
    ("/studio/login", "/"),
    ("/studio/oauth-complete", "/"),
    ("/review", "/studio"),
    ("/review/", "/studio"),
    ("/review/{*rest}", "/studio"),
    ("/team", "/studio"),
    ("/team/", "/studio"),
    ("/team/{*rest}", "/studio"),
    ("/owner", "/studio/einstellungen"),
    ("/owner/", "/studio/einstellungen"),
    ("/owner/{*rest}", "/studio/einstellungen"),
];

fn legacy_redirects(router: Router<Shared>, guild_id: u64) -> Router<Shared> {
    let guild_paths = [
        format!("/{guild_id}"),
        format!("/{guild_id}/"),
        format!("/{guild_id}/ops.html"),
    ];
    let fixed = LEGACY_REDIRECTS
        .iter()
        .map(|(old, new)| ((*old).to_string(), *new));
    let guild = guild_paths.into_iter().map(|old| (old, "/studio"));
    fixed.chain(guild).fold(router, |router, (old, new)| {
        let target = path(new);
        router.route(
            &path(&old),
            get(move || async move { Redirect::permanent(&target) }),
        )
    })
}

fn page_route<H, T>(router: Router<Shared>, rest: &str, handler: H) -> Router<Shared>
where
    H: axum::handler::Handler<T, Shared>,
    T: 'static,
{
    router
        .route(&path(rest), get(handler.clone()))
        .route(&path(&format!("{rest}/")), get(handler))
}

pub fn router(guild_id: u64) -> Router<Shared> {
    let router = legacy_redirects(Router::new(), guild_id)
        .route(BASE, get(root_redirect))
        .route(&path("/"), get(member::home));
    let router = page_route(router, "/einreichen", member::submit);
    let router = page_route(router, "/abstimmung", member::votes);
    let router = page_route(router, "/abstimmung/{publication}", member::vote);
    let router = page_route(router, "/meine-clips", member::mine);
    let router = page_route(router, "/studio", studio::pool);
    let router = page_route(router, "/studio/clips/{id}", studio::clip);
    let router = page_route(router, "/studio/projekte/{id}", studio::project);
    let router = page_route(router, "/studio/veroeffentlichen/{id}", studio::publish);
    page_route(router, "/studio/einstellungen", studio::settings)
}
