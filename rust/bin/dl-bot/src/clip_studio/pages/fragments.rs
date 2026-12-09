use dl_clip_studio::model::{
    failure_code, Action, Clip, ClipState, Project, ProjectItem, Publication, PublicationState,
    SourceKind,
};
use dl_clip_studio::voting::{Ranked, Tally};
use maud::{html, Markup};

use super::super::auth::Viewer;
use super::{berlin_date, berlin_datetime, duration_label, path};

pub fn api(rest: &str) -> String {
    path(&format!("/api{rest}"))
}

pub fn state_label(state: &str) -> &'static str {
    match ClipState::parse(state) {
        Some(ClipState::Processing) => "Wird geprüft",
        Some(ClipState::Quarantine) => "Wartet auf Moderation",
        Some(ClipState::Ready) => "Bereit",
        Some(ClipState::Blocked) => "Abgelehnt",
        Some(ClipState::Withdrawn) => "Zurückgezogen",
        Some(ClipState::Published) => "Im Video",
        Some(ClipState::Erased) => "Gelöscht",
        None => "Unbekannt",
    }
}

pub fn source_label(kind: &str) -> &'static str {
    match SourceKind::parse(kind) {
        Some(SourceKind::File) => "Upload",
        Some(SourceKind::Twitch) => "Twitch",
        Some(SourceKind::Medal) => "Medal",
        Some(SourceKind::Youtube) => "YouTube",
        None => "Quelle",
    }
}

pub fn publication_label(state: &str) -> &'static str {
    match PublicationState::parse(state) {
        Some(PublicationState::Uploading) => "Wird zu YouTube hochgeladen",
        Some(PublicationState::Private) => "Privat auf YouTube, noch nicht geplant",
        Some(PublicationState::Scheduled) => "Geplant",
        Some(PublicationState::GoingPublic) => "Wird gerade veröffentlicht",
        Some(PublicationState::Public) => "Öffentlich",
        Some(PublicationState::Failed) => "Fehlgeschlagen",
        Some(PublicationState::Cleaned) => "Fehlgeschlagen und aufgeräumt",
        None => "Unbekannt",
    }
}

pub fn failure_text(reason: &str) -> &'static str {
    match reason {
        failure_code::POST_STALE => "Die Nachricht war zu alt und wurde nicht mehr gesendet.",
        failure_code::JOB_TOO_OLD => "Die Aufgabe hat zu lange gedauert und wurde beendet.",
        failure_code::TOO_MANY_ATTEMPTS => "Die Aufgabe ist mehrmals hintereinander fehlgeschlagen und wurde beendet.",
        "upload_failed" => "YouTube hat den Upload nicht abgeschlossen. Prüfe die YouTube-Verbindung und lade das Video erneut hoch.",
        "video_missing" => "Zu dieser Veröffentlichung gibt es kein YouTube-Video mehr. Lade das Video erneut hoch.",
        "visibility_failed" => "YouTube hat die Freischaltung nicht bestätigt. Das Video ist weiter privat. Prüfe die YouTube-Verbindung und plane die Veröffentlichung neu.",
        "upload_rejected" => "YouTube hat den Upload abgelehnt. Prüfe die YouTube-Verbindung und lade das Video erneut hoch.",
        "upload_timeout" => "Der Upload ist nicht rechtzeitig fertig geworden. Lade das Video erneut hoch.",
        "final_missing" => "Die Videodatei fehlt auf dem Server. Lade das Video erneut hoch.",
        "regate_failed" => "Mindestens ein Clip darf nicht mehr verwendet werden. Öffne das Projekt über „Projekt wieder öffnen“, entferne den Clip, schließe es erneut ab und lade das neu geschnittene Video hoch.",
        _ => "Der Vorgang ist fehlgeschlagen. Die Einzelheiten stehen im Protokoll des Bots.",
    }
}

fn has_media(clip: &Clip) -> bool {
    clip.media_path.is_some()
        && matches!(
            ClipState::parse(&clip.state),
            Some(ClipState::Ready | ClipState::Quarantine | ClipState::Published)
        )
}

