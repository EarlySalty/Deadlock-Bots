# Area A (bot) proof

Branch `feat/coaching-umbau`. Test command (from `rust/`):
`test-db-run deadlock_test -- cargo-slot test -p dl-community --features testing coaching -- --include-ignored` (136 passed with filter `coach` after gate round 1).
Paths: pg tests in `rust/crates/dl-community/src/coaching_requests/pg_tests/` (flow, deadline, followup, launch), unit tests in
`rust/crates/dl-community/src/coaching_rework/`. Live Discord proofs only with the owner allowlist (`coaching_recipient_allowlist`).

| AC | How proven | Where |
|---|---|---|
| 1 | one card in 🎓coaching-anfragen, none in 💬coaching-chat, stored location; retry posts nothing twice; two processes post once | flow_tests: `neue_anfrage_postet_genau_eine_karte_im_anfragen_kanal`, `erneuter_lauf_der_anlage_sendet_keine_zweite_karte_und_keine_zweite_dm`, `karte_wird_auch_ueber_zwei_prozesse_nur_einmal_gepostet` |
| 2, 9 | Discord permissions, not code; diff in RECHTE.md | approval point of the main orchestrator |
| 3, 4 | matching rules; DMs with reason and both buttons | matching: `nine_empty_profiles_all_get_it_and_vacation_coach_gets_nothing`, `filled_profiles_only_matching_plus_empty`; flow_tests: `vorschlaege_gehen_an_passende_coaches_und_fallen_bei_zu_dms_auf_coach_chat` |
| 5 | atomic claim, second click gets „bereits vergeben“ | flow_tests: `parallele_claims_im_neuen_ablauf_lassen_nur_einen_gewinnen`; coaching_requests.rs: `parallele_claims_lassen_nur_einen_coach_gewinnen` |
| 6, 7 | Closed DM leads to coach-chat mention; coach-duty intent bypasses opt-out | flow_tests: `vorschlaege_gehen_an_passende_coaches_und_fallen_bei_zu_dms_auf_coach_chat`; dl-discord dm_gate `DmIntent::CoachingDuty` (`only_proactive_dms_are_gated`); opt-out confirmation text stays as on origin/main by owner decision; decided product rule (owner, 2026-12-02, verbatim: "Ja das ist egal das ist Staff die haben da kein opt out recht in dem Moment."): coach-duty DMs are staff duty, the opt-out does not apply to them and no notice is sent; the Coach-Hilfe page states that coaching DMs still arrive with bot DMs off (Website main 658f9ea, `dl-coaching/src/content/coachHilfe.ts:35`, https://deutsche-deadlock-community.de/coaching/coach/hilfe) |
| 8 | card deleted, public thread with panel and both mentions; claim and Keine Zeit from DM | flow_tests: `claim_loescht_die_karte_und_oeffnet_thread_mit_panel`, `claim_und_keine_zeit_funktionieren_aus_der_dm` |
| 10 | Keine Zeit name on the card, per request | coaching_requests.rs: `keine_zeit_bleibt_auf_der_karte_und_blockiert_den_claim_nicht`, `opt_out_verschwindet_mit_der_anfrage_und_klebt_nicht_an_der_naechsten_id` |
| 11 | Freigeben: card back, opt-out, cycle, thread reused, deadlines restart | flow_tests: `freigeben_nach_claim_bringt_die_karte_zurueck_und_nutzt_den_thread_weiter`; deadline_tests: `freigabe_startet_die_fristen_neu`, `erneute_annahme_nach_freigabe_setzt_den_tag_dreissig_anker_neu`; cycle: `transitions_follow_claim_release_and_no_time_toggle` |
| 12 | day 7 assignment, next after Keine Zeit and 24 h, owner, then nothing | deadline_tests: `zuweisung_ab_tag_sieben_naechster_nach_keine_zeit_und_24h_dann_owner_dann_nichts`, `keine_zeit_bei_weitergabe_fragt_den_naechsten_und_am_ende_den_owner`; assignment unit tests |
| 13 | open request at day 60: no close, no message | deadline_tests: `offene_anfrage_an_tag_sechzig_wird_nicht_geschlossen_und_bekommt_keine_nachricht`; deadlines: `open_request_never_closes_even_at_day_sixty` |
| 14 | day 14 reminder, day 21 handoff, day 30 silent close from first claim; legacy anchor = launch; cleanup survives restart | deadline_tests: `erinnerung_tag_14_weitergabe_tag_21_und_stilles_schliessen_tag_30_ab_erster_annahme`, `weitergabe_ohne_zugestelltes_angebot_bleibt_offen_bis_zur_zustellung`, `aufraeumen_nach_stillem_schliessen_ueberlebt_einen_neustart`; deadlines: `legacy_claims_count_from_launch_time` |
| 15 | 5 minutes apart keeps running, 10 minutes completes (ManualClock) | flow_tests: `voice_abschluss_erst_nach_zehn_minuten_trennung_mit_thread_link_vor_dem_schliessen` |
| 16 | thread locked and archived, link posted before lock | same test as 15; `abbrechen_schliesst_den_thread_mit_no_show` |
| 17 | coach takeaway DM (mention on Closed), player DM and thread link; one reminder after 3 days | flow_tests: `takeaway_link_geht_bei_geschlossener_dm_in_den_coach_chat`; followup_tests: `takeaway_reminder_is_sent_once_after_three_days_without_shared_note` |
| 18 | wish coach own DM, request open for all | matching: `wish_coach_gets_exactly_one_wish_entry`; flow_tests suggestion test |
| 8, 11, 17 (retry) | every side effect sets its marker only after it succeeded and the tick retries: role grant, card repost, card delete after claim, completion DMs and dashboard link before the thread lock | flow_tests: `failed_role_grant_on_new_request_is_retried_by_the_tick`, `failed_card_post_on_new_request_is_retried_by_the_tick`, `failed_card_delete_after_claim_is_retried_by_the_tick`, `failed_completion_dm_keeps_the_thread_open_until_the_tick_delivers_it` |
| 19 | welcome once, only from a live role gain (`on_coach_role_gained`); the tick only inserts missing onboarding rows silently as handled and never sends a welcome or reminder, so erased or missed pre-launch holders stay quiet; mention on opt-out, one reminder after 7 days, nothing before launch; a failed live welcome is not resent; runtime onboarding armed by `coach_onboarding_seed`, so it works without `welcome_existing_coaches` | followup_tests: `onboarding_does_nothing_before_the_launch_step`, `new_coach_gets_one_welcome_and_one_reminder_after_seven_days_and_silent_holders_none`, `welcome_on_opt_out_mentions_in_coach_chat_once`, `failed_welcome_is_not_resent_by_the_tick`, `erased_pre_launch_holder_gets_no_dm_from_the_tick`; launch_tests: `pre_launch_role_holders_are_never_welcomed_but_later_gains_are`, `launch_without_welcome_steps_welcomes_only_later_role_gains`, `onboarding_seed_fails_closed_without_a_member_list` |
| 24 (DM) | pre-check numbers in the suggestion DM only when available | texts: `suggestion_dm_names_reason_details_precheck_and_card_link` |
| 29 (bot) | no admin host in bot texts and links | texts: `texts_avoid_dashes_and_admin_host` |
| 30 | shadow touches nothing; execute migrates cards, threads, role, old cards, closes 76 | launch_tests: `launch_shadow_lists_the_plan_and_changes_nothing`, `launch_execute_twice_equals_execute_once`, `role_back_stays_incomplete_while_a_role_call_fails`, `hanging_request_with_unknown_coach_is_a_reported_skip_and_does_not_block_role_back` |
| 31 | execute twice equals once: one card, one thread, one collected DM per coach | launch_tests: `launch_execute_twice_equals_execute_once`, `failed_collected_dm_stays_open_until_the_rerun_delivers_it`, `collected_dm_reaches_a_coach_who_opted_out_of_regular_dms` |
| 32 | texts only from `texts.rs`, sent only by explicit `--execute --step`; welcome DM and legacy thread message approved 2026-12-01, collected DM and FAQ pin dropped | texts: `launch_texts_fill_every_placeholder`; LAUNCH-TEXTE.md |
| 33 | rollback rehearsal | see section below |

Launch CLI: `dl-bot coaching-launch` (shadow, default) or `dl-bot coaching-launch --execute --step <name>`, steps in order
close_76, legacy_cards, legacy_threads, role_back, delete_old_cards, coach_onboarding_seed, collected_dm, welcome_existing_coaches.
At launch collected_dm and welcome_existing_coaches are not run (owner decision 2026-12-01). Exit 0 done, 2 incomplete
(rerun), 64 bad arguments including an unknown step name. Rollback manual steps: delete new cards in 🎓coaching-anfragen, open cards reposted in 💬coaching-chat.

## AC 33 rollback rehearsal

Done on a throwaway DB (detached worktree of origin/main plus the three new migrations): the old coaching suite passes 49/49 on the
new schema, plus one rehearsal pg test (50/50); `cargo-slot check -p dl-bot` on origin/main is green. The old bot does not repost open
cards by itself; the proven procedure (delete new cards, one SQL reset so the old 60 s website notification reposts each open row into
💬coaching-chat, check query, permissions back) and the gaps are in `ROLLBACK.md`. No code change on the branch was needed.
