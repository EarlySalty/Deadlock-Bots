use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serenity::all::{GuildId, UserId};
use serenity::http::{Http, HttpError};

use crate::DiscordAdapter;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Membership {
    Member { roles: Vec<u64>, owner_id: u64 },
    NotMember,
    Unknown,
}

#[derive(Default)]
struct Request {
    nonce: String,
    count: Option<u32>,
    seen: BTreeSet<u32>,
    complete: bool,
}

#[derive(Default)]
pub struct MemberChunks {
    sequence: AtomicU64,
    guilds: Mutex<HashMap<u64, Request>>,
}

impl MemberChunks {
    pub(crate) fn begin(&self, guild_id: u64) -> String {
        let nonce = format!(
            "ccs-{guild_id:x}-{}",
            self.sequence.fetch_add(1, Ordering::Relaxed)
        );
        if let Ok(mut guilds) = self.guilds.lock() {
            guilds.insert(
                guild_id,
                Request {
                    nonce: nonce.clone(),
                    ..Request::default()
                },
            );
        }
        nonce
    }

    pub(crate) fn received(&self, guild_id: u64, nonce: Option<&str>, index: u32, count: u32) {
        let Ok(mut guilds) = self.guilds.lock() else {
            return;
        };
        let Some(request) = guilds.get_mut(&guild_id) else {
            return;
        };
        if nonce != Some(request.nonce.as_str()) || index >= count {
            return;
        }
        request.count = Some(count);
        request.seen.insert(index);
        request.complete = u32::try_from(request.seen.len()).is_ok_and(|seen| seen == count);
    }

    pub(crate) fn forget(&self, guild_id: u64) {
        if let Ok(mut guilds) = self.guilds.lock() {
            guilds.remove(&guild_id);
        }
    }

    pub(crate) fn invalidate_all(&self) {
        if let Ok(mut guilds) = self.guilds.lock() {
            guilds.clear();
        }
    }

    pub fn is_complete(&self, guild_id: u64) -> bool {
        self.guilds
            .lock()
            .ok()
            .and_then(|guilds| guilds.get(&guild_id).map(|request| request.complete))
            .unwrap_or(false)
    }
}

fn is_unknown_member(error: &serenity::Error) -> bool {
    match error {
        serenity::Error::Http(HttpError::UnsuccessfulRequest(response)) => {
            response.status_code.as_u16() == 404 && response.error.code == 10007
        }
        _ => false,
    }
}

async fn rest_membership(
    http: &Http,
    guild_id: GuildId,
    user_id: UserId,
    owner_id: u64,
) -> Membership {
    match http.get_member(guild_id, user_id).await {
        Ok(member) => Membership::Member {
            roles: member.roles.iter().map(|role| role.get()).collect(),
            owner_id,
        },
        Err(error) if is_unknown_member(&error) => Membership::NotMember,
        Err(error) => {
            tracing::debug!(%error, guild_id = guild_id.get(), "Mitgliedschaft per REST nicht prüfbar");
            Membership::Unknown
        }
    }
}

impl DiscordAdapter {
    pub fn members_complete(&self, guild_id: u64) -> bool {
        self.member_chunks.is_complete(guild_id)
    }

    fn cached_membership(
        &self,
        guild_id: GuildId,
        user_id: UserId,
    ) -> (Option<u64>, Option<Vec<u64>>) {
        self.cache()
            .guild(guild_id)
            .map(|guild| {
                (
                    Some(guild.owner_id.get()),
                    guild
                        .members
                        .get(&user_id)
                        .map(|member| member.roles.iter().map(|role| role.get()).collect()),
                )
            })
            .unwrap_or((None, None))
    }

    pub async fn confirmed_membership(&self, guild_id: u64, user_id: u64) -> Membership {
        if guild_id == 0 || user_id == 0 {
            return Membership::Unknown;
        }
        let (gid, uid) = (GuildId::new(guild_id), UserId::new(user_id));
        let Some(owner_id) = self.cached_membership(gid, uid).0 else {
            return Membership::Unknown;
        };
        self.with_http(|http| rest_membership(http, gid, uid, owner_id))
            .await
            .unwrap_or(Membership::Unknown)
    }

    pub async fn membership(&self, guild_id: u64, user_id: u64) -> Membership {
        if guild_id == 0 || user_id == 0 {
            return Membership::NotMember;
        }
        let (gid, uid) = (GuildId::new(guild_id), UserId::new(user_id));
        let (owner_id, cached) = self.cached_membership(gid, uid);
        let Some(owner_id) = owner_id else {
            return Membership::Unknown;
        };
        match cached {
            Some(roles) => Membership::Member { roles, owner_id },
            None if self.members_complete(guild_id) => Membership::NotMember,
            None => self
                .with_http(|http| rest_membership(http, gid, uid, owner_id))
                .await
                .unwrap_or(Membership::Unknown),
        }
    }
}
