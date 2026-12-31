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
Main routes the follow-up classifier through dl-ai-gateway with a provider fallback (`.tasks/2026-12-30-brain-followup-gateway/`). `deadlock-bot-rust.service` restarted 02:45 CET and its startup log shows `brain_followup_addressee=dl_ai_gateway`, budget 12000 ms. The journal shows no follow-up decision and no 412 since then, so a real follow-up is still unverified.

## Open
1. One product decision (question below, German because it is for the user). The recommendation is the worker's, not the user's wish.
   > Darf der Bot, wenn der Prüfdienst ausfällt, auch Nachrichten ohne Fragezeichen selbst als Frage erkennen und beantworten?
   > Im jetzigen Merge-Kandidaten bleibt er bei einem Ausfall bei jeder Folgefrage still.
   > Ja: deine Meta-Frage wird auch bei einem Ausfall beantwortet. Dafür bekommt ab und zu eine bloße Bemerkung wie „Was ist der Held stark“ eine öffentliche Antwort und zählt auf das Tageskontingent des Mitglieds.
   > Nein: nur Nachrichten mit „?“ beantwortet er ohne Prüfdienst, deine Frage ohne „?“ bleibt bei einem Ausfall still.
   > Empfehlung: Ja, weil nur das deinen Fall abdeckt und die Ersatz-Anbieter einen Ausfall selten machen.

   Neither rule is in the merge candidate. "Ja" is what the gate blocked at `b1329758`, so it needs the user's explicit acceptance of some false public answers.
2. `OFFENE-URSACHEN.md` line: ready in `.tasks/2026-12-30-brain-followup-outage/TASK.md` on the merge candidate.
3. Nothing alerts on the new warning.
4. Gate backlog entry: `rust/bin/dl-bot/src/dev_access/adapters.rs:675`.

## Notes on the merge candidate
- One assertion of a `365aab4f` test changed type, classifier queues unchanged.
- The old timeout and invalid-JSON warnings are now the one new warning with a `reason` field.
- That timeout, bad JSON and history failure count as unavailable rests on code reading; the new test covers a `None` response and a missing classifier.

## Process deviations
- Some early fixes were made in the main worker session, not by a fresh fixer.
- The fixer of `862f3ab3` ran without model and effort from the pyramid; its trailer names Opus.
- The attachments of the user's messages at 20:35 and 20:38 UTC were not seen.
