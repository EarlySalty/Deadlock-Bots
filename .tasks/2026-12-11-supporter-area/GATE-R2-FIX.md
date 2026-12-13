# Gate round 2 response

The owner clarified both conditional modes after the round-2 BLOCK. These decisions supersede the unconditional panel interpretation in GATE-R1-FIX.md.

## Domain rules and classification

- Finding 2, `spec`: Twitch subscription mode and global account linking are separate capabilities. With `options.twitch = true`, card 3 renders the approved automatic Twitch-Abo line and routes its button to the existing `support:twitch` subscription connector. With `options.twitch = false`, card 3 keeps the global `twitch_link_panel:open` button and explicitly says that the team currently handles benefit activation until automatic checking is enabled.
- Finding 3, `spec`: role benefits require `options.role_grant = true`. Disabled/default mode hides the perks block. Enabled live mode preserves the exact approved perks text.
- Both Twitch lines appear after Server-Boost and before the paragraph about non-monetary help. The remaining approved copy, hero and gold accent are unchanged.
- The global linking reply names Partner-Streams, Deadlock Wrapped and future supporter features, and explicitly states that this flow does not yet perform automatic subscription checks.

## Edges and readers

Both mode switches are booleans. Tests exercise all four combinations, require four card-3 buttons in either Twitch mode, and verify that the mode chooses both the correct copy and custom ID. Missing optional legacy connector configuration produces the global/manual mode. Configured Twitch text retains optional `{kanaele}` substitution when that placeholder is present; its absence is valid because the new approved automatic line deliberately names no channels. Unknown placeholders still warn and the service refresh fixture tests that guard.

## Twin sweep

Patterns: `SUPPORT_PERKS`, `options.role_grant`, `SUPPORT_TWITCH`, `options.twitch`, `TWITCH_LINK_OPEN_CUSTOM_ID`, `SUPPORT_BUTTON_TWITCH`, `Twitch-Knopf`, and the corresponding test assertions across the branch diff.

Production members: perks visibility is gated once in SupportBlocks; Twitch automatic visibility is selected once in SupportBlocks; render_pay_text selects the manual line only when subscription mode is off; pay_message selects one of the two existing custom IDs from that same mode. Both routes remain registered by their existing owners. The existing supporter setup log already describes the unavailable legacy connector accurately. No stale hidden-global-button claim remains.

Tests cover the default manual/global path, enabled automatic/supporter path, all role/Twitch combinations, exact payment paragraph order, channel-name exclusion, placeholder warnings, role-driven funding refresh edits, and the global reply scope.

## Verification

Scoped check, strict clippy and formatting pass. The supporter suite passes all 67 tests, and the global Twitch-link suite passes all 8 tests. Logs: `/tmp/supporter-r2-check.log`, `/tmp/supporter-r2-clippy.log`, `/tmp/supporter-r2-tests.log` and `/tmp/supporter-r2-twitch-tests.log`.

Integrator sweep: reviewed the complete conditional rendering diff. Perks visibility, automatic Twitch text and Twitch button routing use the corresponding mode flags. Both existing handlers remain registered. The manual line and updated global reply disclose the current activation process; neither claims automatic checking. The paragraph order, four-button row, placeholder handling, service refresh and snapshot are covered by the passing tests. No added German text contains U+2014.
