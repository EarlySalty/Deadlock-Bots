use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use dl_clip_studio::model::{
    outbox_kind, Action, ClipState, FailedJob, PoolFilter, ProjectState, SourceKind,
};
use dl_clip_studio::store::{clips, outbox, projects, publications};
use maud::{html, Markup};
use serde::Deserialize;
use serenity::all::{ChannelType, GuildId};

use super::fragments::{self, api};
use super::{berlin_date, gate, path, Ctx, Nav, PageParams, PagePath};
use crate::clip_studio::{route_probe, Shared, Studio};

#[derive(Debug, Default, Deserialize)]
pub struct PoolQuery {
    pub state: Option<String>,
    pub source: Option<String>,
    pub before: Option<i64>,
}

const STATE_FILTERS: [(&str, &str); 6] = [
    ("", "Alle"),
    ("quarantine", "Wartet auf Moderation"),
    ("ready", "Bereit"),
    ("processing", "Wird geprüft"),
    ("blocked", "Abgelehnt"),
    ("published", "Im Video"),
];

const SOURCE_FILTERS: [(&str, &str); 5] = [
    ("", "Alle Quellen"),
    ("file", "Upload"),
    ("twitch", "Twitch"),
    ("medal", "Medal"),
    ("youtube", "YouTube"),
];

fn select(name: &str, label: &str, options: &[(&str, &str)], current: &str) -> Markup {
    html! {
        label class="ccs-field" {
            span { (label) }
            select name=(name) {
                @for (value, text) in options {
                    option value=(value) selected[*value == current] { (text) }
                }
            }
        }
    }
}

pub async fn pool(
    State(studio): State<Shared>,
    headers: HeaderMap,
    PageParams(query): PageParams<PoolQuery>,
) -> Response {
    let ctx = Ctx::load(studio, &headers).await;
    let here = path("/studio");
    let viewer = match gate(&ctx.access, Action::ViewPool, &here) {
        Ok(viewer) => viewer.clone(),
        Err(markup) => return ctx.page("Studio", Nav::Studio, &here, markup),
    };
    let state = query.state.clone().unwrap_or_default();
    let source = query.source.clone().unwrap_or_default();
    let filter = PoolFilter {
        state: ClipState::parse(&state),
        source_kind: SourceKind::parse(&source),
        before_id: query.before,
    };
    let page = match clips::list_pool(&ctx.studio.pool, ctx.studio.guild_id(), &filter).await {
        Ok(page) => page,
        Err(error) => return ctx.fail(error),
    };
    let open_projects = if viewer.can(Action::BuildProject) {
        match projects::list(&ctx.studio.pool, ctx.studio.guild_id(), None).await {
            Ok(page) => page.rows,
            Err(error) => return ctx.fail(error),
        }
    } else {
        Vec::new()
    };
    let next = page.next_before_id.map(|before| {
        let mut params = url::form_urlencoded::Serializer::new(String::new());
        if !state.is_empty() {
            params.append_pair("state", &state);
        }
        if !source.is_empty() {
            params.append_pair("source", &source);
        }
        params.append_pair("before", &before.to_string());
        format!("{here}?{}", params.finish())
    });
    let body = html! {
        div class="ccs-head" {
            h1 { "Studio" }
            @if viewer.can(Action::BuildProject) {
                form class="ccs-joined" data-api=(format!("POST {}", api("/projects"))) {
                    label class="ccs-sr" for="new-project" { "Titel für neues Projekt" }
                    input id="new-project" name="title" required maxlength="100" placeholder="Projekttitel";
                    button class="ccs-btn ccs-btn-primary" { "Projekt anlegen" }
                }
            }
        }
        @if !open_projects.is_empty() {
            section class="ccs-panel" {
                h2 { "Projekte" }
                ul class="ccs-list" {
                    @for project in &open_projects {
                        li class="ccs-row" {
                            a class="ccs-grow" href=(path(&format!("/studio/projekte/{}", project.id))) { strong { (project.title) } }
                            span class="ccs-meta" { (project_state(&project.state)) " · " (berlin_date(project.updated_at)) }
                        }
                    }
                }
            }
        }
        form class="ccs-toolbar" method="get" action=(here) {
            (select("state", "Status", &STATE_FILTERS, &state))
            (select("source", "Quelle", &SOURCE_FILTERS, &source))
            label class="ccs-field ccs-field-search" {
                span { "Auf dieser Seite suchen" }
                span class="ccs-search" {
                    (super::icon("search"))
                    input type="search" placeholder="Name, Notiz oder Tag" autocomplete="off" data-card-search;
                }
            }
            button class="ccs-btn" { "Filtern" }
        }
        p class="ccs-meta ccs-search-empty" data-card-search-empty hidden { "Auf dieser Seite passt kein Clip zur Suche." }
        @if page.rows.is_empty() {
            p class="ccs-empty" { "Keine Clips für diesen Filter." }
        } @else {
            div class="ccs-grid" data-live="clip" {
                @for clip in &page.rows { (fragments::clip_card(clip, &viewer)) }
            }
            @if let Some(next) = next {
                p { a class="ccs-btn ccs-btn-quiet" href=(next) { "Ältere Clips" } }
            }
        }
        (bulk_bar(&viewer, &open_projects))
    };
    ctx.page("Studio", Nav::Studio, &here, body)
}

