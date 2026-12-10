pub mod fragments;
mod member;
mod studio;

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
        a href=(href) aria-current=[current.then_some("page")] { (label) }
    }
}

fn header(access: &Access, active: Nav, here: &str) -> Markup {
    let viewer = access.viewer();
    let can = |action| viewer.is_some_and(|v: &Viewer| v.can(action));
    html! {
        header class="ccs-top" {
            div class="ccs-top-inner" {
                a class="ccs-brand" href="/" aria-label="Deutsche Deadlock Community, zur Startseite" {
                    img class="brand-logo" src=(route_probe::BRAND_LOGO) alt="" width="54" height="54";
                    img class="brand-wordmark-img" src=(route_probe::BRAND_WORDMARK) alt="" width="220" height="48";
                }
                span class="ccs-product" { "Community-Clips" }
                nav class="ccs-nav" aria-label="Clip Studio" {
                    (nav_link("Übersicht", path("/"), active == Nav::Home))
                    @if matches!(access, Access::Anonymous) || viewer.is_some() {
                        (nav_link("Einreichen", path("/einreichen"), active == Nav::Submit))
                    }
                    (nav_link("Abstimmung", path("/abstimmung"), active == Nav::Vote))
                    @if access.session().is_some() {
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
                            a class="ccs-btn ccs-btn-primary" href=(login_url(here)) { span class="ccs-long" { "Mit Discord anmelden" } span class="ccs-short" { "Anmelden" } }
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
                link rel="icon" type="image/png" href=(route_probe::BRAND_FAVICON);
                link rel="stylesheet" href=(route_probe::BRAND_TOKENS_CSS);
                link rel="stylesheet" href=(route_probe::BRAND_NAV_CSS);
                link rel="stylesheet" href=(route_probe::BRAND_WORLD_CSS);
                link rel="stylesheet" href=(studio.assets.css_url());
                script src=(route_probe::BRAND_NAV_JS) defer data-footer="false" {}
                script src=(studio.assets.js_url()) defer {}
            }
            body class="brand-body deadlock-world ccs" data-base=(BASE) {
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
    let router = page_route(router, "/studio/projekte/{id}", studio::project);
    let router = page_route(router, "/studio/veroeffentlichen/{id}", studio::publish);
    page_route(router, "/studio/einstellungen", studio::settings)
}