pub fn player(clip: &Clip) -> Markup {
    html! {
        @if has_media(clip) {
            video class="ccs-video" controls preload="none"
                poster=(api(&format!("/clips/{}/poster", clip.id)))
                src=(api(&format!("/clips/{}/media", clip.id))) {}
        } @else {
            div class="ccs-video ccs-video-empty" { span { (state_label(&clip.state)) } }
        }
    }
}

fn badge(state: &str) -> Markup {
    html! { span class={ "ccs-badge ccs-badge-" (state) } { (state_label(state)) } }
}

pub fn clip_card(clip: &Clip, viewer: &Viewer) -> Markup {
    let id = clip.id;
    let state = ClipState::parse(&clip.state);
    html! {
        article class="ccs-card" id={ "clip-" (id) } data-row=(api(&format!("/clips/{id}/row"))) data-kind="clip" data-id=(id) {
            label class="ccs-pick" {
                input type="checkbox" name="ids[]" value=(id) form="ccs-bulk" data-int;
                span class="ccs-sr" { "Clip " (id) " auswählen" }
            }
            (player(clip))
            div class="ccs-card-body" {
                div class="ccs-card-head" {
                    strong title=(clip.credit_name) { (clip.credit_name) }
                    (badge(&clip.state))
                }
                p class="ccs-meta" {
                    "#" (id) " · " (source_label(&clip.source_kind)) " · " (duration_label(clip.duration_ms))
                    @if let (Some(w), Some(h)) = (clip.width, clip.height) { " · " (w) "×" (h) }
                    " · " (berlin_date(clip.submitted_at))
                }
                @if clip.credit_hidden || clip.source_url.is_some() {
                    p class="ccs-meta ccs-inline" {
                        @if let Some(url) = &clip.source_url {
                            a href=(url) rel="noopener noreferrer" target="_blank" { "Original öffnen" }
                        }
                        @if clip.credit_hidden { span class="ccs-chip" { "Ohne Namensnennung" } }
                    }
                }
                @if let Some(note) = clip.note.as_deref().filter(|note| !note.is_empty()) {
                    p class="ccs-meta ccs-note" { (note) }
                }
                @if !clip.tags.is_empty() {
                    p class="ccs-inline" {
                        @for tag in &clip.tags { span class="ccs-chip" { (tag) } }
                    }
                }
                div class="ccs-card-foot" {
                    @if viewer.can(Action::Moderate) && matches!(state, Some(ClipState::Quarantine | ClipState::Ready | ClipState::Blocked)) {
                        form class="ccs-inline" data-api=(format!("POST {}", api(&format!("/clips/{id}/moderate")))) {
                            input type="hidden" name="rev" value=(clip.revision) data-int;
                            @if state != Some(ClipState::Ready) {
                                button class="ccs-btn ccs-btn-small" name="state" value="ready" { "Freigeben" }
                            }
                            @if state != Some(ClipState::Blocked) {
                                button class="ccs-btn ccs-btn-small ccs-btn-danger" name="state" value="blocked" { "Ablehnen" }
                            }
                        }
                    }
                    @if viewer.can(Action::BuildProject) {
                        details class="ccs-notes" {
                            summary {
                                @if clip.note.as_deref().is_some_and(|note| !note.is_empty()) || !clip.tags.is_empty() {
                                    "Notiz und Tags ändern"
                                } @else {
                                    "Notiz oder Tags hinzufügen"
                                }
                            }
                            form data-api=(format!("POST {}", api(&format!("/clips/{id}/notes")))) {
                                input type="hidden" name="rev" value=(clip.revision) data-int;
                                label for={ "note-" (id) } { "Notiz" }
                                textarea id={ "note-" (id) } name="note" rows="2" maxlength="500" { (clip.note.as_deref().unwrap_or_default()) }
                                label for={ "tags-" (id) } { "Tags, durch Komma getrennt" }
                                input id={ "tags-" (id) } name="tags" value=(clip.tags.join(", ")) maxlength="200";
                                button class="ccs-btn ccs-btn-small" { "Speichern" }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub fn file_picker(id: &str, input: Markup) -> Markup {
    html! {
        div class="ccs-file" {
            (input)
            label class="ccs-btn" for=(id) { "Datei auswählen" }
            span class="ccs-file-name" id={ (id) "-name" } data-file-name=(id) { "Keine Datei ausgewählt" }
        }
    }
}

pub fn my_clip_row(clip: &Clip) -> Markup {
    let id = clip.id;
    let withdrawable = matches!(
        ClipState::parse(&clip.state),
        Some(ClipState::Processing | ClipState::Quarantine | ClipState::Ready | ClipState::Blocked)
    );
    html! {
        li class="ccs-row ccs-row-tight" id={ "mine-" (id) } {
            @if has_media(clip) {
                img class="ccs-thumb" src=(api(&format!("/clips/{id}/poster"))) alt="" loading="lazy" width="160" height="90";
            } @else {
                div class="ccs-thumb ccs-thumb-empty" aria-hidden="true" {}
            }
            div class="ccs-grow" {
                div class="ccs-card-head" {
                    @match clip.source_url.as_deref() {
                        Some(url) => { a href=(url) rel="noopener noreferrer" target="_blank" { strong { (source_label(&clip.source_kind)) } } }
                        None => { strong { (source_label(&clip.source_kind)) } }
                    }
                    (badge(&clip.state))
                }
                @if let Some(note) = clip.note.as_deref().filter(|note| !note.trim().is_empty()) {
                    p { (note) }
                }
                p class="ccs-meta" { (berlin_date(clip.submitted_at)) " · " (duration_label(clip.duration_ms)) }
            }
            @if withdrawable {
                form data-api=(format!("POST {}", api(&format!("/clips/{id}/withdraw")))) data-confirm="Clip wirklich zurückziehen? Er wird nicht mehr verwendet." {
                    button class="ccs-btn ccs-btn-small" { "Zurückziehen" }
                }
            }
        }
    }
}

pub fn project_items(project: &Project, items: &[ProjectItem], editable: bool) -> Markup {
    let last = items.len().saturating_sub(1);
    html! {
        section id="project-items" class="ccs-panel" data-rev=(project.revision) tabindex="-1" {
            h2 { "Reihenfolge" }
            @if items.is_empty() {
                p class="ccs-empty" { "Noch keine Clips. Wähle im Studio Clips aus und füge sie über die Leiste unten hinzu." }
            } @else {
                ol class="ccs-order" data-order-form=(api(&format!("/projects/{}/items", project.id))) {
                    @for (index, item) in items.iter().enumerate() {
                        li class="ccs-row" data-clip=(item.clip_id) {
                            span class="ccs-pos" { (index + 1) }
                            div class="ccs-grow" {
                                strong { (item.shown_name()) }
                                p class="ccs-meta" {
                                    "#" (item.clip_id) " · " (duration_label(item.duration_ms)) " · " (state_label(&item.state))
                                    @if !item.consent_active { " · Zustimmung beendet" }
                                }
                                @if let Some(note) = &item.note { p class="ccs-meta" { (note) } }
                            }
                            @if editable {
                                div class="ccs-move" {
                                    button class="ccs-btn ccs-btn-small" type="button" data-move="up" disabled[index == 0] aria-label={ "Clip " (item.clip_id) " nach oben" } { "Hoch" }
                                    button class="ccs-btn ccs-btn-small" type="button" data-move="down" disabled[index == last] aria-label={ "Clip " (item.clip_id) " nach unten" } { "Runter" }
                                    button class="ccs-btn ccs-btn-small" type="button" data-move="remove" aria-label={ "Clip " (item.clip_id) " entfernen" } { "Entfernen" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub fn publication_status(publication: &Publication) -> Markup {
    let state = PublicationState::parse(&publication.state);
    html! {
        section id="publication" class="ccs-panel" data-row=(api(&format!("/publications/{}/row", publication.id))) data-kind="publication" data-id=(publication.id) {
            h2 { "YouTube" }
            p { strong { (publication_label(&publication.state)) } }
            @if let Some(reason) = publication.failure_reason.as_deref() {
                p class="ccs-callout" { (failure_text(reason)) }
            }
            @if let Some(at) = publication.publish_at {
                @if state == Some(PublicationState::Scheduled) { p { "Geht online am " (berlin_datetime(at)) "." } }
            }
            @if let Some(video_id) = &publication.video_id {
                p { a href={ "https://www.youtube.com/watch?v=" (video_id) } rel="noopener noreferrer" target="_blank" { "Auf YouTube ansehen" } }
            }
            @if matches!(state, Some(PublicationState::Private | PublicationState::Scheduled)) {
                form class="ccs-stack" data-api=(format!("POST {}", api(&format!("/publications/{}/schedule", publication.id)))) {
                    input type="hidden" name="rev" value=(publication.revision) data-int;
                    label for="publish-at" { "Veröffentlichen am (deutsche Zeit)" }
                    input id="publish-at" type="datetime-local" name="at" required value=[publication.publish_at.map(super::berlin_input)];
                    div class="ccs-inline" {
                        button class="ccs-btn ccs-btn-primary" { "Planen" }
                        button class="ccs-btn" name="now" value="true" formnovalidate { "Sofort veröffentlichen" }
                    }
                }
            }
            @if state == Some(PublicationState::Scheduled) {
                form data-api=(format!("POST {}", api(&format!("/publications/{}/cancel", publication.id)))) {
                    input type="hidden" name="rev" value=(publication.revision) data-int;
                    button class="ccs-btn ccs-btn-quiet" { "Planung aufheben" }
                }
            }
            @if state == Some(PublicationState::Public) {
                p { a href=(path(&format!("/abstimmung/{}", publication.id))) { "Zur Abstimmung" } }
            }
        }
    }
}

fn choice_name(choices: &[(i64, String)], clip_id: i64) -> &str {
    choices
        .iter()
        .find(|(id, _)| *id == clip_id)
        .map_or("Clip", |(_, name)| name.as_str())
}

pub fn vote_panel(
    publication: &Publication,
    tally: Option<&Tally>,
    choices: &[(i64, String)],
    open: bool,
    result: &[Ranked],
) -> Markup {
    html! {
        section id="vote" class="ccs-panel" {
            @if open {
                form class="ccs-stack" data-api=(format!("POST {}", api(&format!("/votes/{}", publication.id)))) {
                    fieldset {
                        legend { "Dein Lieblingsclip" }
                        @for (clip_id, name) in choices {
                            label class="ccs-choice" {
                                input type="radio" name="clip_id" value=(clip_id) data-int required checked[tally.is_some_and(|t| t.my_clip_id == *clip_id)];
                                span { (name) }
                            }
                        }
                    }
                    button class="ccs-btn ccs-btn-primary" {
                        @if tally.is_some() { "Stimme ändern" } @else { "Abstimmen" }
                    }
                }
            } @else if tally.is_none() {
                h2 { "Ergebnis" }
                @if result.is_empty() {
                    p class="ccs-empty" { "Für dieses Video wurden keine Stimmen abgegeben." }
                } @else {
                    ol class="ccs-tally" {
                        @for ranked in result {
                            li class="ccs-top3" {
                                span class="ccs-grow" { (choice_name(choices, ranked.clip_id)) }
                                span class="ccs-chip" { "Platz " (ranked.rank) }
                                span class="ccs-num" { (ranked.votes) }
                            }
                        }
                    }
                }
            }
            @match tally {
                Some(tally) => {
                    h2 { @if open { "Zwischenstand" } @else { "Ergebnis" } }
                    ol class="ccs-tally" {
                        @for clip in &tally.clips {
                            @let rank = tally.top.iter().find(|r| r.clip_id == clip.clip_id).map(|r| r.rank);
                            li class=[rank.map(|_| "ccs-top3")] {
                                span class="ccs-grow" { (clip.credit_name) @if clip.clip_id == tally.my_clip_id { " (deine Stimme)" } }
                                @if let Some(rank) = rank { span class="ccs-chip" { "Platz " (rank) } }
                                span class="ccs-num" { (clip.votes) }
                            }
                        }
                    }
                }
                None => {
                    @if open { p class="ccs-meta" { "Den Zwischenstand siehst du nach deiner Stimme." } }
                }
            }
        }
    }
}
