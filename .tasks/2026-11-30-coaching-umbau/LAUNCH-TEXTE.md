# Launch texts (status: approved by the owner 2026-12-01)

Placeholders in braces. Approved wording is binding for area A; only placeholders are filled. Source of truth is
`rust/crates/dl-community/src/coaching_rework/texts.rs`.

## 1. Sammel-DM an die Coaches

Not sent. The launch step `collected_dm` is not run; the owner messages the 9 coaches himself. The draft in `texts.rs`
(`COLLECTED_DM`) is unapproved and only reachable through that step.

## 2. Willkommens-DM (one text for every coach who gets the role after launch)

Hey {coach_name}, schön, dass du dabei bist 🙂

Damit du bei uns optimal loslegen kannst, richte hier kurz dein Profil ein: https://deutsche-deadlock-community.de/coaching/coach/profil

Neue Anfragen landen in {kanal_anfragen}, passende Anfragen kommen per DM. Gerade keine Zeit? Trag im Profil kurz ein, dass du abwesend bist, dann hast du Ruhe.

Alles andere steht hier: https://deutsche-deadlock-community.de/coaching/coach/hilfe

Role holders at launch are never welcomed: the launch step `welcome_existing_coaches` is not run, and the runtime onboarding
skips everyone seeded by `coach_onboarding_seed`.

## 3. Nachricht im Thread einer hängenden Altanfrage

{coach_mention} {spieler_mention} Hey ihr zwei 👋 Coachings laufen ab jetzt in eigenen Threads, deshalb ist eure Anfrage hierher umgezogen. Hier könnt ihr euch in Ruhe absprechen und einen Termin finden.

Sobald ihr zusammen im Coaching-Voice wart, ist das Coaching erledigt. Und falls es bei dir als Coach doch nicht passt, drück unten auf „Freigeben“, dann bekommt ein anderer Coach die Anfrage. Kein Stress :)

## 4. Coach-FAQ-Kanal

The bot posts and pins nothing. The owner posts the link himself; the main orchestrator creates 📘coach-faq with the approved
permissions.

## Opt-out confirmation

Unchanged from origin/main (owner decision 2026-12-01): „Alles klar, der Bot schreibt dir ab jetzt keine Nachrichten mehr von
sich aus. Antworten auf deine eigenen Befehle und Klicks bekommst du weiterhin.“ Coach-duty DMs still bypass the opt-out (AC 7).
