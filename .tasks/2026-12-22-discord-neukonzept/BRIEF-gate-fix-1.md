# Gate round 1: fix brief

Worktree and branch: this checkout, `discord-neukonzept/umbau`, HEAD `c24cabe92`. Read `DECISIONS.md` in this
folder first. No merge, rebase or amend; new commits only. You are a leaf worker: no subagents, no gate run,
no push. Never touch Discord, a database or another repository.

## Purpose of the branch

The owner wants a calmer server: one compass message in `willkommen`, the rank gate switched off
(`RANK_GATE_ENABLED = false`, code stays and must work again when the switch is flipped), and error replies a
member understands. Four classes are wrong.

## Class 1: compass channels are found by name (high)

`rust/bin/dl-bot/src/serversync/welcome_publish.rs`, `resolve_channel`, and `assets/welcome_texts.toml`.
Live, `mitspieler-suche` exists three times and `server-faq` twice; `tipps-und-tricks` and `support-ticket`
do not exist under those names. Every preview and apply fails. Commit `aa9907ec` fixed the same cause for the
server guide with fixed IDs; the test fixture had one channel per name, which is why nobody noticed.

Rule: no channel of the compass is identified by its live name.

- `assets/welcome_texts.toml` gets a table `[channels]`, key = the short name used in the texts and groups,
  value = the channel ID as a string. The texts keep `{#name}` and `channels = ["name"]`. Update the header
  comment of the file so the owner knows that a new channel needs an entry there.
- Lookup: key to ID through `[channels]`, then ID in the guild model. Separate German problems for a key without
  an entry, an entry that is not a valid ID, and an ID the server does not have. All problems of one build are
  still collected and reported together.
- The target channel becomes a constant ID `1522460852114948166`; drop the name resolver when nothing uses it.
- Live IDs (dump of 2026-12-22, all visible to members): deadlock-rang 1398021105339334666,
  mitspieler-suche 1376335502919335936, sprachkanal-erstellen 1513468587195633674, deadlock-invite
  1464736918951432222, neue-spieler-lane 1470126503252721845, frag-die-community 1426220702054355077,
  custom-games-chat 1412411665713987635, turnier-ankündigungen 1565496544818372628, ich-brauch-einen-coach
  1494373349944459355, tipps-und-tricks 1545517234837917888, allgemein 1289721245281292291, off-topic
  1327664119649800284, gameplay-clips 1342057180421165131, ankündigungen 1371952264620806214, patchnotes
  1326973956825284628, deadlock-streamer 1304169815505637458, server-faq 1491953161747955853, support-ticket
  1459628609705738539, regelwerk 1315684135175716975.
- The fixture must mirror the live server: real IDs and real names, including the duplicates
  1522769149208821881 `🎯mitspieler-suche`, 1563950781441384458 `🔎mitspieler-suche`, 1420458375426080979
  `server-faq`. Tests: the shipped file builds against it and mentions 1376335502919335936 and
  1491953161747955853; the three problem cases above; a renamed channel still resolves.

## Class 2: texts that say Ranked needs a verified rank (medium)

`rust/bin/dl-bot/src/serversync/voice_ux_publish.rs` 761 and 781. Ranked lanes are open to all
(test `router_join_ranked_ohne_verify_erstellt_lane`), the router says "Ranked ist offen für alle.". Search
pattern: `verifiziert` in `dl-voice/src/router.rs`, `dl-voice/src/tempvoice/`, `voice_ux_publish.rs`,
`mcp/public.rs`. The LFG panel (`lfg_panel.rs`) really demands a rank; leave it. Mind the `mcp/public.rs`
reader of the voice_ux constants.

## Class 3: a rank in the presets that no lane can take (medium)

`set_min_rank` rejects every category outside `minrank_categories`, and that set only holds the legacy ranked
category in which no lane is created. The guide (`router.rs` 614) still promises it, the preset panel shows
"Rang:" and "Rang ändern", and "Auf aktuelle Lane anwenden" answers with an error for everybody who once
stored a rank.

Rule: while the switch is off, no text, field or button offers a rank as an entry limit, and a stored rank never
turns a working action into an error.

- Guide text: rank parts of the presets only with `rank_gate_enabled`.
- `prefs_text`, `prefs_components` and the DM body in `router.rs` (around 2323): line and button only with the
  switch on, driven by the existing `rank_gate_enabled` value.
- Old DMs keep their buttons: with the switch off every `tv_prefs_rank*` id answers with one short friendly
  sentence and stores nothing, next to the existing `tv_rank_gate` arm.
- `tv_prefs_apply_lane`: apply the rank only where the lane can take it, with the same condition
  `tv_preset_pick` already uses.
- Keep: "Mein Rang" (`tv_rank_pref`), it only names lanes. Keep stored ranks untouched. With the switch on
  everything works as before.

## Class 4: replies that name the wrong state (medium, two low)

- `interface.rs` 2157 to 2161: `set_region` fails either before the filter is set or after it, when only saving
  the preference failed. The preset reply must be true in both cases and must not contradict the appended text.
  Follow both error texts to their source; no raw technical error text reaches a member. Check the
  `tv_region_de`/`tv_region_e` arm for the same.
- `interface.rs` around 1871 and the kick arm around 1773: `disconnect_member_from_lane` also fails when only
  the lookup failed, so do not claim that the person is still in the lane.
- `interface.rs` 1565: deleting the default preset answers "nicht gespeichert"; say that deleting failed.

## Checks

`export PATH=$HOME/.cargo/bin:$PATH`. Format touched files with `rustfmt --edition 2021 --check <file>`;
`router.rs` has old drift around line 2366, do not reformat unrelated lines. Tests from `rust/`:
`/home/nathanael/Documents/claude-config/tools/test-db/test-db-run deadlock_test -- cargo-slot test --no-fail-fast -p dl-voice -p dl-bot`.
Clippy is run by the integrator. No code comments. German texts: natural, real umlauts, "du", no dashes as
sentence breaks. Commit per class with explicit paths, message in English, trailer
`Co-Authored-By: Claude Sonnet 5.6 <noreply@anthropic.com>`.

## Report

Result, proof (exit code and counts), open points, and per class: search pattern, member count, each member
fixed or exempt with the reason.
