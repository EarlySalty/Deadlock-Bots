# Integrator sweep, voice panel split branch, gate round 1 of this branch

Scope: all added lines of `git diff origin/main...HEAD -- rust` outside test files. The branch is the voice panel half of the split the Gate-Manager ordered after round 4 of `discord-neukonzept/umbau`. The onboarding half is `discord-neukonzept/onboarding-split` (ALLOW in round 2).

## Failed read or failed write (class of gate round 1)

Rule 1: a failed read (database or Discord) never becomes a default that is stored, written to Discord or shown as a fact. Rule 2: a failed database write is never answered or logged as success, and steps that rely on it do not run.

Pattern: `unwrap_or`, `unwrap_or_else`, `unwrap_or_default`, `.ok()`, `Err(_)`, `if let Ok`, `let Ok(`, `let _ =`, `.is_ok()`, `_ =>` on a Result, and functions returning `()`, `bool` or `Option` that swallow a sqlx or port error. Scope: every production line of every `.rs` file of the branch, unchanged lines included. This replaces the older rows that exempted the region result, the router preset reads, the open panel history and `subrank_from_db`.

Each hit on a Result has its own verdict in `SWEEP-voice-panel-split-members.md`. Counts are pattern hits in the production part of the file after the fix (parsers and in-memory defaults included).

| File | Hits | Fixed | Remaining hits, why exempt |
|---|---|---|---|
| `rank.rs` | 31 | `subrank_from_db`, `set_enabled`, anchor writes and deletes, steam id and presence reads, anchor load return errors; reconcile, enable, disable, refresh and `!rrang` answer honestly | gateway names and readable flags for display, row parsers that skip bad rows, memory removed only after a successful delete, rename at the end of reconcile is fire and forget |
| `status.rs` | 27 | steam id and presence reads return errors, the tick stops | party rows only build an in-memory suffix, watch write failure warns and the next tick retries, parsers |
| `tempvoice/engine.rs` | 51 | `owner_rank_anchor`, `desired_lane_name`, `status_base_name`, mode name, category source, lane creation, owner transfer, claim, base name, template, mode switch, rank gate, lurker on and off, a failed region overwrite on owner change now warns (Discord only, set again on the next owner change) | user limit and nickname are Discord only, gateway cache reads, in-memory lane owner, tag listener filter error proceeds to a path that reads again |
| `tempvoice/engine/reconcile.rs` | 6 | none | timeouts, retried in the next cycle |
| `tempvoice/interface.rs` | 26 | rank gate default, claim, rename not saved, missing-message detection | in-memory pending gate, owner checks, user input parsers, schema warn, fire and forget cleanup |
| `tempvoice/interface/lane_clicks.rs` | 1 | rename not saved | click outside a panel has no fixed lane |
| `tempvoice/lane_panel.rs`, `lane_panel/service.rs`, `lane_panel/my_lane.rs` | 5 | a failed message id write is not remembered as done, the post reports failure | gateway names, claim check without database, a failed remove heals on the next restore |
| `tempvoice/store.rs`, `logic.rs`, `mod.rs`, `voice_surfaces.rs`, `lib.rs` | 10 | none | parsers, missing row defaults after the read error was returned |
| `glue.rs` | 31 | voice status base name skips the rename on failure | member lookup failure means no connect (restrictive, nothing stored), gateway cache reads, DM feedback classification, parsers |
| `router.rs` | 17 | preset read failure creates no lane and logs, panel id writes return errors | payload format, voice move is fire and forget, intro DM skips on error |
| `router/open_panel.rs` | 3 | store failure reported, history read failure in the warnings, a missing message is detected by `HTTP 404:` or `Unknown Message` in the error text | a stored id that is no number counts as none |
| `lfg_panel.rs` | 16 | panel id write and delete return errors, a missing message or channel is detected by `HTTP 404:` or `Unknown Channel`, dead lane close warns | parsers, generic failure reply, throttle read, close post is retried by reconcile |
| `tracker.rs` | 16 | an opt-out read error no longer counts as not opted out, default config write warns, no feedback without a saved session or readable history | JSON parsing |
| `dl-community/src/tags.rs` | 14 | `active_mod_tags` returns errors, cleanup warns, the tag service reports whether it is loaded | in-memory cache and validators |
| `dl-community/src/tags_ui.rs` | 6 | save, list, reset and remove answer with an error sentence | validator checks |
| `dl-bot/src/main.rs` | 45 | none | environment parsing, startup steps that warn and are retried, a missing `voice_lane_panel_enabled` means off |
| `dl-bot/src/serversync.rs` | 53 | two KV reads of the legacy cleanup return errors | error message texts, parsers, in-memory data, onboarding error branches, a failed forum metadata write already deletes the thread and returns an error |
| `dl-bot/src/serversync/voice_ux_publish.rs`, `supporter/roles.rs` | 5 | none | in-memory maps, a timeout counts as error |
| `dl-core/src/runtime_config.rs` | 14 | none | configuration parsing |

