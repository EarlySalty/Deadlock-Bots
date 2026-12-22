use dl_clip_studio::model::{Project, ProjectItem, ProjectState, Publication, PublicationState};
use dl_clip_studio::store::{projects, publications};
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

impl Step {
    pub fn current(
        project: &Project,
        items: &[ProjectItem],
        exported: bool,
        publication: Option<&Publication>,
    ) -> Self {
        match ProjectState::parse(&project.state) {
            Some(ProjectState::Published) => Self::Published,
            Some(ProjectState::Completed) if in_publication(publication) => Self::Published,
            Some(ProjectState::Completed) => Self::Upload,
            _ if items.is_empty() => Self::Arrange,
            _ if exported => Self::Cut,
            _ => Self::Package,
        }
    }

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

    pub fn next_text(self) -> &'static str {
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
) -> dl_clip_studio::Result<Step> {
    let publication = publications::latest_for_project(&studio.pool, project.id).await?;
    let exported = projects::exported(&studio.pool, project.id, items).await?;
    Ok(Step::current(
        project,
        items,
        exported,
        publication.as_ref(),
    ))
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

fn action(step: Step, current: Step, project: &Project, has_items: bool) -> Markup {
    let id = project.id;
    let open = project.state == ProjectState::Open.as_str();
    let publish = path(&format!("/studio/veroeffentlichen/{id}"));
    html! {
        @match step {
            Step::Arrange if !has_items => {
                a class="ccs-btn ccs-btn-primary" href=(path("/studio#archiv")) { "Clips auswählen" }
            }
            Step::Package if has_items => {
                a class={ "ccs-btn" @if current == Step::Package { " ccs-btn-primary" } } href=(api(&format!("/projects/{id}/export.zip"))) { "Schnittpaket laden" }
            }
            Step::Complete if open && has_items => {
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

pub fn step_list(project: &Project, has_items: bool, current: Step) -> Markup {
    html! {
        section id="project-steps" class="ccs-panel" data-row=(api(&format!("/projects/{}/steps", project.id))) data-kind="project" data-id=(project.id) data-rev=(project.revision) aria-labelledby="project-steps-title" {
            h2 id="project-steps-title" { "Nächste Schritte" }
            ol class="ccs-flow" {
                @for (index, step) in LISTED.into_iter().enumerate() {
                    li class=[(step < current).then_some("is-done")] aria-current=[(step == current).then_some("step")] {
                        span class="ccs-flow-num" aria-hidden="true" { (index + 1) }
                        div class="ccs-flow-text" {
                            span { (step.title()) }
                            @if step < current { span class="ccs-meta" { "Erledigt" } }
                            @if step == current { span class="ccs-meta" { "Jetzt dran" } }
                        }
                        (action(step, current, project, has_items))
                    }
                }
            }
        }
    }
}
