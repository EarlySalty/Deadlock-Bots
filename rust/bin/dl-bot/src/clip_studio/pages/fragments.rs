use dl_clip_studio::model::{
    failure_code, Action, Clip, ClipState, Project, ProjectItem, Publication, PublicationState,
    Rejection, SourceKind,
};
use dl_clip_studio::privacy::{self, Owner};
use dl_clip_studio::retention::FINAL_VIDEO_DAYS;
use dl_clip_studio::store::publications::{BlockedClip, Blocker};
use dl_clip_studio::voting::{Ranked, Tally};
use maud::{html, Markup};
use std::borrow::Cow;

use super::super::auth::Viewer;
use super::steps::extent;
use super::{berlin_date, berlin_datetime, duration_label, icon, joined, megabytes, path, queue};

pub fn api(rest: &str) -> String {
    path(&format!("/api{rest}"))
}

fn note_texts(clip: &Clip) -> (&'static str, Option<&'static str>) {
    match privacy::owner(clip.creator_discord_id, clip.broadcaster_id.as_deref()) {
        Owner::Member => (
            "Notiz",
            Some("Die Person sieht Notiz und Tags, wenn sie ihre Daten herunterlädt."),
        ),
        Owner::Streamer => (
            "Notiz",
            Some("Wer diesen Twitch-Kanal verknüpft hat, sieht Notiz und Tags im eigenen Daten-Download."),
        ),
        Owner::Nobody => ("Notiz (nur für das Team)", None),
    }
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

fn is_discarded(publication: &Publication) -> bool {
    publication.failure_reason.as_deref() == Some(failure_code::DISCARDED)
        && matches!(
            PublicationState::parse(&publication.state),
            Some(PublicationState::Failed | PublicationState::Cleaned)
        )
}

fn publication_label(publication: &Publication) -> &'static str {
    if is_discarded(publication) {
        return "Verworfen";
    }
    match PublicationState::parse(&publication.state) {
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
        "regate_failed" => "Ein Clip darf nicht mehr verwendet werden oder seine Angaben haben sich seit dem Hochladen geändert. Deshalb wurde das Video nicht veröffentlicht.",
        failure_code::DISCARDED => "Das Video wurde verworfen, weil es so nicht mehr veröffentlicht werden durfte. Prüfe vor dem neuen Hochladen, ob der Schnitt noch stimmt.",
        _ => "Der Vorgang ist fehlgeschlagen. Die Einzelheiten stehen im Protokoll des Bots.",
    }
}

pub fn rejection_text<'a>(
    rejection: Option<&'a Rejection>,
    source_kind: &str,
    limit_bytes: u64,
) -> Cow<'a, str> {
    let code = match rejection {
        Some(Rejection::Team(reason)) => return Cow::Borrowed(reason),
        Some(Rejection::Automatic(code)) => code.as_str(),
        None => return Cow::Borrowed("Zu dieser Ablehnung ist kein Grund gespeichert."),
    };
    if code == "too_large" {
        return Cow::Owned(format!("Das Video hinter dem Link ist größer als {} MB. Reich eine kürzere Fassung ein oder lade eine kleinere Datei direkt hoch.", megabytes(limit_bytes)));
    }
    let uploaded = SourceKind::parse(source_kind) == Some(SourceKind::File);
    Cow::Borrowed(match code {
        "processing_failed" => "Das Video ließ sich nicht verarbeiten. Reich den Clip bitte noch einmal ein.",
        "download_failed" => "Über den Link ließ sich kein Video mit mindestens 720p laden. Prüf den Link oder lade die Datei direkt hoch.",
        "file_missing" if uploaded => "Die Videodatei ist nicht vollständig angekommen. Lade sie bitte noch einmal hoch.",
        "file_missing" => "Zu dem Link kam keine fertige Videodatei an. Prüf den Link oder lade die Datei direkt hoch.",
        "probe_failed" if uploaded => "Die Datei ist kein lesbares Video. Lade den Clip bitte als MP4, MOV, WebM oder MKV hoch.",
        "probe_failed" => "Hinter dem Link kam kein lesbares Video an. Lade die Datei bitte direkt hoch.",
        "below_720p" => "Das Video hat weniger als 720p. Reich den Clip bitte in höherer Auflösung ein.",
        "malware" | "malware_reputation" => "Die Sicherheitsprüfung hat die Datei abgelehnt.",
        _ => "Die automatische Prüfung hat den Clip abgelehnt.",
    })
}

