# Decision: a neutral channel reply when the opt-out notice DM cannot go out

Date: 2026-12-10
Decided by: the user (product owner)
Branch: `fix/brain-limit-help-optout`

## Question (asked 2026-12-10, after merge gate round 3)

> A member who opted out with the concierge button also has DMs blocked. When they ask the
> bot in a shared channel, the private notice can't reach them, so they currently see
> nothing at all. What should happen?

## Answer

The user chose "Neutral public reply": one short reply in the channel that does not mention
the opt-out, at most once a day:

> Dazu kann ich dir hier nicht antworten. Schau mal in /datenschutz.

The user's reasoning: nobody learns the member's privacy status, and the member is not left
wondering.

## Why this does not disclose the privacy status

- The text names no opt-out, no deletion and no privacy state. It only says the bot cannot
  answer here and points to `/datenschutz`, a command every member has.
- It is sent at most once per member and Berlin day, and only after the notice DM of the
  same daily slot did not go out, so a member gets one of the two per day, never both by
  design.
- The asker started the exchange in that channel. The reply answers their own message
  (it is a Discord reply with `message_reference` to the ask), so it is not an
  unprompted statement about them.
- A DM block is the member's own choice not to get DMs. It is not a request for silence in
  channels they post in themselves.

## Where it lives

- dl-bot `modglue::BrainHandler::send_privacy_notice`: mention, reply to the bot and
  `!brain` in guild channels; the neutral body is `direct_brain_reply_body`.
- dl-community `concierge::Concierge::privacy_notice`: #server-bot-fragen, the Pate request
  channel and Patenschaft channels; the neutral text goes out via
  `ConciergePort::reply_to_message` to the asker's message. Without a known ask message
  the reply is skipped.
- Text: `dl_brain::BRAIN_WITHHELD_NEUTRAL_TEXT`. Daily slot: `brain_privacy::PrivacyNotices`.
- Tests pinning the decision:
  - `modglue::tests::gesperrter_hinweis_dm_wird_einmal_am_tag_zur_neutralen_antwort`
  - `modglue::tests::neutrale_antwort_nach_gesperrter_hinweis_dm_raeumt_die_augen_ab`
  - `concierge::tests::optout_hinweis_respektiert_den_globalen_dm_optout`
  - `concierge::tests::optout_aus_der_tageszaehlung_bekommt_bei_dm_fehler_eine_neutrale_antwort`

Changing this behaviour needs a new user decision, not a reviewer finding.
