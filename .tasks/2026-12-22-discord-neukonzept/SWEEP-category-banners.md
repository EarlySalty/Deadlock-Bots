# Sweep: category banners, before gate round 2

Class: a scheduled job compares a publisher hash that includes banner bytes, so a banner swap stops it silently.

Search: `payload_is_unchanged|PAYLOAD_HASH_KEY` over `rust/bin/dl-bot/src/serversync*`.

- `support_funding_refresh`: the only scheduled reader of a publisher hash. Fixed, it compares `support_v2_text_hash`.
- `*_apply` paths (welcome, faq, regelwerk, rang-guide, router, support): exempt, they run only on an explicit call and are meant to notice a changed banner.

Edge values of `support_v2_text_hash`: missing (before the first apply) falls back to the payload hash, a different text still skips, a changed banner alone is re-uploaded with the next text change.

Checks: dl-bot 630 passed, 0 failed, 11 ignored; clippy without findings.