Low findings of round 1: when the first tag load fails, lanes are rechecked after the late load (`main.rs`, `recheck_tag_filters`); a successful first load behaves as on main, missing Discord messages are detected by `HTTP 404:` or `Unknown Message` instead of any `404` in the text, two open panel tests use the mock switches, the category source keeps `source_staging_id`.

Deleted messages on the serenity path (`interface.rs` `edit_rich` through `adapter.rest`): `serenity::Error` renders an HTTP error as the Discord message text (serenity 0.12.5 `src/http/error.rs`, `Display for HttpError`), so a deleted message reads `Unknown Message`; the raw request paths format `HTTP 404:`. Both are matched.

Behaviour changes: while the database is unreachable no temporary lane is created (before: a lane with default values); the router entry does nothing if the preset is unreadable.

New German texts:

- „❌ Das konnte gerade nicht gespeichert werden. Versuch es bitte gleich nochmal.“
- „⚠️ Aktiviert: **{name}**. Rechte und Name konnten noch nicht aktualisiert werden, der nächste Voice-Wechsel holt das nach.“
- „⚠️ Deaktiviert: **{name}**. Der alte Anker konnte noch nicht entfernt werden, bitte später `!rrang aktualisieren` ausführen.“
- „❌ Kanal **{name}** konnte gerade nicht aktualisiert werden. Versuch es bitte gleich nochmal.“
- „⚠️ Die Kanal-Anker sind gerade nicht lesbar. Versuch es bitte gleich nochmal.“
- „Gerade nicht lesbar“, „Anker: gerade nicht lesbar“
- „Der Modus konnte gerade nicht gewechselt werden. Versuch es bitte gleich nochmal.“
- „Dein Lurker-Status konnte gerade nicht beendet werden. Versuch es bitte gleich nochmal.“
- „Der Name wird geändert, konnte aber nicht gespeichert werden. Versuch es bitte gleich nochmal.“
- „Deine Tags sind gerade nicht lesbar. Versuch es bitte gleich nochmal.“
- „Die Mod-Tags von <@{target}> sind gerade nicht lesbar. Versuch es bitte gleich nochmal.“

## Edge values of new fields

| Field | Values | Readers |
|---|---|---|
| `voice_lane_panel_enabled` | missing, false, true | missing equals false in `main.rs`; settings catalog names the default; serversync, router and lane panels all ask `voice_surfaces.rs` |
| `tv_lane:{channel}:{action}` | no number, 0, unknown action, lane gone | `parse_lane_action` rejects the first two; unknown action and missing lane answer with a sentence |
| panel message ids in the KV store | missing, no number, deleted message | missing or no number: search in the history; deleted: next candidate or a new post |

## Left open, outside the files of this branch

`feedback.rs` privacy purge; twins from the gate backlog: `dl-voice/src/nudge.rs:130`, `dl-voice/src/stats.rs:368`.

