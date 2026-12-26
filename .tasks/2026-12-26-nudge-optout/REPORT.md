# Report

## Cause layers

1. Mechanism: `dl-voice/src/nudge.rs` had its own privacy query ending in `.ok().flatten().unwrap_or(false)`, so a read error meant "not opted out": `handle_event` fired `voice_return`, `send_nudge_inner` went on. `refresh_existing_state` edited stored DMs with no privacy check at all.
2. Why possible: each module carried its own reader although `dl_community::privacy::is_opted_out` (fail closed) exists. Edits go straight over HTTP; the central DM gate only covers new DMs. Privacy was checked when an event arrived, not where data is written or a DM is edited.
3. Why unnoticed: tests covered only the readable opt-out case; the read error was not logged.
4. Same pattern: `dl-activity/src/text_stats.rs` (wired in `bin/dl-bot/src/main.rs`; fail-open reader and a writer without any recheck) and `dl-voice/src/tracker.rs` `co_player_ids` (owner is rechecked under lock, co players were not).
