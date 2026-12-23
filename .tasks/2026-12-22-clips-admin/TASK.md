# Clip submissions and admin dashboard review

Status: phase 2 in progress since 2026-12-22. Packages: BRIEF-TWITCH.md, BRIEF-STUDIO.md, BRIEF-ADMIN.md.

## Goal

The owner knows how clip submissions work today, from a member's submission to the finished use, and gets a clear, good-looking admin area for them.

## Boundaries

- In scope: clip pages of the community studio, the admin dashboard they belong to, the clip parts of the Twitch bot that feed them.
- Out of scope: Discord panels, compass, onboarding, banners, account linking (branch `discord-neukonzept/konzept`). Do not touch `assets/welcome-banners`, `dl-voice`, `serversync/*_publish.rs`.
- Deleting data, publishing in the owner's name and going live each need an explicit yes.

## Acceptance criterion

With one waiting clip, a team member opens the studio start page and can approve or reject it without scrolling, at 1440 px and at 390 px. With zero clips, the same page says so and shows how to get the first one. Checked in the browser on the running service.

## How it works today

Evidence labels: **seen** (live or viewed in the preview), **code** (read in the code), **measured** (query or measurement), **inferred**.

1. Entry: website `https://deutsche-deadlock-community.de/community-clips/einreichen` (file, Twitch, Medal, YouTube). One Discord submit panel is registered in the bot (measured; the message itself was not checked in Discord).
2. Automatic checks: download, at least 720p, virus scan. State "Wird geprüft" (code).
3. Decision: owner, cutter or mod approves or rejects in `/community-clips/studio`. States "Wartet auf Moderation", "Bereit", "Abgelehnt" (code, seen with sample data).
4. Use: a cutter creates a project, orders clips, downloads the cutting package and edits outside the studio (code, seen).
5. **The path stops here.** Uploading the finished video to YouTube, the 7-day vote and the top 3 post need the Twitch bot part, which exists only on the unmerged Twitch-Bot branch `feat/ccs-rebuild`, last commit 2026-12-09 (code). The studio shows "Veröffentlichung folgt" instead.

The clip team area is `/community-clips/studio`. The admin dashboard at `/admin` has no clip entry at all (seen). Full access to `/admin`: owner, Discord administrators, the moderator role and configured access roles (code, `dl-dashboard/src/authority.rs`). A cutter without one of these cannot open it.

## Usage

- Live since 2026-12-10. Clips, consents, projects, publications, ballots: all 0 on 2026-12-22 (measured).
- No link to the clip pages on `/`, `/streamer/`, `/wohin/`, `/beitreten/` or in the site menu (seen).
- Weekly quest "Reiche einen Clip ein": 210 assignments (70 partners in each of 3 weeks), 0 completions (measured).

## Findings

### Broken or dead

| Finding | Evidence |
|---|---|
| Publishing and voting cannot happen, although the member landing page promises both | code, seen |
| The old clip contest still exists on Twitch-Bot main: submit route, chat command `!clipcontest`, button in the social media pipeline. The clip quest is credited only by this old contest, not by the new studio | code |
| The streamer page for community clips calls the removed prefix `/internal/master/v1/community-clips`, which answers 404. It very likely shows "not configured" or an error | 404 measured, page inferred |
| `dl-landing/community-clips/*` in the Website repo is apparently unused, because Caddy sends the path to the bot | inferred |
| One leftover `test_clip_submission_v1` row in `bot.persistent_views` | measured |
| Admin, Helden & Rollen: "reactionRoleMsg is not defined". `service/static/dashboard.html:4895` uses a variable that is declared nowhere. File matches origin/main, not checked on the live page | seen in preview, code |
| Admin, Helden & Rollen at 1440 px: the reaction role form runs out of its box and is cut off, tables hide their action columns | seen |
| Admin, Helden & Rollen: "Bestehende Reaktionen nachverarbeiten" is ticked by default and sends real DMs | seen, code |

### Studio layout (sample data)

- The clip that needs a decision starts about 990 px down on desktop and 2193 px on a phone, below projects and filters. No counts, no queue.
- "Ablehnen" is the strongest button and "Freigeben" a plain outline. Rejecting asks for no reason.
- Failed background tasks are hidden at the bottom of the settings page.
- The project page puts the title form above the clips and does not explain what comes after the download.
- The submit page shows the legal text first and repeats the same two checkboxes for link and file.
- What is good: consistent brand look, no horizontal overflow on any page at 390 and 1440 px, clear wording on most pages.

### Admin dashboard (sample data)

- A different design from the studio: boxes in boxes, colored left borders, large header box on every page.
- The overview is a mix of statistics, 2583 px long on desktop and 5180 px on a phone. It never says what needs attention.
- Mixed German and English, technical words ("Backfill", "Override", "Code-Default"), raw Discord IDs, duplicated titles.
- Viewed as images: Übersicht, Discord Insights (top), Scrims, Helden & Rollen, Betriebseinstellungen. Only loaded and measured: Voice & Mitspieler, Zweitgehirn, Audit-Log, Entwicklung. In the studio, the voting page was only measured, and the mod and cutter roles were not viewed.

## Proposal

1. Studio start page as a work queue: waiting clip with player and decision first, then the current project with its next step, then failed tasks, then the archive with filters. "Freigeben" is the main button, "Ablehnen" is secondary and asks for a reason.
2. "Clips" block and menu entry in the admin dashboard with counts and one link to the studio. The decision itself stays in one place, the studio.
3. Finish the Twitch bot part so that publishing and voting work, count studio clips for the quest, remove the old contest code.
4. Repair Helden & Rollen, then rebuild the admin overview around "what needs me now".

Mockup: `mockup.html` in this folder.

## Open questions

Answered on 2026-12-22, see `DECISIONS.md`.

## Live state (2026-12-23)

| Part | Release | Proof |
|---|---|---|
| Admin dashboard | `f520e3233`, then `9616640cc` | `dl-web` restarted, journal without errors, all ten tabs viewed at 390 px without horizontal overflow |
| Clip studio | `da5799721` | `dl-bot` restarted, "Clip Studio gebunden" in the journal, no studio warnings afterwards |
| Twitch bot part | `d863b9091` (Deadlock-Twitch-Bot) | `tb-bot` and `tb-dashboard` restarted; the signed-in streamer view was not checked |
| Website part | `39c1213` (Website) | 19 URLs answer 200, menu entry present, 390 px clean |

Not done: a real upload to YouTube, because no channel is connected yet. The old contest tables and the leftover `test_clip_submission_v1` row still exist; deleting them needs an explicit yes.
