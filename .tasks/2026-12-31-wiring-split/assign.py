import pathlib
import re

AREAS = {
    "main.rs": {
        "mod": """
            fn env|fn broker_token_chain|fn warn_if_lagebild_token_empty|fn env_bool_default|fn env_u64_default|fn env_i64_default
            fn env_f64_default|fn validate_voice_worker_token|ReadinessReset|fn build_dev_access
            fn chat_text_generator|fn brain_answer_timeout|CentralTwitchLinks|BrokerChannelInfoGlue
            fn cached_channel_info|BRD10_CHANGELOG_|fn changelog_command_spec|ChangelogPostCommand
        """,
        "modules": "fn model_from_lookup",
        "activity": "fn spawn_message_archive|fn legacy_lfg_responder_enabled",
        "voice": "fn lfg_|fn wait_for_gateway_cache_ready",
        "moderation": "fn moderation_enforce_from_lookup|fn moderation_vision_client",
        "steam": "MatcherProviderChoice|fn matcher_provider_choice",
        "brain/mod": """
            fn followup_classifier|fn followup_budget|fn brain_channel_allowlist_from_value|fn discord_brain_answerer
            fn brain_voice_switch|const _|fn brain_image_limits|UnavailableCommunityBrain|fn community_brain_answerer|fn community_brain_for_answers
        """,
    },
    "modglue.rs": {
        "mod": """
            fn is_message_not_found|fn is_channel_not_found|fn is_discord_cannot_send_messages|const OWN_MESSAGE_PAGE_SIZE|fn channel_page
            fn find_own_marked_message|fn truncate_chars|fn category_label|fn normalize_text|fn is_discord_mention|fn strip_mentions
            fn private_channel_overwrites_are_owner_only|fn cached_member_is_admin|fn author_is_admin|fn is_thread_kind|ChannelPlace
            fn cached_channel_place|fn brain_v2_body|fn truncate_brain_chars|const BRAIN_V2_FLAG|const BRAIN_V2_TEXT_LIMIT
        """,
        "brain/handler": """
            BrainHandler|const MAX_FOLLOWUP_DECISIONS|MentionOwner
            fn spawn_brain_command|const BRAIN_USAGE|const BRAIN_OPTED_OUT|const BRAIN_TOO_LONG|const BRAIN_PRIVATE_HELP|const BRAIN_DAILY_LIMIT
            fn brain_command_spec|fn parse_brain_question|fn parse_brain_channel_allowlist
        """,
        "brain/conversation": """
            BrainConversations|BrainTurn|BrainQuestion|fn turns_origin|BrainConversation|ConversationQuestion
            fn brain_followup_acknowledgment|BrainAsk|const BRAIN_CONVERSATION_TTL
        """,
        "brain/direct": """
            BrainDirectReplyPort|fn brain_answer_context|fn brain_channel_is_public|fn direct_brain_question|fn event_images|const REFERENCED_
            const REPLY_FILLER|ReferencedMessage|ChannelLine|fn channel_line|fn same_author_run|fn referenced_run|fn is_reply_filler
            fn reply_question|fn fetch_message|fn guide_channel|fn guide_question|fn unprompted_candidate|MemberReadableChannels
        """,
        "brain/reply": """
            fn brain_failure_notice|fn direct_brain_message_reference|fn direct_brain_reply_body|fn direct_brain_text|fn brain_bridge_reply_from_body
            fn brain_ephemeral_reply|fn brain_public_message_body|fn brain_answer_embed_body|fn brain_action_embed_body|fn truncate_above_graphics
            fn brain_answer_heading|fn clean_brain_markdown|fn brain_heading_as_bold|const BRAIN_EMBED_|const BRAIN_EPHEMERAL_FLAG
        """,
        "moderation": """
            ModGlue|const MODERATION_EVIDENCE|fn moderation_evidence|fn env_duration_secs|const DISCORD_FIELD_LIMIT|const CASE_IMAGE_
            const DISCORD_MESSAGE_SAFE_LIMIT|const AUTO_RAGEBAITER_TAG_SET_BY|fn short_error_text|fn classify_discord_error|fn classify_dm_error
            fn log_discord_error|AimodReviewActions|const MSG_AIMOD|ReviewHandler|fn register_aimod|fn case_jump_url|fn safe_message_text
            fn embed_fields_mut|fn push_embed_field|fn case_attachment_is_image|fn apply_case_attachment_rendering|fn build_case_log_embed
            InviteCacheEntry|BehaviorInviteResolver|fn prune_invite_cache|fn looks_like_invite_code|fn parse_invite_allowlist_fallback
            const INVITE_CACHE_|BehaviorDetectorGlue
        """,
        "modules": """
            CoachingGlue|fn coach_member_tuple|CoachingReqGlue|fn coach_ids_of|fn member_cache_complete|fn unknown_member_as_done|ConciergeGlue
        """,
        "community": """
            InviteGlue|SurveyGlue|fn classify_survey_dm_error|fn faq_message_body|FaqGlue|FeedbackGlue|ReactionRoleGlue|fn reaction_role_
            fn is_member_or_role_not_found|ReactionRoleGatewayGlue|TeamApplicationGlue|RetentionGlue|fn classify_miss_you_dm_error|fn is_user_not_found
        """,
        "voice": "VoiceNudgeGlue|VoiceFeedbackGlue|fn record_concierge_system_dm",
        "activity": """
            LfgFreetextGlue|fn lfg_freetext_question_body|LfgGlue|const LFG_|const JUICE_KAMMER_ID|const OFFTOPIC|fn parse_subrank_role_name
            fn unverified_rank|fn is_lfg_offtopic_channel|fn resolve_lane_label|fn visible_lfg_member_ids|fn rank_from_roles|ActivityBackfillGlue|fn unix_to_db_ts
        """,
    },
}

