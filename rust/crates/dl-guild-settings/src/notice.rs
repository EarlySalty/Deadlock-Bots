use dl_core::feature_key::FeatureKey;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

pub const CHANNEL: &str = "guild_settings_changed";

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Notice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature: Option<FeatureKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<i64>,
}

impl Notice {
    pub(crate) fn guild(guild_id: i64) -> Self {
        Self {
            guild_id: Some(guild_id),
            ..Self::default()
        }
    }

    pub(crate) async fn send(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        let payload = serde_json::to_string(self).unwrap_or_default();
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(CHANNEL)
            .bind(payload)
            .execute(conn)
            .await?;
        Ok(())
    }
}
