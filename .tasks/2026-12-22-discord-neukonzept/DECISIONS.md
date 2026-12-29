# Decisions

## Owner, 2026-12-22

| Topic | Decision |
|---|---|
| Channel order | Nothing moves, merges or gets renamed. Both teammate searches stay. Support ticket stays its own category. |
| Rank gate | Switched off, code stays. |
| Linking | "Rang verknüpfen" becomes "Account verknüpfen": voluntary, friendly wording, no friend request, no rank. Purpose: estimate MMR and where people fit. |
| Promotion | Link the own Twitch channels, the YouTube channel, the website and the streamer programme. |
| Onboarding | Three questions. The rank question keeps its wording and all twelve answers. Ping answers stay separate. |
| Banners | Keep the heavy amber look, one logo. Flat variants A, B, C rejected; clockwork, Art Nouveau and medallion plates too busy; the calm frame too plain and too light. Current direction: rich 1880s goldsmith frame, dark brown field with a subtle pattern. The original logo keeps its shape; its colour is tinted slightly darker to a cream gold on the owner's request (`LOGO_TINT`). Frame and field approved. Thirteen banners rendered with `rust/scripts/welcome-banners/generate.py`. Still in the old look: rang-guide-schritt-2 to 4 (titles depend on the new linking text), bot-profile-banner, and files no code uses. |
| Brain | Knows the whole server and can explain it. |
| Clips | Submissions and admin dashboard go to another agent. |
| Compass (2026-12-28) | Approved for publishing, together with deleting the four old messages below it and putting the new banner into server-support. The owner is not promoted personally: the button "Twitch: EarlySalty" goes, both Dach Lock buttons stay. |
| Banner field (2026-12-28) | Lighter: the owner found the dark brown too dark and picked the middle of three steps ("Das mittlere", asked in the voice panel thread). `FIELD_LIFT` in `rust/scripts/welcome-banners/generate.py` lifts only the plate; logo and lettering are drawn afterwards and keep their colours. Replaces the dark brown field approved on 2026-12-22. |

## Asked on 2026-12-22, open

| # | Question | Recommendation | State |
|---|---|---|---|
| 1 | Banner direction | goldsmith frame, dark brown field, original logo shape in cream gold | APPROVED 2026-12-22 ("ja das ist gut") |
| 2 | YouTube channel link | `https://www.youtube.com/@earlysalty` (shows the dach_lock streams, links to the community site). "Dach Lock oder DDL" from the owner may mean the button label | DEFAULT TAKEN 2026-12-28 after six days without an answer: this URL, label "YouTube: Dach Lock" |
| 3 | Members who are already friends and hold a rank | leave them; only new links change. Never strip by timeout. | DEFAULT TAKEN: nothing is stripped |
| 4 | Brain: knowledge only, or also look and voice | knowledge only | DEFAULT TAKEN: knowledge only |
| 5 | Deletions (3 legacy panels, 16 closed tickets, 2 empty hidden channels) | ask with the list, never by timeout | OPEN |

## Own choices, not wishes of the owner

- "dachlog" is read as `https://www.twitch.tv/dach_lock`.
- The ping answers sit as separate answers in the third onboarding question.
- The voice panel moves into the chat of each voice channel; only there can it show owner and limit. This reverses the central panel of 2026-07-03 (c9f5ac86e). The old buttons keep working.
- Ticket Tool stays, its panel gets German texts.
- "Sprachkanal" replaces Lane and Router in user texts.
- Banner plates are generated with the image tool of the local Codex CLI from a generic style prompt; logo and lettering (Cinzel, OFL) are set on top by script.
- Voice panel package (2026-12-28): one switch in `config/bot.toml`, off until the owner says yes; lanes that already exist get no automatic panel but a button "Mein Kanal"; a click on a panel acts on the channel of that panel; the surplus second message in sprachkanal-verwalten is only reported.
- Account linking (2026-12-28): the Steam bot stores where a link came from, so a voluntary link stays without a friend request, and the privacy sentence on the linking page is corrected to match.
- Rank gate off (2026-12-28): the lane presets show and offer no rank any more. Stored ranks stay untouched, and everything returns with the switch.
- Panel in the chat of "➕Sprachkanal erstellen" (integrator, 2026-12-29): with `voice_lane_panel_enabled` on it stays as it is and serversync keeps publishing it. The concept does not mention this chat. To revert: change the maintainer in the ownership declaration. Name it when the owner is asked about the switch.
- The `link_origin` migration goes to main on its own branch (2026-12-29), so "Account verknüpfen" does not wait for the voice panel.
- Central panel with the switch off (integrator, 2026-12-29): the bot no longer rewrites it at every start, serversync is its only writer. The live text stays until the next `router-apply`. After switching the lane panel on and off again, run `router-apply` once. To revert: restore the old body from `d3721ee60`.

## Owner answers, 2026-12-29

- "Erstmal keine neuen DMs": the voice nudge DM stays switched off (it is off live, `DL_STEAM_VOICE_NUDGE_ENABLED` unset). No new DM goes live.
- "Faq wird der bot sein kein statisches FAQ Panel": no publish of the new server-faq card. The bot answers in server-faq; the static panel goes.
- Coaching: "einfach das gleiche embed in den threads haben die aufgemacht sind keinen nackten text": every bot post in a coaching thread uses the request card layout instead of plain `content`. Members: `claim.rs` `ensure_thread_for_claimed`, `launch.rs` legacy message, `deadline_runner.rs` 14 day reminder, `completion.rs` dashboard post.
- Asked to see the lane panel in the Deadlock style: mockups A (gold frame, city) and B (art deco) shown; choice open.
- Still open: other cards of question 1, Streams ping, Spielersuche ping.

