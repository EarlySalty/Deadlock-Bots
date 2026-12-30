use serde::{Deserialize, Serialize};

pub const BEGINNER_LANE_KIND: &str = "beginner";
pub const DUO_LANE_KIND: &str = "duo";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StagingChannel {
    pub channel_id: i64,
    #[serde(default)]
    pub lane_kind: String,
    #[serde(default)]
    pub target_category_id: Option<i64>,
    #[serde(default)]
    pub max_members: Option<i32>,
    #[serde(default)]
    pub min_rank: Option<i32>,
    #[serde(default)]
    pub position: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RankRole {
    pub rank_value: i32,
    pub subrank: i32,
    pub role_id: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LfgForumTag {
    pub purpose: String,
    pub tag_id: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ModerationRule {
    pub violation: String,
    pub action: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FaqEntry {
    #[serde(default)]
    pub entry_id: Option<i64>,
    #[serde(default)]
    pub position: i32,
    pub language: String,
    pub question: String,
    pub answer: String,
}
