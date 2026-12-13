# Gate round 1 response

Classification: one untested path, two findings contradicted by the explicit requested behavior.

## Finding 1: full derivation moved streamer updates into Medien

Cause: `DOCUMENTED_STRUCTURE_MOVES` still mapped `streamer-updates` to `CATEGORY_MEDIEN`. Structure moves run before category permission rules, so the isolated `apply_streamer` test never exercised the production sequence.

Fix: the move target is now `CATEGORY_STREAMER`. The supporter permission contract calls `derive_desired_model`, includes a Medien category so the old move would have executed, and checks the final updates parent plus the exact public deny bits and each of the four reader roles. The existing structure-move fixture now includes the Streamer category and expects the private read-only updates overwrite.

Edge behavior: decorated and plain `streamer-updates` names share the existing `channel_matches` normalization. Missing channels cause no insertion. A missing target category follows the existing documented-move warning path; this task's live Streamer category exists.

## Finding 2: global Twitch button is the requested integration

The owner explicitly required card 3 to contain `Twitch verknüpfen`, wired directly to `TWITCH_LINK_OPEN_CUSTOM_ID` (`twitch_link_panel:open`), handled by the existing global `serversync::twitch_link` flow. The owner explicitly rejected routing this button through the legacy supporter-specific P3 connector.

`support_publish.rs` uses that exact global custom ID. `twitch_link.rs` registers the same ID, and the existing global link flow stores the shared Twitch account connection. The old `support:twitch` route remains available to its existing callers but is intentionally not the panel target. Replacing the global button with the old connector would violate the accepted integration.

## Finding 3: approved copy and live role-grant readiness

The owner explicitly approved the exact three-card German copy, including the role benefits and Twitch-Abo paragraph, and confirmed that this copy must remain. The live configuration at `/home/nathanael/.config/deadlock-bots/bot.toml:45` has `supporter_role_grant_apply = true`; the owner confirmed that setting again after this gate report.

The approved panel describes the product benefits. `SupportPanelOptions::twitch` represents the optional legacy supporter connector configuration, not the availability of the global Twitch link handler. Hiding the approved Twitch paragraph or global button based on that legacy connector flag would restore a behavior the owner explicitly replaced. Tests deliberately preserve the approved copy and global button across those rendering options.

The separate Twitch supporter P3 rollout remains a follow-up in `Deadlock-Twitch-Bot` on `feat/supporter-p3-20261111`. This response makes no claim that its external entitlement backend was verified by this Rust package review.

## Twin sweep

Pattern: `streamer-updates` in `rules.rs` and in the full branch diff. Six occurrences remain in `rules.rs`:

- One structure-move target: fixed to `CATEGORY_STREAMER`.
- One documented rename: exempt, it only preserves the decorated name.
- One Streamer child matcher: retained and exercised through full derivation.
- One supporter permission fixture channel: retained with a competing Medien category present.
- One existing structure fixture channel: retained and moved into Streamer.
- One existing name assertion: retained alongside corrected parent and permission assertions.

Patterns: `TWITCH_LINK_OPEN_CUSTOM_ID`, `perks: SupportBlock`, and `Twitch-Abo` in the panel source and branch diff. The production ID reference uses the mandated global handler. The production perks block and payment paragraph retain the exact approved copy. Remaining occurrences are type declarations or test assertions for those decisions. No panel behavior change was made for findings 2 or 3.

Verification: package check, strict clippy with `-D warnings`, package `cargo fmt --check`, and all 45 dl-server-as-code library tests pass under Rust 1.97.1. Logs are `/tmp/supporter-fixer-check.log`, `/tmp/supporter-fixer-clippy.log` and `/tmp/supporter-fixer-tests.log`. The integrator performs its own final twin sweep before rerunning the gate.

Integrator sweep: reviewed the complete `git diff origin/main` after the fixer finished. All six `streamer-updates` occurrences in rules.rs match the classification above. The only structure target is CATEGORY_STREAMER, and the permission contract now runs the full derivation with both competing categories. The panel still uses the mandated global custom ID; SUPPORT_BUTTON_TWITCH remains for legacy callers. Shared role IDs now have one definition. The legacy connector setup log no longer claims the global button is hidden. No production timeout introduced by this branch uses an inline Duration literal.

Verification: fresh fixer completed check, strict clippy, formatting and all 45 server-as-code library tests successfully. Previous integration checks passed 67 supporter tests, 148 Discord/server-as-code checks, and the targeted privacy erasure DB test. The final strict integration clippy pass completed with `-D warnings`.