## Integrator sweep before gate round 2 (2026-12-29)

Own pattern run over every changed production file: `let _ =`, `.ok()`, `if let Ok(`, `let Ok(`, `unwrap_or_default()`, `unwrap_or_else(|_`, `Err(_)`, `.is_ok()`, `.unwrap_or(<default>)`, kept only where the statement awaits a store, pool, KV or Discord port. 41 hits in `glue.rs`, `lfg_panel.rs`, `rank.rs`, `router.rs`, `open_panel.rs`, `status.rs`, `engine.rs`, `interface.rs`, `service.rs`, `tracker.rs`; `main.rs`, `serversync*` and `runtime_config.rs` were read as a diff.

| Members | Verdict |
|---|---|
| `engine.rs` `cleanup_lurker_on_leave` | fixed: the role is removed first, a failure keeps the stored lurker row, so the role is not left behind without a record |
| `panel_payload_format` in `router.rs` and `lfg_panel.rs` | exempt: only printed in the apply output, no decision reads it |
| `lfg_panel.rs` `lane_owner_and_mode` (2) | exempt: a read error answers with the failure sentence |
| `lfg_panel.rs` last edit time | exempt: throttle only, a failed read edits at once |
| `rank.rs` rename and overwrites at the end of the reconcile | exempt: Discord only, the next voice event reconciles again |
| `engine.rs` nickname, user limit, renames (12) | exempt: Discord only, nothing is stored or answered from them; renames go through the rename queue |
| `engine.rs` tag filter disconnect | exempt: the deny stays set, the next join checks again |
| `category_id.unwrap_or(0)`, `lane_owner(...).unwrap_or(0)`, KV number parsers | exempt: in-memory or stored value without a number, the read error was returned before |
| reply and log sends (3) | exempt: fire and forget messages |
| `glue.rs` member and DM lookups | exempt: failure is the restrictive branch |

## Round 2 (after gate round 2, 2026-12-29)

Gate round 2 blocked on the calls Round 1 had exempted as "Discord only" or "fire and forget". New rule: such an exemption only holds when no reply, saved state or panel claims the effect.

### Class 1: success claimed without effect

Pattern: every ignored or only logged Result of a port, Discord or database call, every early `Ok(())`, `None` or `true` that means "nothing done", every caller that only logs an error text it got back. All changed production files of the branch.

Count: 16 rows, 9 fixed, 7 exempt or checked. Call sites per line: `SWEEP-voice-panel-split-members.md`, section "Round 2".

| Member | Verdict |
|---|---|
| `engine.rs` `claim_owner` | fixed: returns whether an owner was set, loads an unknown lane first |
| `engine.rs` `switch_lane_mode` (category, store, limit, name, rename) | fixed: returns `ModeSwitch` (`#[must_use]`), partial failures are named |
| `engine.rs` `toggle_lurker`, `end_lurker` (role, row, seat, nickname) | fixed: a failed step is undone or answered |
| `engine.rs` `apply_tag_filter`, `set_tag_block`, `save_tag_filter` | fixed: partial result reaches the reply |
| `interface.rs` preset and mode choice (lane creation, switch, saving) | fixed: saved default and applied lane are answered separately |
| `router.rs` DM "done", own lane and `router_mode_` | fixed: no "already in your lane" after a failed switch, retry buttons stay |
| `rank.rs` `enable`, `disable`, `force`, empty channel reset, queued rename | fixed: partial result answered, pending rename and anchor kept for a retry |
| `status.rs` party reads | fixed: a failed read leaves the status unchanged |
| `lfg_panel.rs` post edits | fixed: a failed edit forgets the render hash, the next run edits again |
| `switch_lane_mode` for a lane the engine does not know (moderator) | exempt: channel effects happen, nothing else is claimed |
| background callers of `create_router_lane` | exempt: no reply |
| `smart_route` with `Ok(None)` (member already left the router, creation already running) | fixed: counts as not routed, the reply no longer promises a lane |
| `ensure_default_mode_if_missing` false | exempt: only omits a hint |
| `refresh_name`, claim name rename | exempt: no reply names the channel name, failure is logged |
| `apply_owner_settings`, owner bans | exempt: background, logged, bans have a bounded retry |
| `glue.rs` `send_log`, `delete_feedback_prompt`; `tags.rs` events; status `write!`; rank sender | exempt: no reply claims them |
| `router/open_panel.rs`, `serversync/voice_ux_publish.rs`, `dl-bot/main.rs` | checked: errors propagated or retried |

