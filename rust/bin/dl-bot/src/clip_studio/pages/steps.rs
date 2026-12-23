use dl_clip_studio::model::{Project, ProjectItem, ProjectState, Publication, PublicationState};
use dl_clip_studio::store::projects;
use dl_clip_studio::store::publications::{self, BlockedClip, Blocker};
use maud::{html, Markup};

use super::fragments::api;
use super::{duration_label, joined, path};
use crate::clip_studio::Studio;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Arrange,
    Package,
    Cut,
    Complete,
    Upload,
    Published,
}

const LISTED: [Step; 5] = [
    Step::Arrange,
    Step::Package,
    Step::Cut,
    Step::Complete,
    Step::Upload,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    Remove,
    Reopen,
    Discard,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    Clear,
    Stuck(Blocker),
    Outdated(Vec<BlockedClip>),
}

pub async fn standing(
    studio: &Studio,
    project: &Project,
    publication: Option<&Publication>,
) -> dl_clip_studio::Result<Standing> {
    let Some(publication) = publication else {
        return Ok(Standing::Clear);
    };
    if let Some(blocker) = publications::blocker(&studio.pool, publication).await? {
        return Ok(Standing::Stuck(blocker));
    }
    if in_publication(Some(publication)) {
        return Ok(Standing::Clear);
    }
    let deleted = publications::outdated_clips(&studio.pool, project.id).await?;
    Ok(if deleted.is_empty() {
        Standing::Clear
    } else {
        Standing::Outdated(deleted)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub step: Step,
    pub fix: Option<Fix>,
    pub blocked: bool,
    pub recut: bool,
}

pub const RECUT: &str = "Ein Clip aus diesem Projekt wurde gelöscht. Lade das Schnittpaket neu und schneide das Video ohne diesen Clip.";

impl Progress {
    pub fn current(
        project: &Project,
        items: &[ProjectItem],
        exported: bool,
        publication: Option<&Publication>,
        standing: &Standing,
    ) -> Self {
        let outdated = matches!(standing, Standing::Outdated(_));
        let stuck = matches!(standing, Standing::Stuck(_));
        let blocked = items.iter().any(|item| !item.usable);
        let step = match ProjectState::parse(&project.state) {
            Some(ProjectState::Published) => Step::Published,
            Some(ProjectState::Completed) if stuck => {
                return Self::fixing(Step::Upload, Fix::Discard, blocked)
            }
            Some(ProjectState::Completed) if in_publication(publication) => Step::Published,
            Some(ProjectState::Completed) if blocked || outdated || items.is_empty() => {
                return Self::fixing(Step::Arrange, Fix::Reopen, blocked)
            }
            Some(ProjectState::Completed) => Step::Upload,
            Some(ProjectState::Open) | None if blocked => {
                return Self::fixing(Step::Arrange, Fix::Remove, blocked)
            }
            Some(ProjectState::Open) | None if items.is_empty() => Step::Arrange,
            Some(ProjectState::Open) | None if exported => Step::Cut,
            Some(ProjectState::Open) | None => Step::Package,
        };
        Self {
            step,
            fix: None,
            blocked,
            recut: false,
        }
    }

    fn fixing(step: Step, fix: Fix, blocked: bool) -> Self {
        Self {
            step,
            fix: Some(fix),
            blocked,
            recut: false,
        }
    }

    fn fix_title(self, fix: Fix) -> &'static str {
        match fix {
            Fix::Discard => "Video verwerfen",
            Fix::Reopen if !self.blocked => "Projekt wieder öffnen",
            Fix::Remove | Fix::Reopen => "Gesperrte Clips entfernen",
        }
    }

    pub fn next_text(self) -> &'static str {
        match self.fix {
            Some(Fix::Remove) => "Gesperrte Clips aus dem Projekt entfernen",
            Some(Fix::Reopen) if self.blocked => {
                "Projekt wieder öffnen, gesperrte Clips entfernen und neu schneiden"
            }
            Some(Fix::Reopen) => "Projekt wieder öffnen, Clips prüfen und neu schneiden",
            Some(Fix::Discard) => "Unter „Veröffentlichen“ das alte Video verwerfen",
            None => self.step.next_text(),
        }
    }
}

