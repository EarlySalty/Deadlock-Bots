# Class sweep, gate round 1

## Pattern
A time limit meant as a total that is computed again inside a retry or loop iteration.

Search: added lines of `git diff origin/main...HEAD -- rust config` matching
`timeout|deadline|budget|cap|backoff|Instant::now|per_provider`, plus the loops those values are passed into.

## Members

| # | Member | State | Reason |
|---|---|---|---|
| 1 | Caller's per-provider limit, `attempt_with_retries` (`router.rs`) | fixed | Was `now + cap` on every try and the retry gate only checked the total. Now one deadline per provider, computed before the retry loop, used by every try and by the retry gate. |
| 2 | Total budget, `complete_capped` (`router.rs`) | exempt | Computed once, before the provider loop. |
| 3 | `CallLimits.total`, client timeout in `GatewayChatProvider` (`gateway_chat.rs`) | exempt | One POST per chat call. `GatewayChatProvider`, `Configured` and `ChatTextGenerator` do not retry. |
| 4 | `timeout_ms` of the software rows and background jobs (`config.rs`, `config/dl-ai-gateway.toml`) | exempt | Limit of one call by definition, as in the old slot form. The total is `deadline_ms`, computed once. A caller limit per provider now bounds all tries together. |
| 5 | `queue_timeout_ms` of the rows | exempt | Limit of one queue wait by definition. A queue timeout is `Busy`, which is never retried, and every wait ends at the provider and total deadline. |
| 6 | `retry_backoff_ms` | exempt | A pause, not a limit. A retry only starts if it can begin before the provider deadline. |
| 7 | `LEDGER_FINISH_BUDGET`, 2 s per try (`router.rs`) | exempt | Older than this branch. Bounds one bookkeeping write after the call and ignores the deadlines. A retry still has to begin before the provider deadline, so only the last write of a provider can end up to 2 s past it, the same as for the total budget. |

## Related, not this class
- `evaluate_followup_for_brain` (`modglue.rs`) starts its 12 s before the privacy check and the history read. The gateway
  starts its own 12 s and 7.2 s when the request arrives. This is a hop, not a retry or loop; the bot's outer
  `timeout_at` still holds the total. Effect: the second provider gets 4.8 s minus the time spent before the call.
  Not changed, passing the remaining budget needs a new call interface from `TextGenerator` down to the header.
