# Decision: every Brain path scopes Discord reads to the asker

Date: 2026-12-10
Decided by: the user (product owner)
Branch: `feat/faq-readable-channels-main`

## Decision

Every Discord path that asks the Brain (public mention, `!brain`, `/brain`, ephemeral
replies, DMs, FAQ, ticket auto-help, Concierge bindings public and private, passive help)
sends the asking member's own readable channel set. Public paths deliberately do the
same; there is no audience-based narrowing (for example no intersection with what
`@everyone` can read).

Accepted consequence: when a staff member asks in public, the public answer may name or
quote channels that only the asker can read.

## User quotes (verbatim)

2026-12-10, after being shown this exact leak (merge gate round 1, finding 1):

> Es geht doch nicht darum, dass man private Channels sieht. Also, das Einzigste, was
> passieren wird, ist dass der Bot dann halt Channels ausspuckt, okay? Und wen juckt's?
> Also, wenn jemand wirklich so blöd ist und in der Öffentlichkeit frägt, dann ist das
> halt so.

Earlier on the same task:

> The Concierge is the Brain, there shouldn't be a difference

and for public paths: "use the asker's set, don't overcomplicate".

## Where it lives

- One resolver: `rust/bin/dl-bot/src/asker_scope.rs`, `askers_readable_channels(adapter,
  guild_id, user_id)`. It takes no audience parameter on purpose. Every port delegates to
  it: `BrainDirectReplyPort for DiscordAdapter` (mention, `!brain`, DM, guide),
  `BrainHandler::outcome_for_question` (`/brain`), `FaqPort for FaqGlue` (FAQ and ticket),
  `ConciergePort for ConciergeGlue` (all Concierge bindings),
  `passive_help::ReadableChannels for MemberReadableChannels` (passive help).
- Contract tests pinning the decision:
  - `modglue::tests::public_paths_deliberately_use_the_askers_set` (public mention)
  - `concierge::tests::every_binding_carries_the_askers_readable_channels` (guild and DM)
  - `faq::tests::faq_sends_the_askers_readable_set_in_every_channel`
  - `passive_help::tests::verlauf_geht_als_kontext_mit_und_antwort_kommt_einmal`

Changing this behaviour needs a new user decision, not a reviewer finding.

## Resolver bounds (gate round 1, finding 2)

- Cache hit (member in the gateway cache): no Discord call.
- Member missing and the guild's member chunks are complete: the asker is not a member,
  empty set, no Discord call.
- Guild not in the cache: empty set, no Discord call.
- Member missing while chunks are still loading (after start or reconnect, or a chunk
  request that never completed): one `get_member` call bounded by `runtime.ai.discord_scope_fetch_timeout_ms` (default 500 ms). The result
  (or the fail-closed empty set on error or timeout) is remembered per guild and user
  (`discord_scope_cache_ttl_ms`, default 60 s, on success; `discord_scope_failure_ttl_ms`, default 10 s, on failure), so repeated requests do not repeat the call.
- The lookup runs after the cooldown reservation on mention, `!brain`, DM and `/brain`,
  and before the passive-help admission permit is taken, never while holding it.
- Fail closed: an empty set turns direct Discord reads off for that answer.

Why members were missing at all: the gateway fills members only through the
`request_member_chunks` request on READY and GUILD_CREATE plus GUILD_MEMBER_ADD. Until
the chunk reply completes the cache is partial; after completion a miss means
"not a member". The earlier fix did REST on every miss and ignored the completion flag
that `DiscordAdapter::membership` already uses.
