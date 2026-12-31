# Brain follow-up check through the gateway, one Brain block

## Goal
The addressee check for untagged messages runs through dl-ai-gateway with a fallback.
The gateway config has one block per software; the Brain block holds one ordered
provider list for every online Brain call. Current slot names stay as usage labels.
Background jobs never reach a paid provider.

## Boundaries
No change to the decision rules (brain_followup.rs, modglue.rs), no other use case is
migrated, no Discord bot block, no merge, no deploy, nothing published.

## Acceptance
All Brain labels resolve to the same provider order (test), a background label never
resolves to a paid provider (test), the check falls back within its budget when the
first provider hangs (router test), clippy and tests green, gate ALLOW.

## Cause (four layers)
1. Mechanism: brain_followup_addressee was wired to Fireworks; the account is suspended,
   every call returned HTTP 412 (15 recorded calls, last 2026-12-30T20:37Z).
2. Why possible: the provider per use case is fixed in code (default_provider_for) and
   the move to the gateway covered moderation only. The gateway config held five copied
   Brain slots, so each use had its own chain.
3. Why unnoticed: the startup line names the provider but nothing alarms when one use
   case fails on every call.
4. Same pattern elsewhere: other bot use cases still on Fireworks (list in REPORT.md).

Layers 3 and 4 are not fixed here (owner: next package).