fn project_state(state: &str) -> &'static str {
    match ProjectState::parse(state) {
        Some(ProjectState::Open) => "In Arbeit",
        Some(ProjectState::Completed) => "Fertig zum Veröffentlichen",
        Some(ProjectState::Published) => "Veröffentlicht",
        None => "Unbekannt",
    }
}

fn bulk_bar(
    viewer: &super::super::auth::Viewer,
    open_projects: &[dl_clip_studio::model::Project],
) -> Markup {
    let editable: Vec<_> = open_projects
        .iter()
        .filter(|project| project.state == ProjectState::Open.as_str())
        .collect();
    html! {
        form id="ccs-bulk" class="ccs-bulk" data-api=(format!("POST {}", api("/clips/bulk"))) data-bulk {
            span class="ccs-bulk-count" aria-live="polite" { "0 ausgewählt" }
            @if viewer.can(Action::Moderate) {
                button class="ccs-btn" name="action" value="ready" { "Freigeben" }
                button class="ccs-btn ccs-btn-danger" name="action" value="blocked" { "Ablehnen" }
            }
            @if viewer.can(Action::BuildProject) && !editable.is_empty() {
                label class="ccs-sr" for="bulk-project" { "Projekt" }
                select id="bulk-project" name="project_id" data-int {
                    @for project in &editable { option value=(project.id) { (project.title) } }
                }
                button class="ccs-btn ccs-btn-primary" name="action" value="add" { "Zum Projekt" }
            }
        }
    }
}

