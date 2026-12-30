use dl_core::feature_key::FeatureKey;

use crate::table::List;

const STAGING_INSERT: &str = "INSERT INTO guild_config.voice_staging \
     (guild_id, channel_id, lane_kind, target_category_id, max_members, min_rank, position) \
     SELECT $1, r.channel_id, r.lane_kind, r.target_category_id, r.max_members, r.min_rank, r.position \
     FROM jsonb_to_recordset($2) AS r(channel_id bigint, lane_kind text, target_category_id bigint, max_members integer, min_rank integer, position integer)";

const VOICE_STAGING: List = List {
    field: "staging",
    select:
        "SELECT to_jsonb(r) FROM (SELECT channel_id, lane_kind, target_category_id, max_members, \
             min_rank, position FROM guild_config.voice_staging \
             WHERE guild_id = $1 AND lane_kind NOT IN ('beginner', 'duo') \
             ORDER BY position, channel_id) AS r",
    delete: "DELETE FROM guild_config.voice_staging \
             WHERE guild_id = $1 AND lane_kind NOT IN ('beginner', 'duo')",
    insert: STAGING_INSERT,
    lane_kind: None,
};

const BEGINNER_STAGING: List = List {
    field: "staging",
    select:
        "SELECT to_jsonb(r) FROM (SELECT channel_id, lane_kind, target_category_id, max_members, \
             min_rank, position FROM guild_config.voice_staging \
             WHERE guild_id = $1 AND lane_kind = 'beginner' ORDER BY position, channel_id) AS r",
    delete: "DELETE FROM guild_config.voice_staging \
             WHERE guild_id = $1 AND lane_kind = 'beginner'",
    insert: STAGING_INSERT,
    lane_kind: Some(crate::rows::BEGINNER_LANE_KIND),
};

const DUO_STAGING: List = List {
    field: "staging",
    select:
        "SELECT to_jsonb(r) FROM (SELECT channel_id, lane_kind, target_category_id, max_members, \
             min_rank, position FROM guild_config.voice_staging \
             WHERE guild_id = $1 AND lane_kind = 'duo' ORDER BY position, channel_id) AS r",
    delete: "DELETE FROM guild_config.voice_staging WHERE guild_id = $1 AND lane_kind = 'duo'",
    insert: STAGING_INSERT,
    lane_kind: Some(crate::rows::DUO_LANE_KIND),
};

const MODERATION_RULES: List = List {
    field: "rules",
    select: "SELECT to_jsonb(r) FROM (SELECT violation, action FROM guild_config.moderation_rule \
             WHERE guild_id = $1 ORDER BY violation) AS r",
    delete: "DELETE FROM guild_config.moderation_rule WHERE guild_id = $1",
    insert: "INSERT INTO guild_config.moderation_rule (guild_id, violation, action) \
             SELECT $1, r.violation, r.action \
             FROM jsonb_to_recordset($2) AS r(violation text, action text)",
    lane_kind: None,
};

const LFG_FORUM_TAGS: List = List {
    field: "forum_tags",
    select: "SELECT to_jsonb(r) FROM (SELECT purpose, tag_id FROM guild_config.lfg_forum_tag \
             WHERE guild_id = $1 ORDER BY purpose) AS r",
    delete: "DELETE FROM guild_config.lfg_forum_tag WHERE guild_id = $1",
    insert: "INSERT INTO guild_config.lfg_forum_tag (guild_id, purpose, tag_id) \
             SELECT $1, r.purpose, r.tag_id \
             FROM jsonb_to_recordset($2) AS r(purpose text, tag_id bigint)",
    lane_kind: None,
};

const FAQ_ENTRIES: List = List {
    field: "entries",
    select: "SELECT to_jsonb(r) FROM (SELECT entry_id, position, language, question, answer \
             FROM guild_config.faq_entry WHERE guild_id = $1 ORDER BY position, entry_id) AS r",
    delete: "DELETE FROM guild_config.faq_entry WHERE guild_id = $1",
    insert: "INSERT INTO guild_config.faq_entry (guild_id, entry_id, position, language, question, answer) \
             SELECT $1, COALESCE(r.entry_id, \
             nextval(pg_get_serial_sequence('guild_config.faq_entry', 'entry_id'))), \
             r.position, r.language, r.question, r.answer \
             FROM jsonb_to_recordset($2) AS r(entry_id bigint, position integer, language text, question text, answer text)",
    lane_kind: None,
};

const RANK_ROLES: List = List {
    field: "roles",
    select:
        "SELECT to_jsonb(r) FROM (SELECT rank_value, subrank, role_id FROM guild_config.rank_role \
             WHERE guild_id = $1 ORDER BY rank_value, subrank) AS r",
    delete: "DELETE FROM guild_config.rank_role WHERE guild_id = $1",
    insert: "INSERT INTO guild_config.rank_role (guild_id, rank_value, subrank, role_id) \
             SELECT $1, r.rank_value, r.subrank, r.role_id \
             FROM jsonb_to_recordset($2) AS r(rank_value integer, subrank integer, role_id bigint)",
    lane_kind: None,
};

pub(crate) const fn list(feature: FeatureKey) -> Option<&'static List> {
    match feature {
        FeatureKey::VoiceLanes => Some(&VOICE_STAGING),
        FeatureKey::BeginnerLanes => Some(&BEGINNER_STAGING),
        FeatureKey::DuoLanes => Some(&DUO_STAGING),
        FeatureKey::Moderation => Some(&MODERATION_RULES),
        FeatureKey::Lfg => Some(&LFG_FORUM_TAGS),
        FeatureKey::Faq => Some(&FAQ_ENTRIES),
        FeatureKey::RankRoles => Some(&RANK_ROLES),
        _ => None,
    }
}
