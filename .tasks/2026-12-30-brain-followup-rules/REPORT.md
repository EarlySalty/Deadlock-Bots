# Report: untagged Brain follow-ups

## Outcome
- Merge candidate: `earlysalty/brain-followup-outage` at `3a6bab06a`, gate ALLOW (round 1 of that branch), 0 high, 0 medium. Not merged, not deployed.
- This branch (`earlysalty/brain-followup-rules`, code at `b1329758`) is blocked and stays as reference for the rule part.

## What the merge candidate does
An unavailable classifier is separate from "no", is not stored as a "no", is logged as `brain_followup_classifier_unavailable` and releases the mention suppression. With a working classifier the decisions match main.

## What it does not do
No follow-up is answered without a classifier "yes". The brief's goal (fixed rules decide clear cases) is not delivered. During an outage the 2026-12-30 exchange stays silent.

## Gate history of the rule branch
Rounds 1 to 3 BLOCK, Gate-Manager permitted one rebuild, rebuild BLOCK, manager stop with an ordered split. No release round was used.
- The manager report quotes `starts_like_question`. That function is gone at `b1329758`; the last BLOCK is about the outage fallback (`asks_during_outage`) answering remarks without `?`.
- The last review did not object to the `?` rule.

## State on main (checked 2026-12-31)
Main routes the follow-up classifier through dl-ai-gateway with a provider fallback (`.tasks/2026-12-30-brain-followup-gateway/`). Bot and gateway restarted 02:45 CET. No real follow-up was observed since, so the live behaviour is unverified.

## Open
1. Product decision for the rule part. The symptom message has no `?`.
   - A: rule only for messages ending in `?`. No outage-only guessing; the symptom message stays silent during an outage.
   - B: A plus the outage-only fallback of `b1329758`. Answers the symptom during an outage, also answers some remarks then ("Was ist der Held stark") and uses the member's quota.
   - Recommendation: A, because the provider fallback on main makes a full outage much less likely.
2. `OFFENE-URSACHEN.md` line: ready in `.tasks/2026-12-30-brain-followup-outage/TASK.md` on the merge candidate.
3. Nothing alerts on the new warning.

## Process deviations
- Some early fixes were made in the main worker session, not by a fresh fixer.
- The fixer of `862f3ab3` ran without model and effort from the pyramid; its trailer names Opus.
- The attachments of the user's messages at 20:35 and 20:38 UTC were not seen.