pub async fn project(
    State(studio): State<Shared>,
    headers: HeaderMap,
    PagePath(id): PagePath<i64>,
) -> Response {
    let ctx = Ctx::load(studio, &headers).await;
    let here = path(&format!("/studio/projekte/{id}"));
    if let Err(markup) = gate(&ctx.access, Action::BuildProject, &here) {
        return ctx.page("Projekt", Nav::Studio, &here, markup);
    }
    let (project, items) = match projects::get(&ctx.studio.pool, id).await {
        Ok(found) => found,
        Err(error) => return ctx.fail(error),
    };
    let open = project.state == ProjectState::Open.as_str();
    let body = html! {
        p { a href=(path("/studio")) { "Zurück zum Studio" } }
        h1 { (project.title) }
        p class="ccs-meta" { (project_state(&project.state)) }
        @if open {
            section class="ccs-panel" {
                h2 { "Projekt bearbeiten" }
                form class="ccs-stack" data-api=(format!("POST {}", api(&format!("/projects/{id}")))) {
                    input type="hidden" name="rev" value=(project.revision) data-int data-rev;
                    label for="project-title" { "Titel" }
                    input id="project-title" name="title" required maxlength="100" value=(project.title);
                    label for="project-intro" { "Einleitung für die Videobeschreibung" }
                    textarea id="project-intro" name="intro" rows="3" maxlength="1000" { (project.intro.as_deref().unwrap_or_default()) }
                    button class="ccs-btn" { "Speichern" }
                }
            }
        }
        (fragments::project_items(&project, &items, open))
        section class="ccs-panel" {
            h2 { "Weiter" }
            div class="ccs-inline" {
                @if !items.is_empty() {
                    a class="ccs-btn" href=(api(&format!("/projects/{id}/export.zip"))) { "Schnittpaket herunterladen" }
                }
                @if open && !items.is_empty() {
                    form data-api=(format!("POST {}", api(&format!("/projects/{id}/complete")))) data-confirm="Projekt abschließen? Danach ist die Reihenfolge fest." {
                        input type="hidden" name="rev" value=(project.revision) data-int data-rev;
                        button class="ccs-btn ccs-btn-primary" { "Projekt abschließen" }
                    }
                }
                @if !open {
                    a class="ccs-btn ccs-btn-primary" href=(path(&format!("/studio/veroeffentlichen/{id}"))) { "Veröffentlichen" }
                }
            }
        }
    };
    ctx.page(&project.title, Nav::Studio, &here, body)
}