TESTS = {
    "main.rs": {
        "brain/mod": "fn community_answers_|fn community_brain_|fn brain_startup_",
        "modules": "fn modellwahl",
        "steam": "fn matcher_anbieterwahl",
        "moderation": "fn moderation_enforce_",
        "voice": "fn lfg_panel_|fn lfg_forum_|fn forum_cutover",
        "mod": """
            fn typed_operating|LogWriter|fn lookup|fn empty_lagebild|fn direkte_discord_antworten|fn dl_bot_baut|fn start_registriert
            fn gate_|fn voice_worker_token
        """,
    },
    "modglue.rs": {
        "modules": "fn coach|fn concierge_",
        "activity": "fn np_lane|fn lfg_",
        "community": "fn faq_|fn reaction_role_|fn survey_glue_|fn foundation_glues|fn deliver_dm_",
        "moderation": """
            FakeReviewActions|fn test_review_handler|fn aimod_|fn invite_resolver_|fn attachment_rendering|fn modglue_classifies|fn unconfigured_aimod
        """,
        "mod": """
            fn brain_v2_text|fn assert_brain_v2|fn private_overwrite|fn private_text_channel|fn test_adapter_with_channels|StagedDmSimulator
            fn setup_dm_gate_db|fn invite_and_panel_edits
        """,
        "brain/mod": ".",
    },
}


def table(spec):
    rules = []
    for target, text in spec.items():
        for pat in re.split(r"[|\n]", text):
            pat = pat.strip()
            if pat:
                rules.append((pat, target))
    return rules


def impl_type(key):
    target = key.split(" for ")[-1] if " for " in key else re.sub(r"^impl(<[^>]*>)?\s*", "", key)
    return re.match(r"(?:[A-Za-z_][A-Za-z0-9_]*::)*([A-Za-z0-9_]+)", target).group(1)


def impl_trait(key):
    if " for " not in key:
        return None
    return re.sub(r"^impl(<[^>]*>)?\s*", "", key).split(" for ")[0].split("::")[-1]


def match(rule, item):
    if rule.startswith(("fn ", "const ")):
        return item.key.startswith(rule)
    if item.kind == "impl":
        return rule in (impl_type(item.key), impl_trait(item.key))
    return item.name == rule or (rule.endswith("_") and item.name.startswith(rule))


def new_items():
    path = pathlib.Path(__file__).with_name("new-items.tsv")
    rows = path.read_text().splitlines() if path.exists() else []
    return dict(row.split("\t") for row in rows)


def target_of(item, file, tests=False):
    extra = new_items().get(item.key)
    if extra:
        return extra
    rules = table((TESTS if tests else AREAS)[file])
    hits = [t for r, t in rules if r in (item.key, item.name) or (item.kind == "impl" and r == impl_type(item.key))]
    hits = hits or [t for r, t in rules if r != "." and match(r, item)]
    hits = hits or [t for r, t in rules if r == "."]
    if not hits:
        raise KeyError(f"{file}: no target for {item.key}, add a line to new-items.tsv")
    if len(set(hits)) > 1:
        raise KeyError(f"{file}: {item.key} matches {sorted(set(hits))}")
    return hits[0]