fn shows_media(state: &str) -> bool {
    matches!(
        ClipState::parse(state),
        Some(ClipState::Ready | ClipState::Quarantine | ClipState::Published)
    )
}

pub fn has_media(clip: &Clip) -> bool {
    clip.media_path.is_some() && shows_media(&clip.state)
}

fn no_media_text(state: &str, missing: &'static str) -> &'static str {
    if shows_media(state) {
        missing
    } else {
        state_label(state)
    }
}

pub fn thumb(clip_id: i64, state: &str, stored: bool) -> Markup {
    let available = stored && shows_media(state);
    html! {
        span class="ccs-thumb" {
            span class="ccs-thumb-none" { (icon("film")) span { (no_media_text(state, "Kein Bild")) } }
            @if available {
                img src=(api(&format!("/clips/{clip_id}/poster"))) alt="" loading="lazy" width="160" height="90" data-poster;
            }
        }
    }
}

pub fn clip_facts(clip: &Clip) -> Markup {
    html! {
        p class="ccs-meta" {
            (joined([
                Some(format!("#{}", clip.id)),
                Some(source_label(&clip.source_kind).into()),
                duration_label(clip.duration_ms),
                clip.width.zip(clip.height).map(|(width, height)| format!("{width}×{height}")),
                Some(berlin_date(clip.submitted_at)),
            ]))
        }
        @if clip.credit_hidden {
            p class="ccs-inline" { span class="ccs-chip" { "Ohne Namensnennung" } }
        }
    }
}

pub fn original_link(clip: &Clip) -> Markup {
    html! {
        @if let Some(url) = &clip.source_url {
            a class="ccs-original" href=(url) rel="noopener noreferrer" target="_blank" { "Original öffnen" }
        }
    }
}

pub fn player(clip: &Clip) -> Markup {
    html! {
        @if has_media(clip) {
            video class="ccs-video" controls preload="none"
                poster=(api(&format!("/clips/{}/poster", clip.id)))
                src=(api(&format!("/clips/{}/media", clip.id))) {}
        } @else {
            div class="ccs-video ccs-video-empty" { (icon("film")) span { (no_media_text(&clip.state, "Kein Video vorhanden")) } }
        }
    }
}

fn badge(state: &str) -> Markup {
    html! { span class={ "ccs-badge ccs-badge-" (state) } { (state_label(state)) } }
}

pub fn clip_card(
    clip: &Clip,
    viewer: &Viewer,
    rejection: Option<&Rejection>,
    limit_bytes: u64,
) -> Markup {
    let id = clip.id;
    let note = clip.note.as_deref().filter(|note| !note.trim().is_empty());
    html! {
        article class="ccs-card" id={ "clip-" (id) } data-row=(api(&format!("/clips/{id}/row"))) data-kind="clip" data-id=(id) {
            label class="ccs-pick" {
                input type="checkbox" name="ids[]" value=(id) form="ccs-bulk" data-int;
                span class="ccs-sr" { "Clip " (id) " auswählen" }
            }
            @if has_media(clip) {
                a class="ccs-thumb-link" href=(path(&format!("/studio/clips/{id}"))) target="_blank" rel="noopener" aria-label={ "Clip " (id) " von " (clip.credit_name) " ansehen" } { (thumb(id, &clip.state, true)) }
            } @else {
                (thumb(id, &clip.state, false))
            }
            div class="ccs-card-body" {
                div class="ccs-card-head" {
                    strong title=(clip.credit_name) { (clip.credit_name) }
                    (badge(&clip.state))
                }
                (clip_facts(clip))
                @if ClipState::parse(&clip.state) == Some(ClipState::Blocked) {
                    p class="ccs-meta" { "Grund: " (rejection_text(rejection, &clip.source_kind, limit_bytes)) }
                }
                @if let Some(note) = note {
                    p class="ccs-meta ccs-note" { "Notiz: " (note) }
                }
                @if !clip.tags.is_empty() {
                    p class="ccs-inline" {
                        @for tag in &clip.tags { span class="ccs-chip" { (tag) } }
                    }
                }
            }
            div class="ccs-card-foot" {
                (queue::decision(clip, viewer, "card"))
                (original_link(clip))
                @if viewer.can(Action::BuildProject) {
                    details class="ccs-notes" {
                        summary { "Notiz und Tags" }
                        @let (note_label, note_reader) = note_texts(clip);
                        form data-api=(format!("POST {}", api(&format!("/clips/{id}/notes")))) {
                            input type="hidden" name="rev" value=(clip.revision) data-int;
                            label for={ "note-" (id) } { (note_label) }
                            textarea id={ "note-" (id) } name="note" rows="2" maxlength="500" aria-describedby=[note_reader.map(|_| format!("note-reader-{id}"))] { (clip.note.as_deref().unwrap_or_default()) }
                            label for={ "tags-" (id) } { "Tags, durch Komma getrennt" }
                            input id={ "tags-" (id) } name="tags" value=(clip.tags.join(", ")) maxlength="200";
                            @if let Some(reader) = note_reader {
                                p id={ "note-reader-" (id) } class="ccs-meta" { (reader) }
                            }
                            button class="ccs-btn ccs-btn-small" { "Speichern" }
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

fn own_title(clip: &Clip) -> &str {
    clip.title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| source_label(&clip.source_kind))
}

pub fn my_clip_row(clip: &Clip, rejection: Option<&Rejection>, limit_bytes: u64) -> Markup {
    let id = clip.id;
    let title = own_title(clip);
    let source = source_label(&clip.source_kind);
    let withdrawable = matches!(
        ClipState::parse(&clip.state),
        Some(ClipState::Processing | ClipState::Quarantine | ClipState::Ready | ClipState::Blocked)
    );
    html! {
        li class="ccs-row ccs-row-tight ccs-mine" id={ "mine-" (id) } {
            (thumb(id, &clip.state, clip.media_path.is_some()))
            div class="ccs-grow" {
                div class="ccs-card-head" {
                    @match clip.source_url.as_deref() {
                        Some(url) => { a class="ccs-touch" href=(url) rel="noopener noreferrer" target="_blank" { strong { (title) } } }
                        None => { strong { (title) } }
                    }
                    (badge(&clip.state))
                }
                @if ClipState::parse(&clip.state) == Some(ClipState::Blocked) {
                    p { "Grund: " (rejection_text(rejection, &clip.source_kind, limit_bytes)) }
                }
                p class="ccs-meta" {
                    (joined([
                        (title != source).then(|| source.into()),
                        Some(berlin_date(clip.submitted_at)),
                        duration_label(clip.duration_ms),
                    ]))
                }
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
            div class="ccs-queue-head" {
                h2 { "Clips ordnen" }
                @if !items.is_empty() {
                    span class="ccs-meta" { (extent(items)) }
                }
            }
            @if items.is_empty() {
                p class="ccs-empty" { "Noch keine Clips. Wähle im Archiv Clips aus und füge sie über die Leiste am unteren Rand hinzu." }
            } @else {
                ol class="ccs-order" data-order-form=(api(&format!("/projects/{}/items", project.id))) {
                    @for (index, item) in items.iter().enumerate() {
                        li class="ccs-row" data-clip=(item.clip_id) {
                            span class="ccs-pos" { (index + 1) }
                            (thumb(item.clip_id, &item.state, item.has_media))
                            div class="ccs-grow" {
                                strong { (item.shown_name()) }
                                p class="ccs-meta" {
                                    (joined([
                                        Some(format!("#{}", item.clip_id)),
                                        duration_label(item.duration_ms),
                                        Some(state_label(&item.state).into()),
                                        (!item.consent_active).then(|| "Zustimmung beendet".into()),
                                        (!item.usable).then(|| "Nicht verwendbar".into()),
                                    ]))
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

fn publication_hint(state: PublicationState) -> Option<&'static str> {
    match state {
        PublicationState::Uploading => Some("Das dauert je nach Größe ein paar Minuten. Du kannst die Seite schließen, der Upload läuft weiter."),
        PublicationState::Private => Some("Sieh dir das Video auf YouTube an und lege fest, wann es online geht."),
        PublicationState::Scheduled => Some("Das Video wird zum Termin automatisch öffentlich. Dann startet auch die Abstimmung."),
        PublicationState::GoingPublic => Some("Das Video ist in wenigen Minuten öffentlich. Dann startet auch die Abstimmung."),
        PublicationState::Public => Some("Das Video ist online."),
        PublicationState::Failed | PublicationState::Cleaned => None,
    }
}

fn publication_dates(publication: &Publication, state: Option<PublicationState>) -> Markup {
    let planned = publication
        .publish_at
        .filter(|_| state != Some(PublicationState::Private) && !is_discarded(publication));
    let dates = [
        ("Upload gestartet", Some(publication.created_at)),
        ("Geplant für", planned),
        ("Öffentlich seit", publication.public_at),
        ("Abstimmung bis", publication.vote_closes_at),
        ("Beendet am", publication.ended_at),
    ];
    html! {
        dl class="ccs-dates" {
            @for (label, at) in dates {
                @if let Some(at) = at {
                    div { dt { (label) } dd { (berlin_datetime(at)) } }
                }
            }
        }
    }
}

fn blocker_notice(blocker: &Blocker, state: Option<PublicationState>) -> Markup {
    html! {
        @match blocker {
            Blocker::Clips { clips, .. } => {
                p class="ccs-callout" {
                    "Dieses Video kann nicht mehr veröffentlicht werden. Diese Clips dürfen nicht mehr verwendet werden: "
                    (clips.iter().map(BlockedClip::label).collect::<Vec<_>>().join(", ")) "."
                }
            }
            Blocker::Changed => {
                p class="ccs-callout" { "Dieses Video kann so nicht mehr veröffentlicht werden. Seit dem Hochladen haben sich Angaben zu einem Clip geändert, zum Beispiel der Name im Abspann oder die Zustimmung." }
            }
        }
        @if state == Some(PublicationState::Scheduled) {
            p { "Zum geplanten Zeitpunkt wird es nicht öffentlich, sondern verworfen." }
        }
    }
}

fn discard_form(publication: &Publication) -> Markup {
    let confirm = format!("Video verwerfen? Das private Video wird bei YouTube endgültig gelöscht. Die hochgeladene Datei bleibt vorerst auf dem Server und wird {FINAL_VIDEO_DAYS} Tage nach dem Hochladen gelöscht. Für eine Veröffentlichung musst du das Video neu hochladen.");
    html! {
        form data-api=(format!("POST {}", api(&format!("/publications/{}/discard", publication.id)))) data-confirm=(confirm) {
            input type="hidden" name="rev" value=(publication.revision) data-int;
            button class="ccs-btn ccs-btn-primary" { "Video verwerfen" }
        }
    }
}

pub fn publication_status(publication: &Publication, blocker: Option<&Blocker>) -> Markup {
    let state = PublicationState::parse(&publication.state);
    html! {
        section class="ccs-panel" {
            h2 { (publication_label(publication)) }
            @if let Some(blocker) = blocker {
                (blocker_notice(blocker, state))
            } @else {
                @if let Some(text) = state.and_then(publication_hint) { p { (text) } }
                @if let Some(reason) = publication.failure_reason.as_deref() {
                    p class="ccs-callout" { (failure_text(reason)) }
                }
            }
            (publication_dates(publication, state))
            @if publication.video_id.is_some() || state == Some(PublicationState::Public) {
                div class="ccs-actions" {
                    @if state == Some(PublicationState::Public) {
                        a class="ccs-btn ccs-btn-primary" href=(path(&format!("/abstimmung/{}", publication.id))) { "Zur Abstimmung" }
                    }
                    @if let Some(video_id) = publication.video_id.as_deref().filter(|_| state != Some(PublicationState::Cleaned) && !is_discarded(publication)) {
                        a class="ccs-btn" href={ "https://www.youtube.com/watch?v=" (video_id) } rel="noopener noreferrer" target="_blank" { "Auf YouTube ansehen" }
                    }
                }
            }
            @if blocker.is_some() {
                (discard_form(publication))
            } @else if matches!(state, Some(PublicationState::Private | PublicationState::Scheduled)) {
                form class="ccs-stack" data-api=(format!("POST {}", api(&format!("/publications/{}/schedule", publication.id)))) {
                    input type="hidden" name="rev" value=(publication.revision) data-int;
                    label for="publish-at" { "Veröffentlichen am (deutsche Zeit)" }
                    input id="publish-at" type="datetime-local" name="at" required value=[publication.publish_at.map(super::berlin_input)];
                    div class="ccs-inline" {
                        button class="ccs-btn ccs-btn-primary" { "Planen" }
                        button class="ccs-btn" name="now" value="true" formnovalidate data-confirm="Video jetzt sofort auf YouTube veröffentlichen? Danach ist es für alle sichtbar." { "Sofort veröffentlichen" }
                    }
                }
            }
            @if state == Some(PublicationState::Scheduled) {
                form data-api=(format!("POST {}", api(&format!("/publications/{}/cancel", publication.id)))) {
                    input type="hidden" name="rev" value=(publication.revision) data-int;
                    button class="ccs-btn ccs-btn-quiet" { "Planung aufheben" }
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn publication(state: PublicationState) -> Publication {
        Publication {
            id: 5,
            project_id: Some(7),
            video_id: Some("yt".into()),
            state: state.as_str().into(),
            publish_at: None,
            public_at: None,
            final_path: None,
            final_delete_after: None,
            vote_closes_at: None,
            vote_result_posted_at: None,
            ended_at: None,
            created_at: chrono::Utc::now(),
            revision: 2,
            failure_reason: Some("visibility_failed".into()),
        }
    }

    #[test]
    fn publishing_is_offered_exactly_while_the_check_passes() {
        let clips = Blocker::Clips {
            ids: vec![3],
            clips: vec![BlockedClip {
                position: 1,
                credit_name: "anna".into(),
                credit_hidden: false,
            }],
        };
        for state in [PublicationState::Private, PublicationState::Scheduled] {
            for blocker in [None, Some(&clips), Some(&Blocker::Changed)] {
                let markup = publication_status(&publication(state), blocker).into_string();
                let passes = blocker.is_none();
                assert_eq!(markup.contains(">Planen<"), passes, "{state:?} {blocker:?}");
                assert_eq!(markup.contains(">Sofort veröffentlichen<"), passes);
                assert_eq!(markup.contains("plane die Veröffentlichung neu"), passes);
                assert_eq!(markup.contains(">Video verwerfen<"), !passes);
                assert_eq!(
                    markup.contains(">Planung aufheben<"),
                    state == PublicationState::Scheduled
                );
            }
        }
        let gone = publication_status(&publication(PublicationState::Cleaned), None).into_string();
        assert!(!gone.contains("youtube.com"));
        for state in [PublicationState::Failed, PublicationState::Cleaned] {
            let mut discarded = publication(state);
            discarded.failure_reason = Some(failure_code::DISCARDED.into());
            discarded.publish_at = Some(chrono::Utc::now());
            let markup = publication_status(&discarded, None).into_string();
            assert!(markup.contains(">Verworfen<"), "{state:?}");
            assert!(!markup.contains("youtube.com"), "{state:?}");
            assert!(!markup.contains("Geplant für"), "{state:?}");
        }
    }

    fn text(code: &str, source: &str) -> String {
        let rejection = Rejection::Automatic(code.to_string());
        rejection_text(Some(&rejection), source, 500 * 1024 * 1024).into_owned()
    }

    #[test]
    fn a_link_clip_is_never_told_about_an_upload_that_did_not_arrive() {
        for source in ["twitch", "medal", "youtube"] {
            for code in [
                "file_missing",
                "probe_failed",
                "download_failed",
                "too_large",
            ] {
                assert!(text(code, source).contains("Link"), "{source} {code}");
            }
        }
        assert!(text("file_missing", "file").contains("nicht vollständig angekommen"));
        assert!(!text("probe_failed", "file").contains("Link"));
        assert!(text("too_large", "youtube").contains("500 MB"));
    }
}
