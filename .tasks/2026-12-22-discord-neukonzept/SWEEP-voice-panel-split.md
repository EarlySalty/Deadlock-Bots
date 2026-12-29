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
