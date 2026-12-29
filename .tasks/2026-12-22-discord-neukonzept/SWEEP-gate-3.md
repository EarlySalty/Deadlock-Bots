# Sweep for gate round 2 findings (fix round 3)

## A. router_apply must not treat the live open panel as legacy
Search: callers of `cleanup_voice_ux_legacy_messages`, `fetch_voice_ux_legacy_cleanup_candidates`, writers/deleters of `ROUTER_PANEL_KV_NS` and `LFG_PANEL_KV_NS`.

| Member | Result |
|---|---|
| `router_apply` cleanup call (deletes messages and both KV keys) | fixed, skipped when the bot owns the open panel |
| candidate list in dry run and confirm run | already empty when bot-owned, now covered by the test |
| LFG KV key | decided: kept when bot-owned. The manual route `/serversync/lfg-panel-apply` still stores its live message under it |

## B. Claim button described as the normal way to get a lane
Search: `übernehm|weg ist|owner claim|der owner|den owner|**owner` over string literals in `dl-voice`, `dl-bot`, `config/`, `assets/`.

| Member | Result |
|---|---|
| `ROUTER_PANEL_MANAGE_INTRO` | fixed |
| `global_panel_embed`, "Owner Claim" bullet | fixed |
| `ROUTER_PANEL_GUIDE_BUTTONS` claim line | fixed |
| lane panel free view (`lane_panel.rs`) | fixed, now says nobody was promoted |
| `ROUTER_OPEN_GUIDE_BUTTONS` (new) | written with the rule |
| `ROUTER_PANEL_GUIDE_OWNER`, lane panel owned view | exempt, already state the automatic handover |
| button labels "Owner übernehmen" / "Übernehmen" | exempt, labels only |
| `evaluate_claim` refusal texts | exempt, true refusals |
| `paten_leitfaden.toml`, `onboarding_build.rs`, `faq_*` | exempt, unrelated meaning of the words |

## C. Guide names controls the member cannot find
Search: all callers of `voice_guide_detail_text_for` / `voice_guide_detail_reply_for`, every button name in the guide against `open_panel_components()` and `lane_panel_components`.

| Member | Result |
|---|---|
| preset save/load sentences | left out with the switch on |
| "where are the lane controls" | added: text chat of the voice channel, "Mein Kanal" leads there |
| Übernehmen, Umbenennen, Limit, Modus, Kick, Ban, Entbannen | switch-on button block uses the lane panel labels |
| rank gate hint and button line | left out with the switch on, no new panel has it |
| "Gesuch posten" and the bell in the forum info post | switch-on search sentence |
| `ROUTER_PANEL_GUIDE_CREATE`, join line, `ROUTER_PANEL_GUIDE_OWNER`, presets sentence | checked, valid in both states |
| `RouterPanelHandler` | receives the switch from `main.rs` |
| `serversync.rs` wording check on `voice:guide:detail` | exempt, checks the custom id only |

## D. Publish button enabled although the database refuses
Search: unique indexes on `voice.lfg_posts`, readers of unique violations in `lfg_panel.rs`.

| Member | Result |
|---|---|
| `lfg_posts_owner_active_uidx` | `publish_blocked` blocks owner posts in `creating` or `open` |
| `lane_id UNIQUE` | unconditional in the schema, so any row for the lane blocks, closed ones too. Deviates from "exactly the index statuses", which only describes the owner index |
| refusal for the owner index | "Du hast schon ein offenes Gesuch." (other member pressing: "Der Lane-Owner hat schon ein offenes Gesuch.") |
| refusal for the lane constraint | text changed, "läuft schon" was false for a closed post |
| `thread_id UNIQUE` | exempt, not set at reservation |
| failed database read in `publish_blocked` | button grey, never offers an action on unknown state |
| refresh after the other post closes or expires | covered by the 3 s `LanePanels::sync`, tested |

## E. Stored panel id preferred
| Member | Result |
|---|---|
| `apply_open_panel` target and surplus warnings | fixed |
| `tempvoice/interface.rs` panel refresh | exempt, edits stored ids only |

## Files outside the brief's list
`main.rs` (passes the switch), `lfg_panel.rs` (refusal path, required by class D), `lane_panel.rs` (class B twin).

## Integrator sweep (own search over the tree merged with origin/main `d8d2e813c`)

| Class | Pattern | Members found | Result |
|---|---|---|---|
| A | `ROUTER_PANEL_MESSAGE_KEY`, `LFG_PANEL_MESSAGE_KEY`, `cleanup_voice_ux_legacy`, `kv::delete` | `router_apply`, `RouterInterface::cleanup_legacy_panels`, `LfgPanelInterface::delete_panel_message_id` | first fixed; second deletes only the separate legacy keys and skips the current message; third clears only a stale LFG id |
| B | `ist weg`, `weg ist`, `übernimm`, `übernehmen` in `dl-voice`, `dl-bot`, `assets`, `config` | 5 texts, 5 labels, unrelated FAQ/mentor/onboarding hits | texts fixed, rest exempt |
| C | `voice:guide:detail`, `voice_guide_detail_`, `💾`, `Rang-Gate` | one text builder, one reply, one handler | all receive the switch |
| D | every statement on `voice.lfg_posts` outside tests | reservation insert, `publish_blocked`, `link_post_lane` | first two aligned; `link_post_lane` links an existing post and is not behind the publish button |
| E | `candidates.first`, `.or(kv_message_id)`, `.skip(1)` | `apply_open_panel` | fixed |

Known product limit, unchanged by this branch: one search post per lane for the lifetime of the lane (`lane_id UNIQUE`).