pub async fn publish(
    State(studio): State<Shared>,
    headers: HeaderMap,
    PagePath(id): PagePath<i64>,
) -> Response {
    let ctx = Ctx::load(studio, &headers).await;
    let here = path(&format!("/studio/veroeffentlichen/{id}"));
    if let Err(markup) = gate(&ctx.access, Action::Publish, &here) {
        return ctx.page("Veröffentlichen", Nav::Studio, &here, markup);
    }
    let (project, items) = match projects::get(&ctx.studio.pool, id).await {
        Ok(found) => found,
        Err(error) => return ctx.fail(error),
    };
    let latest = match publications::latest_for_project(&ctx.studio.pool, id).await {
        Ok(latest) => latest,
        Err(error) => return ctx.fail(error),
    };
    let retry = latest
        .as_ref()
        .is_none_or(|publication| matches!(publication.state.as_str(), "failed" | "cleaned"));
    let blocked: Vec<String> = items
        .iter()
        .filter(|item| !item.usable)
        .map(|item| format!("{}. {}", item.position, item.shown_name()))
        .collect();
    let body = html! {
        p { a href=(path(&format!("/studio/projekte/{id}"))) { "Zurück zum Projekt" } }
        h1 { "Veröffentlichen: " (project.title) }
        @if let Some(publication) = &latest { (fragments::publication_status(publication)) }
        @if project.state == ProjectState::Completed.as_str() && retry && !blocked.is_empty() {
            section class="ccs-panel" {
                h2 { "Projekt wieder öffnen" }
                p class="ccs-callout" { "Diese Clips dürfen nicht mehr verwendet werden: " (blocked.join(", ")) ". Öffne das Projekt wieder, entferne sie, schließe es erneut ab und lade dann das neu geschnittene Video hoch." }
                form data-api=(format!("POST {}", api(&format!("/projects/{id}/reopen")))) data-confirm="Projekt wieder öffnen? Danach kannst du die Reihenfolge ändern." {
                    input type="hidden" name="rev" value=(project.revision) data-int;
                    button class="ccs-btn ccs-btn-primary" { "Projekt wieder öffnen" }
                }
            }
        } @else if project.state == ProjectState::Completed.as_str() && retry && !ctx.studio.youtube_ready() {
            section class="ccs-panel" {
                h2 { "Veröffentlichung folgt" }
                p class="ccs-callout" { "Die Veröffentlichung auf YouTube wird gerade freigeschaltet. Bis dahin lädst du das Schnittpaket im Projekt herunter." }
            }
        } @else if project.state == ProjectState::Completed.as_str() && retry {
            section class="ccs-panel" {
                h2 { "Fertiges Video hochladen" }
                p class="ccs-meta" { "MP4-Datei. Das Video geht zuerst privat zu YouTube und wird erst zum geplanten Zeitpunkt öffentlich." }
                form class="ccs-stack" data-upload="final" data-finish=(api("/publications")) {
                    input type="hidden" name="project_id" value=(project.id) data-int;
                    input type="hidden" name="project_rev" value=(project.revision) data-int;
                    label for="final-file" { "Fertiges Video" }
                    (fragments::file_picker("final-file", html! {
                        input id="final-file" class="ccs-file-input" type="file" name="file" required accept="video/mp4" aria-describedby="final-file-name";
                    }))
                    label for="final-thumbnail" { "Vorschaubild (optional)" }
                    (fragments::file_picker("final-thumbnail", html! {
                        input id="final-thumbnail" class="ccs-file-input" type="file" name="thumbnail" accept="image/jpeg,image/png" data-extra-upload="thumbnail" data-field="thumbnail_upload_id" aria-describedby="final-thumbnail-name final-thumbnail-hint";
                    }))
                    p id="final-thumbnail-hint" class="ccs-meta" { "JPG oder PNG, höchstens 2 MB. Ideal sind 1280 × 720 Pixel. YouTube zeigt es als Titelbild des Videos." }
                    progress class="ccs-progress" max="100" value="0" hidden {}
                    button class="ccs-btn ccs-btn-primary" { "Hochladen und an YouTube übergeben" }
                }
            }
        } @else if project.state == ProjectState::Open.as_str() {
            p class="ccs-callout" { "Schließe das Projekt zuerst ab." }
        }
        @if let (Some(url), true) = (&ctx.studio.cfg.tb_dashboard_url, ctx.studio.youtube_ready()) {
            p class="ccs-meta" { "YouTube-Konto und Kanal verwaltest du im " a href=(url) { "Partner-Dashboard" } "." }
        }
    };
    ctx.page("Veröffentlichen", Nav::Studio, &here, body)
}

fn job_label(kind: &str) -> &'static str {
    match kind {
        outbox_kind::MEDIA_PROCESS => "Clip verarbeiten",
        outbox_kind::PUBLISH_UPLOAD => "Video an YouTube übergeben",
        outbox_kind::PUBLISH_CLEANUP => "Fehlgeschlagene Veröffentlichung aufräumen",
        outbox_kind::PUBLISH_VISIBILITY => "Video öffentlich schalten",
        outbox_kind::TEAM_NOTIFY => "Team über neuen Clip informieren",
        outbox_kind::SUBMIT_PANEL => "Einreichen-Panel aktualisieren",
        outbox_kind::ANNOUNCE => "Ankündigung posten",
        outbox_kind::VOTE_CLOSE => "Abstimmungsergebnis posten",
        outbox_kind::CREATOR_NOTIFY => "Einreicher benachrichtigen",
        outbox_kind::MEDIA_PURGE => "Dateien eines gelöschten Clips entfernen",
        _ => "Sonstige Aufgabe",
    }
}

