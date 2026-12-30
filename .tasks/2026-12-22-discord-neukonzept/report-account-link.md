# Package 3b: detail report

## Changed

| Place | Change |
|---|---|
| `assets/rang_guide_texts.toml`, `rang_guide_publish.rs` | One card "Account verknüpfen"; buttons account_link, unlink, twitch_link (custom ids unchanged) |
| `assets/faq_texts.toml`, `faq_publish.rs` | Linking, rank and invite answers corrected; no access-to-Ranked promise; banner inside the card |
| `support_publish.rs` | One message instead of three |
| `serversync.rs` | support, faq, rang-guide apply edit the existing message, never delete, report surplus; publishability check |
| `serversync.rs` `support_funding_refresh` | Cause fixed: unpublished text or banner no longer stops the amount; only the amount block is patched, published media is re-uploaded |
| `publish_check.rs` | Shared content and channel-visibility check |
| `coaching_requests.rs` | Embed replaced by one Components V2 card, same edit of the existing message |
| `dl-bridges/src/steam.rs` | Panel keeps only "Account verknüpfen" and "Verknüpfung entfernen"; command descriptions |
| `dl-dashboard/src/web.rs`, `nudge.rs`, `concierge_community.rs` | Wording |
| `lfg_panel.rs` | Dead `ranked_allowed` check and its two texts removed |
| forum 1522769149208821881 | Replaced by 1376335502919335936 in `regelwerk_texts.toml`, `regelwerk_publish.rs`, `paten_leitfaden.toml`, `router.rs` (link only); unused const in `concierge.rs` removed |
| `.tasks/2026-11-11-supporter-panel/dry-run.md` | Regenerated from the one-card support panel (a test compares it with the render) |

## Checks

`cargo-slot test` with `test-db-run deadlock_test`: On the state merged with main: dl-bot 628 passed, dl-voice 486, dl-community 387, dl-bridges 104, dl-dashboard 95, 0 failed. `cargo-slot clippy --all-targets` for the five crates: no errors, no warnings from changed code (the `ubuntu` build machine reports `double_must_use` from `async_trait` across the repo). `rustfmt --check` is clean except `router.rs`, which was already unformatted on main.

## Exempt hits

| Hit | Reason |
|---|---|
| `onboardglue.rs` "Melde dich kurz bei Steam an (OpenID...)" | still true |
| `pugglue/handler.rs`, `scrimglue.rs` "Steam-Verknüpfung nötig" | PUG and scrim still require a link |
| `concierge.rs` `T0_RANK_LINE`, `TOUR_TEXT`, `STEAM_NUDGE_MEMORY_MARKER` | shown only with a rank role; friend code still valid for invites; internal marker |
| `steam.rs` admin sync and invite command descriptions | still true |
| rank gate texts (`router.rs`, `tempvoice`) | brief: switched-off gate stays |
| `welcome_texts.toml` | already new |
| `invite_lounge*`, privacy, `dl-server-as-code`, `dl-stats`, supporter | no statement about linking behaviour |
| `welcome_publish.rs` forum id, `voice_ux_publish.rs` `VOICE_UX_LFG_FORUM_CHANNEL_ID`, `serversync.rs` "Steam verknüpfen & Rang eintragen" (server guide) | parts owned by the other workers; still need the change there |
| `rust/docs/tempvoice-one-category-umbau.md` | historical design doc |

## Automatic refreshes with the same comparison

Only `support_funding_refresh` (called from `supporter.rs`). `coaching_requests` and `team_applications` `ensure_panel` and the Steam panel restore rewrite their panel at startup without a hash comparison. The `payload_hash` in `scrimglue.rs` is an idempotency key.

## Live with the next bot deploy (worded to be true before and after the Steam deploy)

Coaching panel, Steam panel buttons and command descriptions, nudge DM, dashboard notes, concierge button, FAQ click answers, lfg change.

## Live only on an explicit call

deadlock-rang, server-faq, server-support (`*-apply`), Regelwerk (`regelwerk-apply`), mentor guide. The rang card says "keine Freundschaftsanfrage": publish it only after the Steam deploy.

## Unused files (nothing deleted)

`assets/welcome-banners/rang-guide-schritt-1.png` to `-4.png`, `rang-guide-hilfe.png`, and their entries in `rust/scripts/welcome-banners/generate.py` (schritt-1, hilfe).

## Open points

- Supporter perk "Steam Bot holt deine Matches bevorzugt ab ... exakten Rang" has no code behind it.
- The Steam bot replies "nur Discord-ID, SteamID und Rang-Daten" but also stores the display name.
- Steam bot report: a member who becomes friends through a playtest invite later gets a rank role.
- `welcome_apply`, `regelwerk-apply` and voice-ux still delete surplus messages (not part of this package).
- FAQ click answers come from compile constants, not from the TOML.
- The FAQ apply tests use a body without channel links: the publishability check loads the guild model from the real Discord API, and `new_for_test` does not route the Discord adapter to the fake server.
- Merge with main: main extended the rang guide cleanup of old Steam panel posts (it deletes them). This branch keeps the brief rule: the apply keeps main's detection and only reports them; `cleanup_rang_guide_legacy_messages` is gone. Old posts in deadlock-rang must be removed by hand.