impl Progress {
    pub fn reopened_text(self) -> &'static str {
        match (self.fix, self.recut) {
            (Some(Fix::Remove), _) => {
                "Projekt wieder geöffnet. Entferne die gesperrten Clips und schneide das Video neu."
            }
            (_, true) => {
                "Projekt wieder geöffnet. Lade das Schnittpaket neu und schneide das Video ohne den gelöschten Clip."
            }
            _ => "Projekt wieder geöffnet.",
        }
    }
}

impl Step {
    fn title(self) -> &'static str {
        match self {
            Self::Arrange => "Clips ordnen",
            Self::Package => "Schnittpaket laden",
            Self::Cut => "Extern schneiden",
            Self::Complete => "Projekt abschließen",
            Self::Upload => "Fertiges Video hochladen",
            Self::Published => "Veröffentlichung ansehen",
        }
    }

    fn next_text(self) -> &'static str {
        match self {
            Self::Arrange => "Clips im Archiv auswählen und hinzufügen",
            Self::Package => "Reihenfolge prüfen und Schnittpaket laden",
            Self::Cut => "Video schneiden, danach das Projekt abschließen",
            Self::Complete => "Projekt abschließen",
            Self::Upload => "Fertiges Video hochladen",
            Self::Published => "Veröffentlichung ansehen",
        }
    }
}

fn in_publication(publication: Option<&Publication>) -> bool {
    publication.is_some_and(|publication| {
        !matches!(
            PublicationState::parse(&publication.state),
            Some(PublicationState::Failed | PublicationState::Cleaned)
        )
    })
}

pub async fn load(
    studio: &Studio,
    project: &Project,
    items: &[ProjectItem],
) -> dl_clip_studio::Result<Progress> {
    let publication = publications::latest_for_project(&studio.pool, project.id).await?;
    let recut = recut(studio, project, items).await?;
    let exported = !recut && projects::exported(&studio.pool, project.id, items).await?;
    let standing = standing(studio, project, publication.as_ref()).await?;
    let progress = Progress::current(project, items, exported, publication.as_ref(), &standing);
    Ok(Progress { recut, ..progress })
}

pub async fn recut(
    studio: &Studio,
    project: &Project,
    items: &[ProjectItem],
) -> dl_clip_studio::Result<bool> {
    if items.is_empty() || project.state != ProjectState::Open.as_str() {
        return Ok(false);
    }
    projects::needs_recut(&studio.pool, project.id).await
}

fn length_label(items: &[ProjectItem]) -> Option<String> {
    let known: Vec<i32> = items.iter().filter_map(|item| item.duration_ms).collect();
    let total = known.iter().copied().reduce(i32::saturating_add);
    let length = duration_label(total)?;
    Some(if known.len() == items.len() {
        format!("Gesamtlänge {length}")
    } else {
        format!("Gesamtlänge mindestens {length}")
    })
}

pub fn extent(items: &[ProjectItem]) -> String {
    joined([Some(clip_count(items.len())), length_label(items)])
}

fn clip_count(count: usize) -> String {
    match count {
        1 => "1 Clip".into(),
        count => format!("{count} Clips"),
    }
}

fn action(step: Step, progress: Progress, project: &Project, has_items: bool) -> Markup {
    let current = progress.step;
    let id = project.id;
    let open = project.state == ProjectState::Open.as_str();
    let publish = path(&format!("/studio/veroeffentlichen/{id}"));
    html! {
        @match step {
            Step::Arrange if !has_items => {
                a class="ccs-btn ccs-btn-primary" href=(path("/studio#archiv")) { "Clips auswählen" }
            }
            Step::Package if has_items && !progress.blocked => {
                a class={ "ccs-btn" @if current == Step::Package { " ccs-btn-primary" } } href=(api(&format!("/projects/{id}/export.zip"))) { "Schnittpaket laden" }
            }
            Step::Complete if open && has_items && !progress.recut => {
                form data-api=(format!("POST {}", api(&format!("/projects/{id}/complete")))) data-confirm="Projekt abschließen? Danach ist die Reihenfolge fest." {
                    input type="hidden" name="rev" value=(project.revision) data-int data-rev;
                    button class={ "ccs-btn" @if current == Step::Cut { " ccs-btn-primary" } } { "Abschließen" }
                }
            }
            Step::Upload if current == Step::Upload => {
                a class="ccs-btn ccs-btn-primary" href=(publish) { "Zum Hochladen" }
            }
            Step::Upload if current == Step::Published => {
                a class="ccs-btn ccs-btn-primary" href=(publish) { "Veröffentlichung ansehen" }
            }
            _ => {}
        }
    }
}

