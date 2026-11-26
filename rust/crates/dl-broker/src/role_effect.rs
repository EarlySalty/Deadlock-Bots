//! Role-specific durable exclusion and receipt. An unresolved write is a
//! permanent fence, not a lease; another key cannot bypass it.
use sha2::{Digest,Sha256};
use sqlx::PgPool;

pub(crate) const EXACT_ACTION:&str="remove_exact_v1";
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) struct Target {
    pub guild:u64, pub user:u64, pub role:u64,
}
pub(crate) enum Admission {
    Execute(Permit), Existing(String), Conflict, Blocked,
}
pub(crate) struct Permit { key:String }

fn hash(key:&str)->String { hex::encode(Sha256::digest(key.as_bytes())) }

pub(crate) async fn begin(pool:&PgPool,key:&str,payload_hash:&str,action:&str,target:Target)
    ->Result<Admission,sqlx::Error>
{
    let key=hash(key);
    let (guild,user,role)=(target.guild.to_string(),target.user.to_string(),target.role.to_string());
    let mut tx=pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(81425021::bigint)").execute(&mut *tx).await?;
    let existing:Option<(String,String,String,String,String,String)>=sqlx::query_as(
        "SELECT payload_hash,action,guild_id,user_id,role_id,state
         FROM bot.broker_role_effects WHERE operation_key_hash=$1"
    ).bind(&key).fetch_optional(&mut *tx).await?;
    if let Some((stored,a,g,u,r,state))=existing {
        tx.commit().await?;
        return Ok(if stored==payload_hash && a==action && g==guild && u==user && r==role {
            Admission::Existing(state)
        } else { Admission::Conflict });
    }
    // Pre-cutover role journal has no target information. A prior key is
    // never re-admitted, and an unresolved legacy writer is a global fence.
    let legacy:bool=sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM bot.broker_effect_receipts
         WHERE action IN ('discord.add_role','discord.remove_role') AND operation_key_hash=$1)"
    ).bind(&key).fetch_one(&mut *tx).await?;
    if legacy { tx.commit().await?; return Ok(Admission::Conflict); }
    let blocked:bool=sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM bot.broker_role_effects
           WHERE guild_id=$1 AND user_id=$2 AND role_id=$3 AND state IN ('started','unknown'))
         OR EXISTS(SELECT 1 FROM bot.broker_effect_receipts
           WHERE action IN ('discord.add_role','discord.remove_role') AND state IN ('started','unknown'))"
    ).bind(&guild).bind(&user).bind(&role).fetch_one(&mut *tx).await?;
    if blocked && action!=EXACT_ACTION {
        tx.commit().await?;
        return Ok(Admission::Blocked);
    }
    sqlx::query("INSERT INTO bot.broker_role_effects
        (operation_key_hash,payload_hash,action,guild_id,user_id,role_id,state,settled_at)
        VALUES($1,$2,$3,$4,$5,$6,$7,CASE WHEN $7='denied' THEN statement_timestamp() END)")
        .bind(&key).bind(payload_hash).bind(action).bind(guild).bind(user).bind(role)
        .bind(if blocked {"denied"} else {"started"}).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(if blocked { Admission::Existing("denied".into()) } else { Admission::Execute(Permit{key}) })
}
pub(crate) async fn settle(pool:&PgPool,permit:Permit,state:&str)->Result<bool,sqlx::Error>{
    Ok(sqlx::query("UPDATE bot.broker_role_effects SET state=$2,settled_at=statement_timestamp()
        WHERE operation_key_hash=$1 AND state='started'")
        .bind(permit.key).bind(state).execute(pool).await?.rows_affected()==1)
}
pub(crate) async fn receipt(pool:&PgPool,key:&str,payload_hash:&str,target:Target)
    ->Result<String,sqlx::Error>
{
    Ok(sqlx::query_scalar("SELECT state FROM bot.broker_role_effects
       WHERE operation_key_hash=$1 AND payload_hash=$2 AND action='remove_exact_v1'
       AND guild_id=$3 AND user_id=$4 AND role_id=$5")
        .bind(hash(key)).bind(payload_hash).bind(target.guild.to_string())
        .bind(target.user.to_string()).bind(target.role.to_string())
        .fetch_optional(pool).await?.unwrap_or_else(||"unknown".into()))
}

pub(crate) fn public_status(state:&str)->&'static str {
    match state { "revoked"=>"revoked","already_absent"=>"already_absent","denied"=>"denied",_=>"unknown" }
}

/// An exact removal does not invoke any generic reconcile/add/live-role path.
/// A successful DELETE alone is not evidence of a transition: require a
/// complete positive before-observation and an absent after-observation.
pub(crate) async fn perform(port:&dyn crate::DiscordPort,target:Target,reason:&str)->&'static str {
    let Target{guild,user,role}=target;
    let before=match port.live_role_members(guild,role).await {
        Ok(snapshot) if snapshot.role_id==role=>snapshot,
        _=>return "denied",
    };
    if !before.members.iter().any(|m|m.user_id==user) { return "already_absent"; }
    if port.remove_role(guild,user,role,reason).await.is_err() { return "unknown"; }
    match port.live_role_members(guild,role).await {
        Ok(snapshot) if snapshot.role_id==role && !snapshot.members.iter().any(|m|m.user_id==user)=>"revoked",
        _=>"unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn agent18_f20_role_effect_excludes_competing_writer_and_recovers_exact_receipt() {
        let db=dl_central_db::testing::test_pool().await.unwrap();
        let pool=db.pool();
        let target=Target{guild:1,user:2,role:3};
        let payload=hash("exact payload");
        let other=hash("changed payload");
        let Admission::Execute(permit)=begin(pool,"f20-first",&payload,EXACT_ACTION,target).await.unwrap() else { panic!("admit") };
        assert_eq!(receipt(pool,"f20-first",&payload,target).await.unwrap(),"started");
        assert!(matches!(begin(pool,"competing",&other,"add",target).await.unwrap(),Admission::Blocked));
        assert!(matches!(begin(pool,"f20-first",&other,EXACT_ACTION,target).await.unwrap(),Admission::Conflict));
        assert!(matches!(begin(pool,"f20-first",&payload,EXACT_ACTION,target).await.unwrap(),Admission::Existing(s) if s=="started"));
        assert!(settle(pool,permit,"revoked").await.unwrap());
        assert_eq!(receipt(pool,"f20-first",&payload,target).await.unwrap(),"revoked");
        assert_eq!(receipt(pool,"f20-first",&other,target).await.unwrap(),"unknown");
        assert_eq!(receipt(pool,"f20-first",&payload,Target{role:4,..target}).await.unwrap(),"unknown");
        let Admission::Execute(permit)=begin(pool,"other",&other,"add",target).await.unwrap() else {panic!("new independently admitted writer")};
        assert!(settle(pool,permit,"unknown").await.unwrap());
        assert!(matches!(begin(pool,"f20-second",&payload,EXACT_ACTION,target).await.unwrap(),Admission::Existing(s) if s=="denied"));
        assert_eq!(receipt(pool,"f20-second",&payload,target).await.unwrap(),"denied");
    }
}
