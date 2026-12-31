use serde_json::{Map, Value};

const REDACTED: &str = "redacted";

#[derive(Clone, Copy)]
pub(super) enum Foreign {
    Id(&'static str),
    Text(&'static str),
    TextUnlessOwner {
        text: &'static str,
        owner: &'static str,
    },
    Nested(&'static str),
    Drop(&'static str),
    PairAssessment,
}

use Foreign::{Drop, Id, Nested, PairAssessment, Text, TextUnlessOwner};

const OUTBOX_FIELDS: &[Foreign] = &[
    Nested("payload"),
    Nested("anchor"),
    Nested("idempotency_key"),
    Nested("suppress_reason"),
    Nested("error"),
];

pub(super) const FOREIGN_FIELDS: &[(&str, &[Foreign])] = &[
    ("action_outbox.payload.requester_id", OUTBOX_FIELDS),
    ("action_outbox.user_id", OUTBOX_FIELDS),
    (
        "ai_decision_ledger.subject_user_id",
        &[
            PairAssessment,
            Nested("input_summary"),
            Nested("reason"),
            Nested("payload"),
        ],
    ),
    (
        "ai_moderation_cases.user_id",
        &[Id("mod_id"), Text("mod_deny_reason")],
    ),
    ("claimed_threads.assigned_user_id", &[Id("claimed_by_id")]),
    ("coaching_bans.discord_user_id", &[Text("reason")]),
    (
        "coaching_coach_applications.discord_user_id",
        &[Id("reviewed_by")],
    ),
    (
        "coaching_coachees.discord_user_id",
        &[Text("notes"), Text("current_focus")],
    ),
    (
        "coaching_requests.discord_user_id",
        &[
            Id("assigned_coach_id"),
            Text("assigned_coach_username"),
            Id("preferred_coach_id"),
        ],
    ),
    ("coaching_sessions.user_id", &[Id("coach_id")]),
    ("community_points_ledger.user_id", &[Nested("meta")]),
    (
        "community_team_applications.applicant_user_id",
        &[Id("reviewer_user_id")],
    ),
    ("concierge_pate_requests_pate.pate_id", &[Id("user_id")]),
    ("concierge_pate_requests_user.user_id", &[Id("pate_id")]),
    ("dev_access_requests.target_user_id", &[Id("requested_by")]),
    (
        "guild_user_mod_tags.user_id",
        &[
            TextUnlessOwner {
                text: "reason",
                owner: "set_by",
            },
            Id("set_by"),
        ],
    ),
    ("journey_events.user_id", &[Nested("metadata")]),
    ("journey_user_state.user_id", &[Nested("metadata")]),
    ("member_events.user_id", &[Nested("metadata")]),
    (
        "scrim_match_request_reminders.approved_by_user_id.redacted",
        &[
            Drop("target_participant_ids"),
            Drop("target_discord_user_ids"),
        ],
    ),
    ("scrim_participants.discord_id", &[Text("notes")]),
    ("tempvoice_lanes.owner_id", &[Id("initial_owner_id")]),
    ("text_conversation_log.user_id", &[Id("co_participant_ids")]),
    ("turnier_captain_pick_pool.discord_id", &[Id("picked_by")]),
    ("turnier_match_casters.discord_id", &[Id("assigned_by")]),
    ("turnier_pug_requests.requested_by", &[Id("decided_by")]),
    (
        "turnier_tournament_casters.discord_id",
        &[Id("assigned_by")],
    ),
    (
        "user_mod_tags.user_id",
        &[
            TextUnlessOwner {
                text: "reason",
                owner: "set_by",
            },
            Id("set_by"),
        ],
    ),
    (
        "voice_feedback_requests.user_id",
        &[Text("co_player_names")],
    ),
    ("voice_mate_ratings.rater_user_id", &[Id("mate_user_id")]),
    (
        "voice_mate_ratings_as_mate.mate_user_id",
        &[Id("rater_user_id"), Text("comment")],
    ),
    (
        "invite_requests_target.target_discord_id",
        &[Id("admin_id")],
    ),
    (
        "invite_requests",
        &[Id("admin_id"), Id("target_discord_id")],
    ),
    (
        "beta_invite_audit",
        &[
            TextUnlessOwner {
                text: "discord_name",
                owner: "discord_id",
            },
            Id("discord_id"),
        ],
    ),
    ("bot_event_log", &[Id("discord_id"), Nested("detail")]),
    ("steam_beta_invites", &[Id("discord_id")]),
    ("steam_friendship_miss_tracker", &[Id("user_id")]),
    ("steam_presence_watchlist", &[Text("note")]),
];

pub(super) fn redact(tables: &mut Map<String, Value>, own: &[String]) {
    for (key, rows) in tables.iter_mut() {
        let base = key.split_once(':').map_or(key.as_str(), |(base, _)| base);
        let Some((_, fields)) = FOREIGN_FIELDS.iter().find(|(name, _)| *name == base) else {
            continue;
        };
        let Value::Array(rows) = rows else { continue };
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            for field in *fields {
                redact_field(row, *field, own);
            }
        }
    }
}

fn redact_field(row: &mut Map<String, Value>, field: Foreign, own: &[String]) {
    match field {
        Id(column) => {
            if let Some(value) = row.get_mut(column) {
                redact_id(value, own);
            }
        }
        Text(column) => redact_text(row, column),
        TextUnlessOwner { text, owner } => {
            if !row.get(owner).is_some_and(|value| is_own(value, own)) {
                redact_text(row, text);
            }
        }
        Nested(column) => {
            if let Some(value) = row.get_mut(column) {
                redact_nested(value, own);
            }
        }
        Drop(column) => {
            row.remove(column);
        }
        PairAssessment => redact_pair_assessment(row),
    }
}

fn redact_text(row: &mut Map<String, Value>, column: &str) {
    if let Some(value) = row.get_mut(column).filter(|value| !value.is_null()) {
        *value = Value::from(REDACTED);
    }
}

fn is_own(value: &Value, own: &[String]) -> bool {
    match value {
        Value::Number(number) => own.iter().any(|id| *id == number.to_string()),
        Value::String(text) => own.iter().any(|id| id == text.trim()),
        _ => false,
    }
}

fn redact_id(value: &mut Value, own: &[String]) {
    match value {
        Value::Null => {}
        Value::Array(items) => items.iter_mut().for_each(|item| redact_id(item, own)),
        _ if is_own(value, own) => {}
        _ => *value = Value::from(REDACTED),
    }
}

fn redact_pair_assessment(row: &mut Map<String, Value>) {
    let pair = row
        .get("source")
        .and_then(Value::as_str)
        .is_some_and(|source| source.starts_with("agent.verbinder"));
    if !pair {
        return;
    }
    redact_text(row, "input_summary");
    redact_text(row, "reason");
    if let Some(Value::Object(payload)) = row.get_mut("payload") {
        for (key, value) in payload.iter_mut() {
            if key != "trigger" {
                *value = Value::from(REDACTED);
            }
        }
    }
}

fn redact_nested(value: &mut Value, own: &[String]) {
    match value {
        Value::Object(map) => {
            *map = std::mem::take(map)
                .into_iter()
                .enumerate()
                .map(|(index, (key, mut child))| {
                    if key == "inviter_name" {
                        if !child.is_null() {
                            child = Value::from(REDACTED);
                        }
                    } else if !names_a_location(&key) {
                        redact_nested(&mut child, own);
                    }
                    let masked = mask_snowflakes(&key, own);
                    let key = if masked == key {
                        key
                    } else {
                        format!("{masked}_{index}")
                    };
                    (key, child)
                })
                .collect();
        }
        Value::Array(items) => items.iter_mut().for_each(|item| redact_nested(item, own)),
        Value::String(text) => *text = mask_snowflakes(text, own),
        Value::Number(number) => {
            let digits = number.to_string();
            if is_snowflake(&digits) && !own.contains(&digits) {
                *value = Value::from(REDACTED);
            }
        }
        _ => {}
    }
}

fn names_a_location(key: &str) -> bool {
    [
        "channel_id",
        "message_id",
        "guild_id",
        "role_id",
        "thread_id",
        "category_id",
        "channel_ids",
        "message_ids",
        "role_ids",
        "thread_ids",
    ]
    .iter()
    .any(|suffix| key.ends_with(suffix))
}

fn is_snowflake(digits: &str) -> bool {
    (17..=20).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit())
}

fn mask_snowflakes(text: &str, own: &[String]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(|ch: char| ch.is_ascii_digit()) {
        let (before, tail) = rest.split_at(start);
        let end = tail
            .find(|ch: char| !ch.is_ascii_digit())
            .unwrap_or(tail.len());
        let (digits, after) = tail.split_at(end);
        out.push_str(before);
        if is_snowflake(digits) && !own.iter().any(|id| id == digits) {
            out.push_str(REDACTED);
        } else {
            out.push_str(digits);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use dl_central_db::testing::test_pool;

    const OWN: i64 = 420_000_000_000_000_042;
    const FOREIGN: i64 = 990_000_000_000_000_111;
    const OWN_STEAM: i64 = 76_561_198_000_000_042;
    const SECRET: &str = "FREMDTEXT";

    async fn run(pool: &sqlx::PgPool, sql: &str) {
        let sql = sql
            .replace("{own}", &OWN.to_string())
            .replace("{foreign}", &FOREIGN.to_string())
            .replace("{steam}", &OWN_STEAM.to_string())
            .replace("{secret}", SECRET);
        sqlx::raw_sql(&sql)
            .execute(pool)
            .await
            .unwrap_or_else(|err| panic!("{err}: {sql}"));
    }

    const SEED: &[&str] = &[
        "INSERT INTO core.users(discord_id) VALUES ({own}), ({foreign})",
        "INSERT INTO core.steam_links(discord_id, steam_id, steam_id64) VALUES ({own}, '{steam}', {steam})",
        "INSERT INTO core.user_mod_tags(user_id, mod_tag, set_by, reason) VALUES ({own}, 'eigenes-tag', {foreign}, '{secret}')",
        "INSERT INTO core.guild_user_mod_tags(guild_id, user_id, mod_tag, set_by, reason) VALUES (1, {own}, 'eigenes-tag', {foreign}, '{secret}')",
        "INSERT INTO core.dev_access_requests(action, guild_id, channel_id, source_message_id, requested_by, target_user_id, status, expires_at)
         VALUES ('grant', 1, 2, 3, {foreign}, {own}, 'done', now())",
        "INSERT INTO activity.voice_feedback_requests(id, user_id, sent_at, co_player_names) VALUES (1, {own}, now(), '{secret}')",
        "INSERT INTO activity.voice_mate_ratings(rater_user_id, mate_user_id, rating, comment)
         VALUES ({own}, {foreign}, 'ok', 'eigener kommentar'), ({foreign}, {own}, 'again', '{secret}')",
        "INSERT INTO activity.text_conversation_log(id, user_id, started_at, ended_at, message_count, points, co_participant_ids)
         VALUES (1, {own}, now(), now(), 4, 5, '[{foreign}]')",
        "INSERT INTO activity.journey_events(user_id, guild_id, event_type, metadata) VALUES ({own}, 1, 'join', '{\"inviter_id\":{foreign},\"inviter_name\":\"{secret}\",\"own_steam\":{steam}}')",
        "INSERT INTO activity.journey_user_state(user_id, guild_id, metadata) VALUES ({own}, 1, '{\"pate\":\"<@{foreign}>\"}')",
        "INSERT INTO activity.member_events(id, user_id, guild_id, event_type, metadata)
         VALUES (1, {own}, 1, 'join', '{\"inviter_id\":\"{foreign}\",\"inviter_name\":\"{secret}\",\"invite_code\":\"eigener-code\"}')",
        "INSERT INTO community_points.ledger(discord_id, source, ref, points, occurred_at, meta)
         VALUES ({own}, 'clip_vote', 'eigene-ref', 1, now(), '{\"voter\":{foreign}}')",
        "INSERT INTO turnier.audit_log(action, created_at, user_id, details) VALUES ('eigene-aktion', now(), {own}, '{\"note\":\"eigene-notiz\",\"other\":{foreign}}')",
        "INSERT INTO turnier.tournaments(name, status, team_size, bracket_format, created_by, created_at, updated_at, invite_mode,
             tournament_mode, series_format, exclude_from_leaderboard, tournament_game_mode, auto_lobby_enabled, is_test,
             match_objective, no_show_grace_minutes, source)
         VALUES ('PUG', 'checkin', 2, 'single_elimination', 1, now(), now(), 'solo_only', 'bracket_only', 1, false,
             'standard', true, false, 'auto', 10, 'manual')",
        "INSERT INTO turnier.teams(tournament_id, name, name_key, captain_discord_id, created_at, recruitment_status)
         SELECT id, 'Team', 'team', {own}, now(), 'closed' FROM turnier.tournaments",
        "INSERT INTO turnier.tournament_signups(tournament_id, discord_id, signed_up_at) SELECT id, {own}, now() FROM turnier.tournaments",
        "INSERT INTO turnier.captain_pick_sessions(tournament_id, team_order, total_turns, pick_seconds, turn_deadline)
         SELECT tournament_id, ARRAY[id, id]::BIGINT[], 2, 120, now() FROM turnier.teams",
        "INSERT INTO turnier.captain_pick_pool(tournament_id, discord_id, signup_id, score, signup_order, picked_turn, picked_team_id, pick_source, picked_by, picked_at)
         SELECT s.tournament_id, s.discord_id, s.id, 1.0, 0, 0, t.id, 'captain', {foreign}, now()
           FROM turnier.tournament_signups s JOIN turnier.teams t ON t.tournament_id = s.tournament_id",
        "INSERT INTO turnier.match_casters(match_id, match_type, discord_id, assigned_at, assigned_by) VALUES (1, 'bracket', {own}, now(), {foreign})",
        "INSERT INTO turnier.tournament_casters(tournament_id, discord_id, assigned_at, assigned_by) SELECT id, {own}, now(), {foreign} FROM turnier.tournaments",
        "INSERT INTO turnier.pug_requests(preset_id, requested_by, requested_name, start_at, state, decided_by, decided_at, decline_reason)
         SELECT id, {own}, 'eigener name', now(), 'declined', {foreign}, now(), 'sichtbarer grund'
           FROM turnier.tournament_presets WHERE preset_key IS NOT NULL ORDER BY id LIMIT 1",
        "INSERT INTO bot.claimed_threads(thread_id, assigned_user_id, claimed_by_id) VALUES (7, {own}, {foreign})",
        "INSERT INTO bot.concierge_pate_requests(user_id, guild_id, channel_id, message_id, created_at, status, pate_id)
         VALUES ({own}, 1, 2, 3, now(), 'claimed', {foreign}), ({foreign}, 1, 2, 4, now(), 'claimed', {own})",
        "INSERT INTO voice.tempvoice_lanes(channel_id, guild_id, owner_id, base_name, category_id, initial_owner_id) VALUES (8, 1, {own}, 'eigene lane', 2, {foreign})",
        "INSERT INTO steam.invite_requests(steam_id64, account_id, admin_id, created_at, target_discord_id) VALUES ({steam}, 1, {foreign}, 1, {own})",
        "INSERT INTO coaching.requests(request_uid, discord_user_id, rank, subrank, current_problems, assigned_coach_id, assigned_coach_username, preferred_coach_id, created_at, updated_at)
         VALUES ('fremd-coach', {own}, 'Phantom', 'III', 'eigenes problem', '{foreign}', '{secret}', '{foreign}', now(), now())",
        "INSERT INTO coaching.sessions(id, request_uid, discord_user_id, coach_id, status, created_at)
         VALUES ('eigene-session', 'fremd-coach', {own}, '{foreign}', 'active', now())",
        "INSERT INTO coaching.coach_applications(id, discord_user_id, application_text, reviewed_by) VALUES ('a1', {own}, 'eigene bewerbung', '{foreign}')",
        "INSERT INTO coaching.bans(discord_user_id, banned_at, expires_at, reason) VALUES ({own}, now(), now(), '{secret}')",
        "INSERT INTO coaching.coachees(id, discord_user_id, notes, current_focus) VALUES ('c1', {own}, '{secret}', '{secret}')",
        "INSERT INTO community.team_applications(guild_id, applicant_user_id, applicant_name, kind, answers, status, reviewer_user_id, status_note)
         VALUES (1, {own}, 'eigener name', 'coach', '{}', 'rejected', {foreign}, 'zugestellte notiz')",
        "INSERT INTO scrim.participants(id, discord_id, display_name, rank_source, status, source, created_at, updated_at, notes)
         VALUES (424242, {own}, 'eigener name', 'manual', 'active', 'dashboard', now(), now(), '{secret}')",
        "INSERT INTO scrim.teams(id, name, created_at) VALUES (424201, 'A', now())",
        "INSERT INTO scrim.match_request_batches(id, template, deadline_at, status, created_by_user_id, created_by_display_name)
         VALUES (424201, 'training', now(), 'open', '{foreign}', '{secret}')",
        "INSERT INTO scrim.match_requests(id, batch_id, team_a_id, status, slot_options) VALUES (424201, 424201, 424201, 'open', '[]')",
        "INSERT INTO scrim.match_request_reminders(request_id, team_id, template, target_kind, target_participant_ids, target_discord_user_ids, missing_count,
             approved_by_user_id, approved_by_display_name, status, discord_channel_id, source_message_id)
         VALUES (424201, 424201, 'antwort_fehlt', 'members', ARRAY[990000111], ARRAY[{foreign}]::BIGINT[], 1, '{own}', 'eigener name', 'approved', 2, 3)",
        "INSERT INTO moderation.ai_moderation_cases(case_id, guild_id, channel_id, message_id, user_id, mod_id, mod_deny_reason)
         VALUES ('case-1', 1, 2, 3, {own}, {foreign}, '{secret}')",
        "INSERT INTO bot.ai_decision_ledger(source, subject_user_id, input_summary, decision, reason, payload)
         VALUES ('agent.verbinder', {own}, 'paar=({own},{foreign});daten={secret}', 'yes', 'llm:{secret}',
             '{\"trigger\":\"eigener-trigger\",\"kandidaten\":[{own},{foreign}],\"geplanter_text\":\"{secret}\"}')",
        "INSERT INTO bot.action_outbox(action_type, user_id, guild_id, payload, anchor, idempotency_key)
         VALUES ('lfg_invite', {own}, 1, '{\"requester_id\":{foreign},\"source_message_id\":5}', 'eigener-anker', 'lfg:5:{foreign}'),
                ('lfg_invite', {foreign}, 1, '{\"requester_id\":\"{own}\",\"source_message_id\":6}', 'anker-zwei', 'lfg:6:{foreign}')",
        "INSERT INTO steam.steam_beta_invites(discord_id, steam_id64, status) VALUES ({foreign}, {steam}, 'eigener-status')",
        "INSERT INTO steam.beta_invite_audit(guild_id, discord_id, discord_name, steam_id64, steam_profile, invited_at)
         VALUES (1, {foreign}, '{secret}', {steam}, 'eigenes-profil', now())",
        "INSERT INTO steam.bot_event_log(event_type, decision, discord_id, steam_id, detail) VALUES ('invite', 'eigene-entscheidung', {foreign}, {steam}, '{\"other\":{foreign}}')",
        "INSERT INTO steam.steam_friendship_miss_tracker(steam_id, user_id, last_polled_at, updated_at) VALUES ({steam}, {foreign}, now(), now())",
        "INSERT INTO steam.steam_presence_watchlist(steam_id, note) VALUES ({steam}, '{secret}')",
    ];

    #[tokio::test]
    async fn export_hides_other_members_ids_and_their_text_about_the_requester() {
        let db = test_pool().await.expect("test_pool");
        for sql in SEED {
            run(db.pool(), sql).await;
        }

        let exported = super::super::export_user_data(db.pool(), OWN, 1_700_000_000)
            .await
            .expect("export");
        let tables = exported["tables"].as_object().expect("tables");

        for (name, fields) in FOREIGN_FIELDS {
            let rows: Vec<&Value> = tables
                .iter()
                .filter(|(key, _)| {
                    key.split_once(':').map_or(key.as_str(), |(base, _)| base) == *name
                })
                .filter_map(|(_, rows)| rows.as_array())
                .flatten()
                .collect();
            assert!(!rows.is_empty(), "{name}: keine Zeile im Export");
            for field in *fields {
                let column = match *field {
                    Id(column) | Text(column) | Nested(column) => column,
                    TextUnlessOwner { text, .. } => text,
                    Drop(column) => {
                        assert!(
                            rows.iter().all(|row| row.get(column).is_none()),
                            "{name}.{column}"
                        );
                        continue;
                    }
                    PairAssessment => "source",
                };
                assert!(
                    rows.iter().any(|row| row.get(column).is_some()),
                    "{name}.{column}"
                );
            }
        }

        let journey = tables
            .iter()
            .filter(|(key, _)| key.starts_with("journey_events."))
            .map(|(_, rows)| rows.to_string())
            .collect::<String>();
        assert!(journey.contains(&OWN_STEAM.to_string()), "{journey}");

        let full = exported.to_string();
        for foreign in [
            FOREIGN.to_string(),
            SECRET.to_string(),
            "990000111".to_string(),
        ] {
            let leaks: Vec<&String> = tables
                .iter()
                .filter(|(_, rows)| rows.to_string().contains(&foreign))
                .map(|(key, _)| key)
                .collect();
            assert!(!full.contains(&foreign), "{foreign} in {leaks:?}");
        }
        for own in [
            "eigenes-tag",
            "eigener kommentar",
            "eigener-code",
            "eigene-ref",
            "eigene-aktion",
            "eigene-notiz",
            "eigener name",
            "sichtbarer grund",
            "eigene lane",
            "eigenes problem",
            "eigene-session",
            "eigene bewerbung",
            "zugestellte notiz",
            "eigener-trigger",
            "eigener-anker",
            "anker-zwei",
            "eigener-status",
            "eigenes-profil",
            "eigene-entscheidung",
        ] {
            assert!(full.contains(own), "{own} fehlt: {full}");
        }
    }
}