fn fix_action(fix: Fix, project: &Project) -> Markup {
    let id = project.id;
    html! {
        @match fix {
            Fix::Discard => {
                a class="ccs-btn ccs-btn-primary" href=(path(&format!("/studio/veroeffentlichen/{id}"))) { "Zur Veröffentlichung" }
            }
            Fix::Remove => {
                a class="ccs-btn ccs-btn-primary" href=(path(&format!("/studio/projekte/{id}#project-items"))) { "Clips entfernen" }
            }
            Fix::Reopen => {
                form data-api=(format!("POST {}", api(&format!("/projects/{id}/reopen")))) data-confirm="Projekt wieder öffnen? Danach kannst du die Reihenfolge ändern." {
                    input type="hidden" name="rev" value=(project.revision) data-int data-rev;
                    button class="ccs-btn ccs-btn-primary" { "Projekt wieder öffnen" }
                }
            }
        }
    }
}

pub fn step_list(project: &Project, has_items: bool, progress: Progress) -> Markup {
    let current = progress.step;
    html! {
        section id="project-steps" class="ccs-panel" data-row=(api(&format!("/projects/{}/steps", project.id))) data-kind="project" data-id=(project.id) data-rev=(project.revision) aria-labelledby="project-steps-title" {
            h2 id="project-steps-title" { "Nächste Schritte" }
            @if progress.recut { p class="ccs-callout" { (RECUT) } }
            ol class="ccs-flow" {
                @for (index, step) in LISTED.into_iter().enumerate() {
                    li class=[(step < current).then_some("is-done")] aria-current=[(step == current).then_some("step")] {
                        span class="ccs-flow-num" aria-hidden="true" { (index + 1) }
                        div class="ccs-flow-text" {
                            span {
                                @match progress.fix {
                                    Some(fix) if step == current => { (progress.fix_title(fix)) }
                                    _ => { (step.title()) }
                                }
                            }
                            @if step < current { span class="ccs-meta" { "Erledigt" } }
                            @if step == current { span class="ccs-meta" { "Jetzt dran" } }
                        }
                        @match progress.fix {
                            Some(fix) if step == current => { (fix_action(fix, project)) }
                            Some(_) => {}
                            None => { (action(step, progress, project, has_items)) }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(state: ProjectState) -> Project {
        Project {
            id: 7,
            guild_id: 1,
            title: "Woche".into(),
            intro: None,
            state: state.as_str().into(),
            assignee_id: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            completed_at: None,
            revision: 3,
        }
    }

    fn item(clip_id: i64, usable: bool) -> ProjectItem {
        ProjectItem {
            position: 1,
            clip_id,
            credit_name: "anna".into(),
            credit_hidden: false,
            state: "published".into(),
            duration_ms: None,
            note: None,
            consent_active: usable,
            usable,
            has_media: true,
        }
    }

    #[test]
    fn a_stuck_publication_names_discarding_as_the_next_step() {
        let project = project(ProjectState::Completed);
        let items = [item(1, true)];
        let standing = Standing::Stuck(Blocker::Changed);
        let progress = Progress::current(&project, &items, false, None, &standing);
        let markup = step_list(&project, true, progress).into_string();
        assert!(markup.contains("Video verwerfen"));
        assert!(!markup.contains("Veröffentlichung ansehen"));
        assert!(!progress.next_text().contains("ansehen"));
    }

    #[test]
    fn the_export_link_is_never_offered_with_a_blocked_clip() {
        for state in [
            ProjectState::Open,
            ProjectState::Completed,
            ProjectState::Published,
        ] {
            for usable in [true, false] {
                let project = project(state);
                let items = [item(1, usable), item(2, usable)];
                let progress = Progress::current(&project, &items, false, None, &Standing::Clear);
                let markup = step_list(&project, true, progress).into_string();
                assert_eq!(markup.contains("export.zip"), usable, "{state:?} {usable}");
            }
        }
    }
    #[test]
    fn a_recut_offers_the_package_but_not_the_completion() {
        let project = project(ProjectState::Open);
        let items = [item(1, true)];
        for recut in [true, false] {
            let progress = Progress {
                recut,
                ..Progress::current(&project, &items, false, None, &Standing::Clear)
            };
            let markup = step_list(&project, true, progress).into_string();
            assert!(markup.contains("export.zip"));
            assert_eq!(markup.contains("/complete"), !recut);
            assert_eq!(progress.reopened_text().contains("gelöschten"), recut);
        }
    }
}
