use super::a;
use a::store::delta_web_permissions::{check_subject, Action};
use serde_json::{json, Value};
use sqlx::PgPool;

const NAME_MAX_CHARS: usize = 32;
const ROLES_MAX: usize = 250;
const AVATAR_PREFIX: &str = "https://cdn.discordapp.com/avatars/";

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Profile {
    pub name: Option<String>,
    pub avatar_hash: Option<String>,
    pub roles: Vec<String>,
}

impl Profile {
    pub(super) fn from_sign_in(
        discord_id: &str,
        name: &str,
        avatar: Option<&str>,
        roles: Vec<String>,
    ) -> Self {
        Self {
            name: display_name(name),
            avatar_hash: avatar.and_then(|url| avatar_hash(discord_id, url)),
            roles: canonical_roles(roles),
        }
    }
}

fn canonical_id(id: &str) -> bool {
    id.parse::<u64>()
        .is_ok_and(|n| n > 0 && n.to_string() == id)
}

pub(super) fn display_name(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let name: String = cleaned.trim().chars().take(NAME_MAX_CHARS).collect();
    let name = name.trim_end();
    (!name.is_empty()).then(|| name.to_owned())
}

fn valid_hash(hash: &str) -> bool {
    let hex = hash.strip_prefix("a_").unwrap_or(hash);
    hex.len() == 32
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn avatar_hash(discord_id: &str, url: &str) -> Option<String> {
    let rest = url.strip_prefix(AVATAR_PREFIX)?;
    let (id, file) = rest.split_once('/')?;
    let (hash, ext) = file.rsplit_once('.')?;
    let animated = hash.starts_with("a_");
    let ext_ok = matches!((ext, animated), ("png", false) | ("gif", true));
    (canonical_id(discord_id) && id == discord_id && ext_ok && valid_hash(hash))
        .then(|| hash.to_owned())
}

pub(super) fn avatar_url(discord_id: &str, hash: Option<&str>) -> Option<String> {
    let hash = hash.filter(|h| valid_hash(h))?;
    canonical_id(discord_id).then(|| format!("{AVATAR_PREFIX}{discord_id}/{hash}.png?size=64"))
}

fn canonical_roles(roles: Vec<String>) -> Vec<String> {
    let mut roles: Vec<String> = roles.into_iter().filter(|r| canonical_id(r)).collect();
    roles.sort_unstable();
    roles.dedup();
    roles.truncate(ROLES_MAX);
    roles
}

pub(super) enum Lookup {
    Found(Value),
    Missing,
    Unavailable,
}

type Row = (String, Option<String>, Option<String>, Vec<String>, bool);

pub(super) async fn session_body(
    pool: &PgPool,
    guild: &str,
    session_hash: &[u8],
    csrf_token: &str,
) -> Lookup {
    let row = sqlx::query_as::<_, Row>("SELECT discord_id,display_name,avatar_hash,member_roles,reimport_generation IS NOT NULL FROM community_clips.admin_sessions WHERE guild_id=$1 AND session_hash=$2 AND expires_at>clock_timestamp()")
        .bind(guild)
        .bind(session_hash)
        .fetch_optional(pool)
        .await;
    let (id, name, hash, roles, restricted) = match row {
        Ok(Some(row)) => row,
        Ok(None) => return Lookup::Missing,
        Err(_) => return Lookup::Unavailable,
    };
    let studio = if restricted {
        false
    } else {
        match studio(pool, guild, &id, &roles).await {
            Ok(v) => v,
            Err(()) => return Lookup::Unavailable,
        }
    };
    Lookup::Found(json!({
        "csrf_token": csrf_token,
        "user": {
            "name": name.as_deref().and_then(display_name).unwrap_or_default(),
            "avatar_url": avatar_url(&id, hash.as_deref()),
        },
        "studio": studio,
    }))
}

async fn studio(pool: &PgPool, guild: &str, id: &str, roles: &[String]) -> Result<bool, ()> {
    let roles: Vec<String> = roles.iter().filter(|r| canonical_id(r)).cloned().collect();
    let mut tx = pool.begin().await.map_err(|_| ())?;
    let mut permitted = false;
    for action in Action::ALL {
        match check_subject(&mut tx, guild, id, &roles, action).await {
            Ok(_) => {
                permitted = true;
                break;
            }
            Err(a::contract::Error::Forbidden) => {}
            Err(_) => return Err(()),
        }
    }
    tx.commit().await.map_err(|_| ())?;
    Ok(permitted)
}

#[cfg(test)]
mod tests {
    use super::{avatar_hash, avatar_url, canonical_roles, display_name, Profile};

    const ID: &str = "123456789012345678";
    const HASH: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn display_name_strips_controls_trims_and_caps_at_discord_max() {
        assert_eq!(display_name("Nani").as_deref(), Some("Nani"));
        assert_eq!(display_name(""), None);
        assert_eq!(display_name("  \u{0}\t\n "), None);
        assert_eq!(
            display_name("Na\u{7}ni\u{1b}[31m").as_deref(),
            Some("Nani[31m")
        );
        assert_eq!(display_name("  Ümläut ß  ").as_deref(), Some("Ümläut ß"));
        let long = "é".repeat(40);
        assert_eq!(display_name(&long).map(|n| n.chars().count()), Some(32));
        assert_eq!(
            display_name(&format!("{}   x", "a".repeat(31))).as_deref(),
            Some("a".repeat(31).as_str())
        );
    }

    #[test]
    fn avatar_hash_only_from_matching_discord_cdn_url() {
        let png = format!("https://cdn.discordapp.com/avatars/{ID}/{HASH}.png");
        let gif = format!("https://cdn.discordapp.com/avatars/{ID}/a_{HASH}.gif");
        assert_eq!(avatar_hash(ID, &png).as_deref(), Some(HASH));
        assert_eq!(avatar_hash(ID, &gif), Some(format!("a_{HASH}")));
        for bad in [
            format!("https://cdn.discordapp.com/avatars/999/{HASH}.png"),
            format!("http://cdn.discordapp.com/avatars/{ID}/{HASH}.png"),
            format!("https://evil.example/avatars/{ID}/{HASH}.png"),
            format!("https://cdn.discordapp.com/avatars/{ID}/{HASH}.gif"),
            format!(
                "https://cdn.discordapp.com/avatars/{ID}/{}.png",
                &HASH[..31]
            ),
            format!(
                "https://cdn.discordapp.com/avatars/{ID}/{}.png",
                HASH.to_uppercase()
            ),
            format!("https://cdn.discordapp.com/avatars/{ID}/../{HASH}.png"),
            format!("https://cdn.discordapp.com/avatars/{ID}/{HASH}.png?x=1"),
            String::new(),
        ] {
            assert_eq!(avatar_hash(ID, &bad), None, "{bad}");
        }
        assert_eq!(avatar_hash("0", &png), None);
    }

    #[test]
    fn avatar_url_is_built_server_side_or_null() {
        assert_eq!(
            avatar_url(ID, Some(HASH)).as_deref(),
            Some(format!("https://cdn.discordapp.com/avatars/{ID}/{HASH}.png?size=64").as_str())
        );
        assert_eq!(
            avatar_url(ID, Some(&format!("a_{HASH}"))),
            Some(format!(
                "https://cdn.discordapp.com/avatars/{ID}/a_{HASH}.png?size=64"
            ))
        );
        assert_eq!(avatar_url(ID, None), None);
        assert_eq!(avatar_url(ID, Some("x/../y")), None);
        assert_eq!(avatar_url("abc", Some(HASH)), None);
    }

    #[test]
    fn roles_keep_only_canonical_snowflakes() {
        assert_eq!(
            canonical_roles(vec![
                "22".into(),
                "011".into(),
                "-5".into(),
                "11".into(),
                "22".into(),
                "x".into()
            ]),
            vec!["11".to_owned(), "22".to_owned()]
        );
        let p = Profile::from_sign_in(ID, "", None, vec![]);
        assert_eq!(p, Profile::default());
    }
}

#[cfg(test)]
mod db_tests {
    use super::{session_body, Lookup};
    use serde_json::Value;
    use sqlx::PgPool;

    async fn exec(pool: &PgPool, sql: &str) {
        sqlx::query(sql).execute(pool).await.expect(sql);
    }

    async fn session(pool: &PgPool, hash: &[u8], id: &str, roles: &[&str]) {
        let roles: Vec<String> = roles.iter().map(|r| (*r).to_owned()).collect();
        sqlx::query("INSERT INTO community_clips.admin_sessions(guild_id,session_hash,discord_id,csrf_token,display_name,avatar_hash,member_roles) VALUES('123',$1,$2,'sha256:'||repeat('0',64),'Nani','0123456789abcdef0123456789abcdef',$3)")
            .bind(hash)
            .bind(id)
            .bind(roles)
            .execute(pool)
            .await
            .expect("insert session");
    }

    async fn body(pool: &PgPool, hash: &[u8]) -> Option<Value> {
        match session_body(pool, "123", hash, "csrf").await {
            Lookup::Found(v) => Some(v),
            Lookup::Missing => None,
            Lookup::Unavailable => panic!("storage unavailable"),
        }
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN; run via test-db-run"]
    async fn session_reports_profile_and_studio_from_the_permission_model() {
        let db = dl_central_db::test_pool().await.expect("test db");
        let pool = db.pool();
        exec(pool, "UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=now(),verified_through=required_through WHERE singleton").await;
        exec(
            pool,
            "INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES('123','42')",
        )
        .await;
        exec(
            pool,
            "INSERT INTO community_clips.web_permission_policy(guild_id,revision) VALUES('123',1)",
        )
        .await;
        exec(pool, "INSERT INTO community_clips.web_role_permissions(guild_id,role_id,action) VALUES('123','777','team.read')").await;

        session(pool, b"owner", "42", &[]).await;
        session(pool, b"team", "501", &["777"]).await;
        session(pool, b"member", "502", &["888"]).await;

        let owner = body(pool, b"owner").await.expect("owner session");
        assert_eq!(owner["csrf_token"], "csrf");
        assert_eq!(owner["user"]["name"], "Nani");
        assert_eq!(
            owner["user"]["avatar_url"],
            "https://cdn.discordapp.com/avatars/42/0123456789abcdef0123456789abcdef.png?size=64"
        );
        assert_eq!(owner["studio"], true);
        assert_eq!(body(pool, b"team").await.expect("team")["studio"], true);
        assert_eq!(
            body(pool, b"member").await.expect("member")["studio"],
            false
        );
        assert!(body(pool, b"unknown").await.is_none());

        exec(pool, "INSERT INTO community_clips.admin_sessions(guild_id,session_hash,discord_id,csrf_token) VALUES('123','\\x6c6567616379','503','sha256:'||repeat('0',64))").await;
        let legacy = body(pool, b"legacy").await.expect("legacy session");
        assert_eq!(legacy["user"]["name"], "");
        assert_eq!(legacy["user"]["avatar_url"], Value::Null);
        assert_eq!(legacy["studio"], false);

        assert!(sqlx::query("INSERT INTO community_clips.admin_sessions(guild_id,session_hash,discord_id,csrf_token,display_name) VALUES('123','long','504','sha256:'||repeat('0',64),repeat('x',33))").execute(pool).await.is_err());
        assert!(sqlx::query("INSERT INTO community_clips.admin_sessions(guild_id,session_hash,discord_id,csrf_token,avatar_hash) VALUES('123','bad','505','sha256:'||repeat('0',64),'../x')").execute(pool).await.is_err());
        assert!(sqlx::query("INSERT INTO community_clips.admin_sessions(guild_id,session_hash,discord_id,csrf_token,member_roles) VALUES('123','role','506','sha256:'||repeat('0',64),ARRAY['01'])").execute(pool).await.is_err());

        let registered: i64 = sqlx::query_scalar("SELECT count(*) FROM core.privacy_field_registry WHERE schema_name='community_clips' AND table_name='admin_sessions' AND column_name IN ('display_name','avatar_hash','member_roles') AND retention_action='expire_with_domain' AND erasure_action='delete_row_on_user_delete'")
            .fetch_one(pool)
            .await
            .expect("registry");
        assert_eq!(registered, 3);

        exec(pool, "SELECT community_clips.erase_identity('discord:501')").await;
        assert!(body(pool, b"team").await.is_none());
        let left: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM community_clips.admin_sessions WHERE discord_id='501'",
        )
        .fetch_one(pool)
        .await
        .expect("count");
        assert_eq!(left, 0);
        assert_eq!(body(pool, b"owner").await.expect("owner")["studio"], true);
    }
}
