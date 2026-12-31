# Sweep over the review findings

## 1. A feature of one wave 2 package is started from the wiring file of another

Pattern: a function in `wiring/*.rs` calls a crate or module whose owner in SPEC section 7 is not the owner of that wiring file.
Search: every production item in `wiring/` with all its `dl_*` and `crate::` paths (imports resolved), compared with the owner table. `wiring/mod.rs` and `main.rs` belong to P21, who merges what others order, so they are neutral.

| Member | Owner of the module | Owner of the file | State |
|---|---|---|---|
| clip studio start, was in `modules.rs` `mount_broker_routes()` | P22 | P10 | fixed: `start_clip_studio()` in `wiring/mod.rs`, called right after `modules::mount_lagebild_routes()`; block 55 is now two blocks, `lagebild_routes` and `clip_studio` |
| `voice_change_hint` in `brain/mod.rs` | P8 by path | P13 | no conflict: home only, no key per server |
| `build_publisher` in `modules.rs` | none | P10 | no conflict: home only |
| `onboardglue::MAIN_GUILD_ID` in `activity.rs`, `community.rs`, `brain/mod.rs` | P8 | P7, P8, P13 | no conflict: a constant that P4 moves to `GuildScope` before wave 2 |
| types and ports of another area as a parameter, field or helper (`ConciergeStore` in `voice.rs`, `TagService` in `moderation.rs`, `SteamBotClient` in `community.rs` and others) | several | several | no conflict: a type, port or client is used, no feature of the other package is started there |
| AI slots (`dl_ai`) in all area files | P12 | several | no conflict: each area asks for its own slot |

## 2. Visibility wider than needed

Pattern: a `pub`, `pub(crate)`, `pub(super)` or `pub(in crate::wiring)` item, field, tuple field or method without a user outside its file.
Search: all 321 named ones in `wiring/` by name in every other file of dl-bot, tuple fields separately.

| Member | State |
|---|---|
| tuple field of `ReadinessReset` in `mod.rs` | fixed: private as before, exception removed from `adjust.py` |
| group structs of the split (`CommunityServices`, `VoiceState`, `LfgChannels`, `LaneRouting`, `VoiceNudgeService`, `ModerationSetup`, `GatewaySetup`, `GatewayClients`, `Coaching`, `BrainResponders`) | needed: type of a `pub(crate)` function that `main()` calls |
| `BrainTurn`, `BrainConversation` | needed: type of a field that `brain/` reads |
| the `pub` items of the old `modglue.rs` (`ModGlue`, `ReviewHandler`, `register_aimod`, `SurveyGlue` and others) | unchanged: they were `pub` before |