fn job_next_step(kind: &str) -> &'static str {
    match kind {
        outbox_kind::MEDIA_PROCESS => "Bitte die einreichende Person, den Clip noch einmal einzureichen.",
        outbox_kind::PUBLISH_UPLOAD => "Öffne die Veröffentlichung und lade das Video erneut hoch.",
        outbox_kind::PUBLISH_VISIBILITY => "Öffne die Veröffentlichung und plane sie neu.",
        outbox_kind::PUBLISH_CLEANUP => "Prüfe im YouTube-Studio, ob ein privates Video übrig ist, und lösche es dort.",
        outbox_kind::TEAM_NOTIFY => "Prüfe den Team-Kanal und die Rechte des Bots. Neue Clips findest du jederzeit in der Clip-Übersicht.",
        outbox_kind::SUBMIT_PANEL => "Prüfe den Kanal für das Einreichen-Panel und die Rechte des Bots und speichere die Einstellungen erneut.",
        outbox_kind::ANNOUNCE | outbox_kind::VOTE_CLOSE => "Prüfe den Ankündigungskanal und die Rechte des Bots. Die Nachricht wird nicht nachgeholt.",
        outbox_kind::CREATOR_NOTIFY => "Die Einreichenden wurden nicht benachrichtigt. Das wird nicht nachgeholt.",
        outbox_kind::MEDIA_PURGE => "Die tägliche Aufräumrunde versucht es erneut. Melde dich beim Bot-Team, wenn der Eintrag bleibt.",
        _ => "Melde dich beim Bot-Team, wenn das öfter passiert.",
    }
}

struct FailureEntry {
    task: &'static str,
    subject: String,
    href: String,
    failed_at: chrono::DateTime<chrono::Utc>,
    reason: &'static str,
    next: &'static str,
}

async fn clip_subject(studio: &Studio, clip_id: i64) -> (String, String) {
    match clips::get(&studio.pool, clip_id).await {
        Ok(clip) => (
            format!("Clip von {}", clip.credit_name),
            path(&format!("/studio?state={}#clip-{}", clip.state, clip.id)),
        ),
        Err(_) => ("Gelöschter Clip".into(), path("/studio")),
    }
}

async fn publication_subject(studio: &Studio, publication_id: i64) -> (String, String) {
    let project_id = match publications::get(&studio.pool, publication_id).await {
        Ok((publication, _)) => publication.project_id,
        Err(_) => None,
    };
    let Some(project_id) = project_id else {
        return ("Gelöschte Veröffentlichung".into(), path("/studio"));
    };
    let title = match projects::get(&studio.pool, project_id).await {
        Ok((project, _)) => format!("Video „{}“", project.title),
        Err(_) => "Gelöschtes Video".into(),
    };
    (
        title,
        path(&format!("/studio/veroeffentlichen/{project_id}")),
    )
}

async fn failure_subject(studio: &Studio, job: &FailedJob) -> (String, String) {
    match job.kind.as_str() {
        outbox_kind::MEDIA_PROCESS | outbox_kind::TEAM_NOTIFY => {
            clip_subject(studio, job.ref_id).await
        }
        outbox_kind::SUBMIT_PANEL => (
            "Einreichen-Panel in Discord".into(),
            path("/studio/einstellungen"),
        ),
        outbox_kind::MEDIA_PURGE => ("Gelöschter Clip".into(), path("/studio/einstellungen")),
        _ => publication_subject(studio, job.ref_id).await,
    }
}

async fn failure_entries(studio: &Studio, failures: &[FailedJob]) -> Vec<FailureEntry> {
    let mut entries = Vec::with_capacity(failures.len());
    for job in failures {
        let (subject, href) = failure_subject(studio, job).await;
        entries.push(FailureEntry {
            task: job_label(&job.kind),
            subject,
            href,
            failed_at: job.failed_at,
            reason: fragments::failure_text(job.last_error.as_deref().unwrap_or_default()),
            next: job_next_step(&job.kind),
        });
    }
    entries
}

