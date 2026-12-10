# Decision: silence in the channel when the opt-out notice DM cannot go out

Branch: `fix/brain-limit-help-optout`

## Current decision (2026-12-10, after merge gate round 6)

When the private opt-out notice DM cannot be delivered (DM opt-out, closed DMs, gate
unavailable, timeout or any other failure), the bot stays silent in the channel: no text and
no reaction. Opted-out members get no Brain answer on any path. The notice DM still goes out
at most once per member and Berlin day when it can be delivered.

The neutral channel reply below is withdrawn. It may come back later only through the merge
gate's user-approval path, not through a decision note in the branch.

## Superseded decision (2026-12-10, after merge gate round 3)

> A member who opted out with the concierge button also has DMs blocked. When they ask the
> bot in a shared channel, the private notice can't reach them, so they currently see
> nothing at all. What should happen?

The answer then was one neutral reply in the channel ("Dazu kann ich dir hier nicht
antworten. Schau mal in /datenschutz.") at most once a day. Gate rounds 5 and 6 blocked it:
the post in a shared channel still signals the member's privacy state to onlookers, and the
gate rule for opt-out and closed DMs is silence. The decision was changed to silence after
round 6.

## Where it lives

- dl-bot `modglue::BrainHandler::send_privacy_notice`: mention, reply to the bot and
  `!brain` in guild channels. Only the notice DM, nothing in the channel.
- dl-community `concierge::Concierge::privacy_notice`: #server-bot-fragen, the Pate request
  channel and Patenschaft channels. Only the notice DM, nothing in the channel.
- Daily slot: `brain_privacy::PrivacyNotices`.
- Tests pinning the decision:
  - `modglue::tests::gesperrte_hinweis_dm_bleibt_im_kanal_still_und_kommt_einmal_am_tag`
  - `modglue::tests::gesperrte_hinweis_dm_bleibt_still_und_raeumt_die_augen_ab`
  - `concierge::tests::optout_hinweis_respektiert_den_globalen_dm_optout`
  - `concierge::tests::optout_aus_der_tageszaehlung_bleibt_bei_dm_fehler_still`
