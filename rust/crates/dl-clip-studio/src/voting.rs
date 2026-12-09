use crate::{Error, Result};
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use sqlx::PgPool;

pub const VOTE_DAYS: i64 = 7;
pub const TOP_RANKS: u32 = 3;

pub fn closes_at(public_at: DateTime<Utc>) -> DateTime<Utc> {
    public_at + Duration::days(VOTE_DAYS)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct ClipVotes {
    pub position: i32,
    pub clip_id: i64,
    pub credit_name: String,
    pub votes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ranked {
    pub rank: u32,
    pub clip_id: i64,
    pub votes: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Tally {
    pub my_clip_id: i64,
    pub clips: Vec<ClipVotes>,
    pub top: Vec<Ranked>,
}

pub fn top(clips: &[ClipVotes]) -> Vec<Ranked> {
    let mut ordered: Vec<&ClipVotes> = clips.iter().filter(|clip| clip.votes > 0).collect();
    ordered.sort_by(|a, b| b.votes.cmp(&a.votes).then(a.position.cmp(&b.position)));
    let mut ranked = Vec::new();
    for (index, clip) in ordered.iter().enumerate() {
        let rank = match ranked.last() {
            Some(Ranked { rank, votes, .. }) if *votes == clip.votes => *rank,
            _ => u32::try_from(index + 1).unwrap_or(u32::MAX),
        };
        if rank > TOP_RANKS {
            break;
        }
        ranked.push(Ranked {
            rank,
            clip_id: clip.clip_id,
            votes: clip.votes,
        });
    }
    ranked
}

pub async fn cast(
    pool: &PgPool,
    publication_id: i64,
    voter_id: i64,
    clip_id: i64,
    now: DateTime<Utc>,
) -> Result<()> {
    let written = sqlx::query(
        "INSERT INTO clip_studio.ballots (publication_id, voter_id, clip_id, updated_at)
         SELECT p.id, $2, $3, $4 FROM clip_studio.publications p
          WHERE p.id = $1 AND p.state = 'public' AND p.vote_closes_at > $4
         ON CONFLICT (publication_id, voter_id)
         DO UPDATE SET clip_id = excluded.clip_id, updated_at = excluded.updated_at",
    )
    .bind(publication_id)
    .bind(voter_id)
    .bind(clip_id)
    .bind(now)
    .execute(pool)
    .await;
    match written {
        Ok(done) if done.rows_affected() == 1 => Ok(()),
        Ok(_) => Err(Error::VotingClosed),
        Err(sqlx::Error::Database(db)) if db.code().as_deref() == Some("23503") => {
            Err(Error::Invalid("clip is not part of this video"))
        }
        Err(err) => Err(err.into()),
    }
}

pub async fn my_vote(pool: &PgPool, publication_id: i64, voter_id: i64) -> Result<Option<i64>> {
    Ok(sqlx::query_scalar(
        "SELECT clip_id FROM clip_studio.ballots WHERE publication_id = $1 AND voter_id = $2",
    )
    .bind(publication_id)
    .bind(voter_id)
    .fetch_optional(pool)
    .await?)
}

async fn counts(pool: &PgPool, publication_id: i64) -> Result<Vec<ClipVotes>> {
    Ok(sqlx::query_as(
        "SELECT i.position, i.clip_id,
                CASE WHEN i.credit_hidden OR btrim(i.credit_name) = '' THEN 'Clip ' || i.position
                     ELSE btrim(i.credit_name) END AS credit_name,
                count(b.voter_id) AS votes
           FROM clip_studio.publication_items i
           LEFT JOIN clip_studio.ballots b
             ON b.publication_id = i.publication_id AND b.clip_id = i.clip_id
          WHERE i.publication_id = $1
          GROUP BY i.position, i.clip_id, i.credit_name, i.credit_hidden
          ORDER BY i.position",
    )
    .bind(publication_id)
    .fetch_all(pool)
    .await?)
}

pub async fn tally_for(pool: &PgPool, publication_id: i64, voter_id: i64) -> Result<Option<Tally>> {
    let Some(my_clip_id) = my_vote(pool, publication_id, voter_id).await? else {
        return Ok(None);
    };
    let clips = counts(pool, publication_id).await?;
    let top = top(&clips);
    Ok(Some(Tally {
        my_clip_id,
        clips,
        top,
    }))
}

pub async fn result(pool: &PgPool, publication_id: i64) -> Result<Vec<Ranked>> {
    Ok(top(&counts(pool, publication_id).await?))
}

pub async fn due_results(pool: &PgPool, now: DateTime<Utc>) -> Result<Vec<i64>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM clip_studio.publications
          WHERE state = 'public' AND vote_closes_at <= $1 AND vote_result_posted_at IS NULL
          ORDER BY vote_closes_at, id",
    )
    .bind(now)
    .fetch_all(pool)
    .await?)
}

pub async fn mark_result_posted(pool: &PgPool, publication_id: i64) -> Result<bool> {
    let done = sqlx::query(
        "UPDATE clip_studio.publications SET vote_result_posted_at = now()
          WHERE id = $1 AND vote_result_posted_at IS NULL",
    )
    .bind(publication_id)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(position: i32, votes: i64) -> ClipVotes {
        ClipVotes {
            position,
            clip_id: i64::from(position) * 10,
            credit_name: String::new(),
            votes,
        }
    }

    #[test]
    fn ties_share_rank_and_top_three_cuts_by_rank() {
        let clips = [clip(1, 5), clip(2, 9), clip(3, 5), clip(4, 2), clip(5, 0)];
        let ranks: Vec<(u32, i64)> = top(&clips).iter().map(|r| (r.rank, r.clip_id)).collect();
        assert_eq!(ranks, vec![(1, 20), (2, 10), (2, 30)]);

        let tied = [clip(1, 3), clip(2, 3), clip(3, 3), clip(4, 3), clip(5, 1)];
        let ranks: Vec<u32> = top(&tied).iter().map(|r| r.rank).collect();
        assert_eq!(ranks, vec![1, 1, 1, 1]);

        let spread = [clip(1, 4), clip(2, 3), clip(3, 3), clip(4, 2)];
        let ranks: Vec<(u32, i64)> = top(&spread).iter().map(|r| (r.rank, r.clip_id)).collect();
        assert_eq!(ranks, vec![(1, 10), (2, 20), (2, 30)]);
    }

    #[test]
    fn window_is_seven_days() {
        let public_at = DateTime::parse_from_rfc3339("2026-12-01T18:00:00Z")
            .expect("timestamp")
            .with_timezone(&Utc);
        assert_eq!(
            closes_at(public_at).to_rfc3339(),
            "2026-12-08T18:00:00+00:00"
        );
    }
}