### Class 2: cleanup blocked by a target that is gone

Pattern: every cleanup Round 1 made stop on errors.

Count: 4 functions, 4 fixed.

| Member | Verdict |
|---|---|
| `glue.rs` `remove_role`, `apply_overwrites` | fixed: HTTP 404 counts as done |
| `engine.rs` `cleanup_lurker_on_leave`, `release_lurker_seat` | fixed: missing channel counts as done, the seat is lowered exactly once, only after it was raised |

### Class 3: unconfirmed outward write

Pattern: every remembered "last shown" value.

Count: 3 values, 2 fixed, 1 exempt.

| Member | Verdict |
|---|---|
| `lane_panel/service.rs` `tracked.shown` | fixed: cleared after a failed edit |
| `lfg_panel.rs` `last_render_hash` | fixed, see class 1 |
| `status.rs` status text | exempt: `apply` keeps no last rename value |

### Lows

`tags.rs` `rehydrate` holds the cache lock across both reads (readers wait during the load). `status.rs` party reads: see class 1.

### New German texts

- „Deinen Nicknamen konnte ich nicht ändern.“ / „Deinen Nicknamen konnte ich nicht zurücksetzen.“
- „Dein Lurker-Status konnte gerade nicht beendet werden. Versuch es bitte gleich nochmal.“
- „Der Modus konnte gerade nicht gewechselt werden. Versuch es bitte gleich nochmal.“
- „Deine Lane ist schon verschoben, aber der Modus wurde nicht gespeichert. Versuch es bitte gleich nochmal.“
- „Der Modus ist umgestellt, Limit und Name wurden aber nicht übernommen. Versuch es bitte gleich nochmal.“ (also only limit, only name)
- „Der Modus ist umgestellt, aber Name und Limit wurden nicht vollständig übernommen. Versuch es bitte gleich nochmal.“
- „Deine Lane konnte aber gerade nicht erstellt werden. Versuch es bitte gleich nochmal.“
- „Deine Lane hat den neuen Modus, aber deine Voreinstellung konnte nicht gespeichert werden. Versuch es bitte gleich nochmal.“
- „Die Lane war gerade nicht geladen, du bist noch nicht Owner. Versuch es bitte gleich nochmal.“
- „Dein Standard ist gespeichert. {Grund}“
- „Modus **{mode}** gespeichert, ich konnte dich aber gerade nicht in eine Lane bringen. Wähl den Modus bitte gleich nochmal.“
- „{Bestätigung} Bei einigen in der Lane konnte ich das gerade nicht übernehmen. Wähl es bitte gleich nochmal aus.“
- „⚠️ Aktiviert: **{name}**. Rechte oder Name wurden nicht vollständig übernommen, der nächste Voice-Wechsel holt das nach.“
- „⚠️ Deaktiviert: **{name}**. Die Rang-Rechte konnten noch nicht entfernt werden. Zum Wiederholen erst `!rrang toggle ein` und danach `!rrang toggle aus` ausführen.“
- „⚠️ Kanal **{name}** ist nur teilweise aktualisiert, Rechte oder Name wurden nicht übernommen. Versuch es bitte gleich nochmal.“
- „❌ Kanal **{name}** konnte gerade nicht aktualisiert werden. Versuch es bitte gleich nochmal.“

### Behaviour changes

