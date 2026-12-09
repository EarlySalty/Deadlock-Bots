use chrono::{DateTime, Duration, Months, Utc};
use serde::Serialize;

pub const USED_ORIGINAL_DAYS: i64 = 14;
pub const UNUSED_ORIGINAL_DAYS: i64 = 90;
pub const ACTIVE_PROJECT_DAYS: i64 = 30;
pub const FINAL_VIDEO_DAYS: i64 = 30;
pub const PROJECT_INFO_DAYS: i64 = 180;
pub const EVIDENCE_MONTHS: u32 = 36;

pub fn used_original_due(public_at: DateTime<Utc>) -> DateTime<Utc> {
    public_at + Duration::days(USED_ORIGINAL_DAYS)
}

pub fn final_video_due(public_at: DateTime<Utc>) -> DateTime<Utc> {
    public_at + Duration::days(FINAL_VIDEO_DAYS)
}

pub fn evidence_until(from: DateTime<Utc>) -> DateTime<Utc> {
    from.checked_add_months(Months::new(EVIDENCE_MONTHS))
        .unwrap_or(DateTime::<Utc>::MAX_UTC)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ClipFacts {
    pub id: i64,
    pub state: String,
    pub submitted_at: DateTime<Utc>,
    pub media_delete_after: Option<DateTime<Utc>>,
    pub media_path: Option<String>,
    pub active_project_edited_at: Option<DateTime<Utc>>,
    pub pending_publication: bool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PublicationFacts {
    pub id: i64,
    pub state: String,
    pub final_path: Option<String>,
    pub final_delete_after: Option<DateTime<Utc>>,
    pub public_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ProjectFacts {
    pub id: i64,
    pub state: String,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KeptRow {
    pub id: i64,
    pub keep_until: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub clips: Vec<ClipFacts>,
    pub publications: Vec<PublicationFacts>,
    pub projects: Vec<ProjectFacts>,
    pub ended_consents: Vec<KeptRow>,
    pub erasures: Vec<KeptRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileDue {
    pub id: i64,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub clip_media: Vec<FileDue>,
    pub final_videos: Vec<FileDue>,
    pub projects: Vec<i64>,
    pub publications: Vec<i64>,
    pub consents: Vec<i64>,
    pub erasures: Vec<i64>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

pub fn clip_due(clip: &ClipFacts) -> Option<DateTime<Utc>> {
    if matches!(clip.state.as_str(), "withdrawn" | "erased") {
        return Some(clip.submitted_at);
    }
    if clip.pending_publication {
        return None;
    }
    let active = clip
        .active_project_edited_at
        .map(|edited| edited + Duration::days(ACTIVE_PROJECT_DAYS));
    let base = match clip.media_delete_after {
        Some(due) => due,
        None if clip.state == "published" => return active,
        None => clip.submitted_at + Duration::days(UNUSED_ORIGINAL_DAYS),
    };
    Some(active.map_or(base, |active| active.max(base)))
}

pub fn final_video_due_for(publication: &PublicationFacts) -> Option<DateTime<Utc>> {
    publication.final_path.as_ref()?;
    match publication.state.as_str() {
        "failed" | "cleaned" => Some(publication.created_at + Duration::days(FINAL_VIDEO_DAYS)),
        _ => publication.final_delete_after,
    }
}

pub fn publication_row_due(publication: &PublicationFacts) -> Option<DateTime<Utc>> {
    match (
        publication.public_at,
        publication.ended_at,
        publication.state.as_str(),
    ) {
        (Some(_), Some(ended_at), _) => Some(evidence_until(ended_at)),
        (None, _, "failed" | "cleaned") => {
            Some(publication.created_at + Duration::days(PROJECT_INFO_DAYS))
        }
        _ => None,
    }
}

pub fn project_due(project: &ProjectFacts) -> Option<DateTime<Utc>> {
    match project.state.as_str() {
        "completed" | "published" => project
            .completed_at
            .map(|completed| completed + Duration::days(PROJECT_INFO_DAYS)),
        _ => None,
    }
}

fn expired(row: &KeptRow, now: DateTime<Utc>) -> bool {
    row.keep_until.is_none_or(|until| until <= now)
}

pub fn plan(snapshot: &Snapshot, now: DateTime<Utc>) -> Plan {
    let is_due = |due: Option<DateTime<Utc>>| due.is_some_and(|due| due <= now);
    Plan {
        clip_media: snapshot
            .clips
            .iter()
            .filter(|clip| is_due(clip_due(clip)))
            .map(|clip| FileDue {
                id: clip.id,
                path: clip.media_path.clone(),
            })
            .collect(),
        final_videos: snapshot
            .publications
            .iter()
            .filter(|publication| is_due(final_video_due_for(publication)))
            .map(|publication| FileDue {
                id: publication.id,
                path: publication.final_path.clone(),
            })
            .collect(),
        projects: snapshot
            .projects
            .iter()
            .filter(|project| is_due(project_due(project)))
            .map(|project| project.id)
            .collect(),
        publications: snapshot
            .publications
            .iter()
            .filter(|publication| {
                publication.final_path.is_none() && is_due(publication_row_due(publication))
            })
            .map(|publication| publication.id)
            .collect(),
        consents: snapshot
            .ended_consents
            .iter()
            .filter(|row| expired(row, now))
            .map(|row| row.id)
            .collect(),
        erasures: snapshot
            .erasures
            .iter()
            .filter(|row| row.keep_until.is_some_and(|until| until <= now))
            .map(|row| row.id)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .expect("timestamp")
            .with_timezone(&Utc)
    }

    fn clip(state: &str) -> ClipFacts {
        ClipFacts {
            id: 1,
            state: state.into(),
            submitted_at: at("2026-01-01T00:00:00Z"),
            media_delete_after: None,
            media_path: Some("clips/1.mp4".into()),
            active_project_edited_at: None,
            pending_publication: false,
        }
    }

    fn publication(state: &str) -> PublicationFacts {
        PublicationFacts {
            id: 7,
            state: state.into(),
            final_path: Some("final/7.mp4".into()),
            final_delete_after: None,
            public_at: None,
            ended_at: None,
            created_at: at("2026-03-01T00:00:00Z"),
        }
    }

    #[test]
    fn retention_dates_follow_o4() {
        let public_at = at("2026-05-01T12:00:00Z");
        assert_eq!(used_original_due(public_at), at("2026-05-15T12:00:00Z"));
        assert_eq!(final_video_due(public_at), at("2026-05-31T12:00:00Z"));
        assert_eq!(evidence_until(public_at), at("2029-05-01T12:00:00Z"));
        assert_eq!(clip_due(&clip("ready")), Some(at("2026-04-01T00:00:00Z")));
        let project = ProjectFacts {
            id: 3,
            state: "completed".into(),
            completed_at: Some(at("2026-01-01T00:00:00Z")),
        };
        assert_eq!(project_due(&project), Some(at("2026-06-30T00:00:00Z")));
        let open = ProjectFacts {
            state: "open".into(),
            ..project
        };
        assert_eq!(project_due(&open), None);
    }

    #[test]
    fn active_project_extends_unused_original() {
        let now = at("2026-04-10T00:00:00Z");
        let mut active = clip("ready");
        active.active_project_edited_at = Some(at("2026-04-01T00:00:00Z"));
        assert_eq!(clip_due(&active), Some(at("2026-05-01T00:00:00Z")));
        let mut stale = clip("ready");
        stale.active_project_edited_at = Some(at("2026-02-01T00:00:00Z"));
        let snapshot = Snapshot {
            clips: vec![active, stale],
            ..Snapshot::default()
        };
        let due: Vec<i64> = plan(&snapshot, now)
            .clip_media
            .iter()
            .map(|f| f.id)
            .collect();
        assert_eq!(due.len(), 1);
    }

    #[test]
    fn pending_and_published_clips_wait_for_explicit_dates() {
        let mut pending = clip("ready");
        pending.pending_publication = true;
        assert_eq!(clip_due(&pending), None);
        assert_eq!(clip_due(&clip("published")), None);
        let mut used = clip("published");
        used.media_delete_after = Some(at("2026-05-15T12:00:00Z"));
        assert_eq!(clip_due(&used), Some(at("2026-05-15T12:00:00Z")));
        used.pending_publication = true;
        assert_eq!(clip_due(&used), None);
        assert_eq!(
            clip_due(&clip("withdrawn")),
            Some(at("2026-01-01T00:00:00Z"))
        );
    }

    #[test]
    fn final_video_and_evidence_rows() {
        let mut public = publication("public");
        public.public_at = Some(at("2026-03-02T00:00:00Z"));
        public.final_delete_after = Some(final_video_due(at("2026-03-02T00:00:00Z")));
        assert_eq!(
            final_video_due_for(&public),
            Some(at("2026-04-01T00:00:00Z"))
        );
        assert_eq!(publication_row_due(&public), None);
        public.ended_at = Some(at("2026-06-01T00:00:00Z"));
        assert_eq!(
            publication_row_due(&public),
            Some(at("2029-06-01T00:00:00Z"))
        );
        assert_eq!(final_video_due_for(&publication("scheduled")), None);
        assert_eq!(
            final_video_due_for(&publication("failed")),
            Some(at("2026-03-31T00:00:00Z"))
        );
        let snapshot = Snapshot {
            publications: vec![public],
            ..Snapshot::default()
        };
        let plan = plan(&snapshot, at("2030-01-01T00:00:00Z"));
        assert_eq!(plan.final_videos.len(), 1);
        assert!(plan.publications.is_empty());
    }
}
