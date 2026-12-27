# Bot side of the Brain actions (WP10)

Goal: a member writes to the bot and Brain can run the WP10 actions from the conversation
(publish a build, save a Twitch announcement). The bot therefore sends the real identity of
the message and shows Brain's receipt unchanged.

Boundaries: no button, no new texts, no live configuration, no grants, no deploy, no live
coach. Announcements are for server administrators only, builds are for everybody.

Acceptance:
- every route with an own member message sends guild, channel, message id and admin state,
  every other route sends none;
- `author_is_admin` is true only for the owner or a holder of ADMINISTRATOR in the main guild,
  as seen in the cache at message time; everything unknown is false;
- the receipt reaches the Discord body character for character, with empty allowed mentions;
- an answer without an action gives the same message body as before.
- if the question or its dialog carries text or images of anybody but the author,
  `author_is_admin` is false on every route; the bot's own answers do not count.