### Owner, 2026-12-29: coaching card logo

- Verbatim: „Coaching, der Kreis mit den Logo sieht hässlich aus“. The round logo thumbnail leaves every coaching card; the banner stays.
- server-faq: only the static question list goes. The „Frage stellen“ panel (private chat with the bot, message `1498461455916339210`) stays; the bot restores it at start and the owner did not mention it.

### Owner, 2026-12-29: look of the embeds

- Verbatim: „Lass das grüne nehmen speiche beide bzw alle Looks. Und lass noch mal weiter le generieren“. The green look `geist` is chosen and replaces the open A/B question; every look is kept in `looks/`; more looks get generated (`ubahn`, `laden`, `abend`: own choice of motifs).
- On the red look: „wieder unser Logo hässlich eingearbeitet wieder der doppelte Kreis“ and „die roten fetten Bilder wir der Stift und die Krone sind halt zu fett wenn man die so klein lässt gehen die fit“. Rule for every look: no painted ring behind the logo, symbols only small inside buttons. The owner wants to see the red look again without the ring.
- Nothing goes live before the owner has seen the finished green set.

## 2026-12-29: looks, second round

- Owner: green (`geist`) is the look; keep all looks; show red again without the ring. Red without ring (`rot/banner2.png`) and four more looks (`code`, `laden`, `abend`, `ubahn`) shown and saved under `looks/`.
- All 13 banners rendered in green (`looks/green.py`, output `looks/geist/banner-satz/`), shown to the owner. Not live. Own choices: small line "SO GEHT'S" above "ANLEITUNG", "DEADLOCK" above "COACHING", "SPRACHKANAL" instead of "LANE".

## 2026-12-29: one style per category

- Owner: "Können wir nicht einfach mehr solcher verwenden und einfach dis styles variieren Pro Kategorie oder Kanal lass noch mal 2 generieren". This replaces the all-green banner set. Two more looks: `ring` (boxing arena), `bar` (jazz club).
- Mapping is my proposal, shown to the owner, not confirmed: Information `code`, Voice `geist`, Community `bar`, Neue Spieler `abend`, Coaching `laden`, Streamer `rot`, Turniere/Scrims `ring`, Custom Games `plakat`, Support `ubahn`. Logo and layout stay the same everywhere (`plakat` has no logo). Script: `looks/bereiche.py`.
- Some previewed titles have no message on the server yet (Frag die Community, Neue Spieler, Streamer, Turniere, Custom Games, Support Ticket); they are examples, new messages need the owner's yes.

## 2026-12-29: looks approved, website

- Owner on the per-category looks: „Die looks sind gut . Like it“. Taken as the yes for the mapping above and for swapping the banners in existing messages, without pings. Areas without a banner message stay as they are.
- Owner on the website: „Die styles sind geil das gold will ich eigentlich auch los bekommen aber dann hatten wir immer sie gleichen Websiten Bilder und styles“. Gold goes, images and styles differ per page.
- First drafts rejected: „Alles hat diesen vibe code look“, „Auch wenn die Grafiken schick sind“. Second layouts rejected: „genauso grausam auch wenn die Grafik bei Abrams der box ring und der U Bahn Tunnel interessant ist“.
- Third round, hero page only, built from the game's own hero art and lettering (`website/`): 1 hero select, 2 poster wall, 3 line-up by role. Recommendation: 1 on top, 2 below. Not decided, nothing live.

### Website round 4 (2026-12-29)

- Owner on the three round 3 variants: „Interessant aber überladen“.
- Round 4 (agent's proposal, not approved yet): one dark ground, one big hero at the top with the official name lettering, one font for all names, no tilts, tears or grain, an even grid of all 44 heroes. Filters by role and difficulty stay. Files: `website/d.py`, `website/show4-1.html` to `show4-3.html`.

## Website round 5 (2026-12-29)

- Owner on round 4: „Naja also schau doch selber mal stimm dich mit Gemini ab die sehen nicht gut aus“.
- Causes found: portraits scaled above 280x380, near-black empty surfaces, one boxing ring for all heroes. Gemini named the same points independently (`website/runde5/KRITIK.md`).
- New drafts, not live: hero page as a closed wall of 44 coloured strips with the official art of the chosen hero, patch notes as a subway line under the official Broadway station scene. Sources and screenshots in `website/runde5/`.
- Own choices: filters dim the other heroes instead of removing them, months are station signs, patches are stops, official art from playdeadlock.com.

## Website round 6 (2026-12-29)

- Two Gemini reviews of my drafts plus one counter-draft of the hero page by Gemini. Verdict of the independent judge: my hero page is stronger (8/10), patch archive 6/10 before the last fixes.
- Applied: banner follows the filter, filters wrap on phones, active page underlined, heading line height, darker non-matching heroes, one stop per patch, same-day order, narrower date column, six portraits per row, matching hero highlighted in the search, clear button. Yellow and the tile wallpaper are gone.
- Sources and screenshots in `website/runde6/`. Drafts only, nothing live, owner has not decided.