fn failed_jobs(failures: &[FailureEntry]) -> Markup {
    html! {
        details class="ccs-system" open[!failures.is_empty()] {
            summary {
                span { "Abgebrochene Hintergrundaufgaben" }
                span class="ccs-count" { (failures.len()) }
            }
            div class="ccs-system-body" {
                p class="ccs-meta" { "Aufgaben der letzten 30 Tage, die nicht mehr wiederholt werden." }
                @if failures.is_empty() {
                    p class="ccs-empty" { "Keine abgebrochenen Aufgaben." }
                } @else {
                    ul class="ccs-list" {
                        @for entry in failures {
                            li class="ccs-row" {
                                div class="ccs-grow" {
                                    strong { (entry.task) ": " a href=(entry.href) { (entry.subject) } }
                                    p class="ccs-meta" { (berlin_date(entry.failed_at)) }
                                    p { (entry.reason) }
                                    p class="ccs-meta" { "Nächster Schritt: " (entry.next) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

struct GuildChoices {
    cached: bool,
    roles: Vec<(i64, String)>,
    channels: Vec<(i64, String)>,
}

fn guild_choices(studio: &Studio) -> GuildChoices {
    let Some(guild) = studio
        .adapter
        .cache()
        .guild(GuildId::new(studio.cfg.guild_id.max(1)))
    else {
        return GuildChoices {
            cached: false,
            roles: Vec::new(),
            channels: Vec::new(),
        };
    };
    let mut roles: Vec<(i64, String)> = guild
        .roles
        .values()
        .filter(|role| !role.managed && role.id.get() != studio.cfg.guild_id)
        .filter_map(|role| {
            i64::try_from(role.id.get())
                .ok()
                .map(|id| (id, role.name.clone()))
        })
        .collect();
    roles.sort_by_key(|role| role.1.to_lowercase());
    let mut channels: Vec<(i64, String)> = guild
        .channels
        .values()
        .filter(|channel| matches!(channel.kind, ChannelType::Text | ChannelType::News))
        .filter_map(|channel| {
            i64::try_from(channel.id.get())
                .ok()
                .map(|id| (id, format!("#{}", channel.name)))
        })
        .collect();
    channels.sort_by(|a, b| a.1.cmp(&b.1));
    GuildChoices {
        cached: true,
        roles,
        channels,
    }
}

fn id_select(name: &str, label: &str, options: &[(i64, String)], current: Option<i64>) -> Markup {
    html! {
        label class="ccs-field" {
            span { (label) }
            select name=(name) data-id {
                option value="" { "Nicht gesetzt" }
                @if let Some(stored) = current.filter(|stored| !options.iter().any(|(id, _)| id == stored)) {
                    option value=(stored) selected { "Gespeichert, gerade nicht in Discord gefunden" }
                }
                @for (id, text) in options {
                    option value=(id) selected[current == Some(*id)] { (text) }
                }
            }
        }
    }
}

pub async fn settings(State(studio): State<Shared>, headers: HeaderMap) -> Response {
    let ctx = Ctx::load(studio, &headers).await;
    let here = path("/studio/einstellungen");
    if let Err(markup) = gate(&ctx.access, Action::Configure, &here) {
        return ctx.page("Einstellungen", Nav::Settings, &here, markup);
    }
    let settings = ctx.studio.settings();
    let choices = guild_choices(&ctx.studio);
    let since = chrono::Utc::now() - chrono::Duration::days(30);
    let failures = match outbox::recent_failures(&ctx.studio.pool, since, 20).await {
        Ok(rows) => rows,
        Err(error) => return ctx.fail(error),
    };
    let failures = failure_entries(&ctx.studio, &failures).await;
    let body = html! {
        h1 { "Einstellungen" }
        @if !choices.cached {
            p class="ccs-callout" role="alert" { "Der Bot hat den Discord-Server gerade nicht geladen. Rollen und Kanäle lassen sich nicht prüfen, deshalb ist Speichern gesperrt. Lade die Seite in ein paar Minuten neu." }
        }
        form class="ccs-settings" data-api=(format!("POST {}", api("/settings"))) data-dirty {
            input type="hidden" name="rev" value=(settings.revision) data-int data-rev;
            div class="ccs-settings-grid" {
                div class="ccs-col" {
                    section class="ccs-panel" aria-labelledby="set-status" {
                        h2 id="set-status" { "Status" }
                        label class="ccs-switch" {
                            input type="checkbox" role="switch" name="enabled" value="true" checked[settings.enabled];
                            span class="ccs-switch-track" aria-hidden="true" {}
                            span class="ccs-switch-text" {
                                strong { "Clip Studio aktiv" }
                                span class="ccs-meta" { "Einreichungen, Discord-Posts und Veröffentlichungen" }
                            }
                        }
                    }
                    section class="ccs-panel ccs-stack" aria-labelledby="set-rollen" {
                        h2 id="set-rollen" { "Rollen" }
                        (id_select("cutter_role_id", "Cutter-Rolle", &choices.roles, settings.cutter_role_id))
                        (id_select("mod_role_id", "Moderationsrolle", &choices.roles, settings.mod_role_id))
                    }
                    section class="ccs-panel ccs-stack" aria-labelledby="set-kanaele" {
                        h2 id="set-kanaele" { "Discord-Kanäle" }
                        (id_select("submit_channel_id", "Kanal für das Einreichen-Panel", &choices.channels, settings.submit_channel_id))
                        (id_select("announce_channel_id", "Kanal für Ankündigungen und Ergebnisse", &choices.channels, settings.announce_channel_id))
                        (id_select("team_channel_id", "Team-Kanal für neue Clips", &choices.channels, settings.team_channel_id))
                    }
                }
                div class="ccs-col" {
                    section class="ccs-panel ccs-stack" aria-labelledby="set-texte" {
                        h2 id="set-texte" { "Community-Texte" }
                        label for="community-name" { "Name der Community" }
                        input id="community-name" name="community_name" maxlength="80" value=(settings.community_name.clone().unwrap_or_default());
                        label for="pitch" { "Kurzer Aufruf zum Einreichen" }
                        textarea id="pitch" name="pitch" rows="4" maxlength="500" { (settings.pitch.clone().unwrap_or_default()) }
                    }
                    section class="ccs-panel ccs-stack" aria-labelledby="set-einladung" {
                        h2 id="set-einladung" { "Einladung und Hashtags" }
                        label for="invite-url" { "Einladungslink für die Videobeschreibung" }
                        input id="invite-url" type="url" name="invite_url" maxlength="200" value=(settings.invite_url.clone().unwrap_or_default());
                        label for="hashtags" { "Hashtags, durch Komma getrennt" }
                        input id="hashtags" name="hashtags" maxlength="300" value=(settings.hashtags.join(", "));
                        p class="ccs-meta" { "Nutzungsbedingungen: Version " (settings.license_version.clone().unwrap_or_else(|| "nicht gesetzt".into())) "." }
                        input type="hidden" name="license_version" value=(settings.license_version.clone().unwrap_or_default());
                    }
                }
            }
            div class="ccs-savebar" {
                span class="ccs-dirty-hint" data-dirty-hint hidden { "Ungespeicherte Änderungen" }
                button class="ccs-btn ccs-btn-primary" disabled[!choices.cached] { "Speichern" }
            }
        }
        (missing_routes())
        (failed_jobs(&failures))
    };
    ctx.page("Einstellungen", Nav::Settings, &here, body)
}

fn missing_routes() -> Markup {
    let missing = route_probe::missing();
    html! {
        @if !missing.is_empty() {
            section class="ccs-panel ccs-stack" role="alert" {
                h2 { "Fehlende Website-Adressen" }
                p { "Diese Adressen der Website haben bei mehreren Prüfungen hintereinander nicht geantwortet. Die Knöpfe dorthin bleiben sichtbar, bitte prüf die Website." }
                ul {
                    @for route in &missing {
                        li { (route.label) ": " code { (route.path) } }
                    }
                }
            }
        }
    }
}