- A lurker whose extra seat cannot be set is not made lurker.
- A kept lurker row is retried on the member's next toggle or leave, not periodically.
- A rank anchor kept in an empty channel and a pending rank rename are retried on the next voice event or startup.
- `set_limit` and rename results of a mode switch reach the user. A rename that the rename queue accepted counts as done.
- A rank rename skipped by the 60 s cooldown is kept and applied on a later voice event (before, it was lost). While the last attempt failed, `!rrang` answers that the channel is only partly updated.
- A deleted LFG thread (404) keeps the stored render hash, so an unchanged post is not edited again.

### Not changed

- The footer „Gespeichert. Sitzt du gerade in deiner Lane, läuft sie ab sofort so.“ also shows after saves that never touch the current lane (same on `origin/main`).
- Lurker plus or minus one combined with a mode switch that resets the limit (same on `origin/main`).
- The 404 mapping has no unit test of its own.
- If the seat raise fails and deleting the new lurker row fails too, the row stays and the next lurker end lowers a seat that was never raised. The same holds if lowering fails and restoring the row fails.

## Integrator twin sweep before gate round 3 (2026-12-29)

Run over the whole branch diff after merging `origin/main` (`02e3d3561`), not only the fix commits. Pattern: added lines with `let _ =`, `.ok()`, `unwrap_or`, `unwrap_or_default`, `if let Err`, `Err(_)`, early `return Ok(())`, `is_err()`.

Count: 74 hits, 13 of them in tests. Each production hit read in context.

| Group | Members | Verdict |
|---|---|---|
| Parsing of stored ids | `serversync.rs` 1177, `lfg_panel.rs` 921, `open_panel.rs` 93, `lane_panel.rs` 58 | exempt: the read error is returned, only an unusable stored value counts as absent |
| Unreadable history | `open_panel.rs` 120, 147 | exempt: the error is a warning in the output and `publish_open_panel` refuses to post without history |
| Real defaults | `main.rs` 838, `rank.rs` 354, 406, 927, `tracker.rs` 305, `engine.rs` 738, 881, 1815, `service.rs` 462, `voice_surfaces.rs` 43, `router.rs` 2194, `lane_clicks.rs` 22 | exempt: missing row or label after a successful read |
| Unreadable setting shown to a moderator | `rank.rs` 1224 | exempt: answered as "Gerade nicht lesbar" |
| Channel send to the own task | `engine.rs` 469, 474 | exempt: the periodic sync picks up a lost lane |
| Owner transfer on leave | `engine.rs` 1024 | exempt: failure leaves store and memory unchanged |
| Early `Ok(())` in owner bans | `engine.rs` 2685, 2688, 2698, 2719 | exempt: owner changed or nothing to write |
| Early `Ok(())` in the lurker seat | `engine.rs` 2241, 2244, 2247 | exempt: another path removed the row, the channel is gone or has no limit |
| Interface record of a lane panel | `service.rs` 305, 374 | exempt: kept as unconfirmed and retried, or read again on start |
| LFG close on a dead lane | `lfg_panel.rs` 2914 | exempt: the reply says the lane is gone, which is true |
| All other `if let Err` | see `SWEEP-voice-panel-split-members.md`, section "Round 2" | as listed there |

Class 2 (cleanup blocked by a gone target): 4 functions, no further member found. Class 3 (remembered outward value without confirmation): `tracked.shown`, `last_render_hash`, `last_rename` with `rename_pending`; no further member found.

### Success-shaped returns

Pattern over the branch diff: `Ok(_) =>`, `Ok(None)`, `=> true`, `return true`, `.is_ok()`. 32 hits. The earlier patterns only looked for swallowed errors, so a helper that answers success for "nothing happened" was invisible to them. One member was open, `smart_route` (`router.rs`), fixed with a test. All other callers of the lane creation helpers already handle `Ok(None)` separately (`interface.rs` as untouched, `router.rs` recovery and auto move as skipped).
