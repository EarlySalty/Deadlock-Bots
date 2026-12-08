# CCS member follow-ups (2026-12-07)

Branch `feat/ccs-member-followups-20261207`, base `origin/main` bcf1d5d8 (W4 merged). Worker: worker_gross. Integrator merges and deploys.

## Scope and result

1. Server-side finalize of reviewed stalled submissions: `delta_web_submission_binding.rs` `finalize_reviewed`, `finalize_round`, `spawn_finalizer` (60 s round, batch 20, backoff up to 30 min). Same path as client `/complete` (snapshot, finalize, `submit_attested` with key = operation), so a client completion and the server round replay to the same clip and grant. Guard: `tests/delta_link_submit.rs` replays `submit_attested` and asserts one clip, one grant event.
2. Thumbnails on "Meine Clips": `GET /community-clips/self/poster/{clip_id}` cuts one JPEG frame (480 px wide, cap 512 KiB, `-ss 1` then `-ss 0`) from the stored original inside the probe sandbox (bwrap, `/input` bind, file protocol only). Served only through `OwnerGate`: Preview action, no lease, no revision, actor = session subject, clip and `sources.blob_ref` match, grant creator in the verified subjects, rights active, asset ready, grant active, not in `media_retired`. The reader checks scan state and gate before and after the cut and keeps the error kind (gate or store Storage/Busy/Provider give 503 with Retry-After, negatives give 404). Load is bounded: `Store::open` takes a store slot for every non-Export reader and holds it through the cut, so a full slot pool answers Busy (503); ffmpeg runs with 2 threads and the probe timeout clamped to 20 s. `self_community_for` adds `poster` per usage so the page only asks for posters that can exist. Landing hero: lives in the Website repo, not done here.
3. self_community subject bug: see four layers below.
4. Error-to-denial twins: `member_error` maps Provider, Storage and Busy to Storage (503) and everything else to Forbidden (403) in the privacy and publication bindings.
5. Tests only where they guard a contract: finalize replay (item 1, `submit_attested` same key), finalizer sweep selection and backoff (item 1, `finalizer_tests`), linked Twitch self access and revoke (item 3), poster end to end through `OwnerGate` and a real store plus the `poster` flag (item 2, DB), poster bounded JPEG behind the reader gate (item 2, media contract). Submit client tests belong to the Website repo.

## Item 3: four layers

- Mechanism (reproduced): `self_page_and_revoke_reach_twitch_grants_of_the_verified_link_only` shows `Central::self_community` returning NotFound for a Discord session whose verified Twitch link owns an active grant. The page filtered on `discord:<id>`, the grant is keyed `twitch:<id>`.
- Why possible: the self routes passed the session creator straight into an exact-match store primitive (`self_community`, `revoke`, `withdraw_clip` compare `creator_id` exactly). Twitch-submitted clips get `twitch:` grants. Only `PrivacyBinding::link_fence` knew how to resolve the verified link.
- Why nobody noticed: the existing `historical_grant` test used a `twitch:9876` actor that the session middleware never produces, and the owner account has no grants.
- Where else: self status, self withdraw, self revoke (all now go through `PrivacyBinding` subjects, fixed); `service.rs` builds `twitch:` actors itself (correct); `editorial_api` is not mounted; `historical_grant` has its own verified join (correct); the poster route resolves ownership with its own SQL in `owned_clip` (`discord:id` or a verified Twitch link), not through `linked_subjects`.

Fix: `PrivacyBinding::self_subjects` returns `[discord:id, twitch:verified...]` from one plain connection, without the link fence or any lock; `Central::self_community_for(actor, subjects)` requires `subjects[0]` = session creator and filters grants, usages and eligibility with `= ANY(subjects)`. Withdraw and revoke run through `PrivacyBinding::command`, which already scopes by subjects and replays by operation key.

Closes `OFFENE-URSACHEN.md` row of 2026-12-07 (Deadlock-Bots, `self_community`) after deploy; the integrator ticks it.

## Item 4 sweep exemptions

- `delta_web_privacy_binding.rs` id parse `.ok()`: a malformed id is a real negative.
- DM display `.ok()` falls back to the display text "unknown"; display only.
- `consent_generation` `if let Ok(Some(..))`: display only, no decision.

## Twin found outside the branch scope

- `GuardedReader` `Read`/`Seek` (`dl-community-clips-media/src/store.rs` `ensure_authorized`) turns every gate error, including a Storage error, into `PermissionDenied`. The poster path no longer uses it. Streaming download callers still collapse a DB outage into a denial. Repo-review backlog item.

- `self_subjects` and `link_fence` map every DB error to `contract::Error::Storage`; that enum has no Busy or Provider, so Storage gives 503 and the rest is a real negative. The poster gate maps any `owned_clip` error to `e::Error::Storage`, which the route answers with 503.

## Visual check

Local fixture (stubbed status, session and poster, live `ccs.css`/`tokens.css` from the Website repo, production CSP) in Moli 1.1.14 via CDP, screenshots `self-390.png` and `self-1280.png` in this folder. 390 px: thumb 96x54, side wraps under the lead, scrollWidth 390. 1280 px: thumb 112x63, one line per row. Poster 480 px decoded and faded in; 404 poster falls back to the film placeholder; clips without poster show the placeholder.

Rerun on 2026-12-08 after the poster queue change, without touching the page (request listener attached before navigation, 17 s wait): the valid poster loads at once, the 404 poster is requested three times (`?retry=1`, `?retry=2`), then the placeholder stays. Thumbnails do not use `loading="lazy"`.

Ops review list (`ops-390.png`, `ops-1280.png`, stubbed dashboard and review lists): a reviewed web item with `stalled: true` shows "Geprüft" plus "Übernahme stockt" (warn tone); `stalled: false` and a missing flag show "Wird übernommen"; an unreviewed item keeps "Offen" with preview and approve. No horizontal overflow at either width.

## Gate round 1 fixes (round 2 input)

- Finalize resolves a live member actor (`Policy::actor`) before `require_session_scope`. A consumed intent (submitter cleared by `mark_consumed`) answers Accepted only when `accepted_current` (the same receipt, clip, grant and retirement check the member status uses) still holds, otherwise Rights. So a member finalize that wins the race against the sweep or the approve handler is not counted as stalled, and a retired or revoked result is never reported as accepted.
- Backoff lives on `Binding::stalled`: the counter survives rounds, resets only on success and is forgotten after 2 h. The ops review list marks such items with the chip "Übernahme stockt".
- Poster load: at most 2 cuts at once, a 32 MiB cache that reruns the gate (`Store::admitted`) on every hit, and a client queue with 2 in flight and two retries after 5 s and 10 s. An `img` error cannot tell 404 from 503, so a missing poster is tried three times, then the placeholder stays.
- `OwnerGate` checks guild enabled, restore ready and erased subjects. Like `PgAuthority` and `PreviewGate`, only `allowed` (before the store file lock) takes the privacy read fence and `FOR SHARE`; `recheck` runs under the store lock and uses a READ ONLY snapshot without fence or row lock (gate round 3).
- `LINK_FENCE` semaphore bounds `link_fence` and the privacy `status`; `self_subjects` takes neither.
- Probe cut `-ss 1` falls back to `-ss 0` for clips shorter than a second; the finalizer spawns after the listener binds.
- Ledger classification and twin sweep: `TWIN-SWEEP.md`.

## Pre-existing cause found by the new end-to-end test

- Mechanism (reproduced): every web upload gate recheck (`PgSubmissionAuthority::recheck_intent`, used by begin, append and complete) and the reviewer preview recheck run in a `SET TRANSACTION READ ONLY` snapshot and reach `configuration_tx` (`FOR SHARE OF p,a,l`) and, for Twitch sources, the link lookup (`FOR SHARE`). Postgres answers 25006 and the route answers 503. On `origin/main` web file uploads therefore cannot start.
- Why possible: 3bca94c3 made rechecks lock-free with READ ONLY snapshots and taught the SQL use-gate functions to skip `FOR UPDATE` in read-only transactions, but the Rust intent helpers shared by the locking and the snapshot path kept their lock clauses.
- Why nobody noticed: the media contract tests use a fixture authority; no test ran an upload against the PG authority.
- Where else: all five READ ONLY openers checked (`TWIN-SWEEP.md`); only the intent path took row locks.
- Fix: `share_lock` in `delta_privacy_intent.rs` drops the lock clause when `transaction_read_only` is on, the same rule as migration 20261206104400. Guard: `server_finalizes_a_reviewed_upload_once_for_a_member_submitter` uploads through the real authority and store; without the fix it fails at `begin_file`.
- Not covered by tests: the tests run the sweep inside a request member scope. Since gate round 3 the production sweep resolves the submitter once through `Members::fresh` (live Discord lookup) and runs the rest of finalize inside `with_request_member`, so the scoped part is the tested part. The single live lookup cannot be faked: `Members::live` calls the Discord REST adapter directly and `MemberCache::observe_live` always fetches, so a test without scope would call real Discord with the test token. That branch needs the integrator's live proof (one reviewed web upload finalized by the server round after deploy).
- Live impact not checked by this worker: `COMMUNITY_CLIPS_WEB_SUBMISSIONS_ENABLED` (default false) is not readable here.

## Evidence

- `rustfmt --check` on every touched Rust file: clean.
- `cargo-slot clippy -p dl-bot -p dl-community-clips -p dl-community-clips-media --tests`: no warnings in touched lines (old warnings in untouched files remain).
- `test-db-run deadlock_test -- cargo-slot test -p dl-bot -- --include-ignored`: 573 passed (finalizer e2e, sweep and backoff, delay cap, poster e2e included); after the `accepted_current` change the 46 `community_clips` DB tests passed again, and removing that check makes the e2e test fail.
- `test-db-run deadlock_test -- cargo-slot test -p dl-community-clips -- --include-ignored`: all suites passed.
- Same wrapper for `dl-community-clips-media` (28 unit, 18 contract) and `dl-community-clips-publish-bridge`: all passed.
- Moli 390 and 1280 px on 2026-12-08: self page and ops review list, see Visual check.

## Deploy notes

- No migration.
- dl-bot restart. The finalizer spawns at user host start. The poster needs `/usr/bin/ffmpeg` and bwrap on the dl-bot host, the same as the existing probe.
- Caddy already routes `/community-clips/self/*` to dl-bot; `self.css` is served by dl-bot under that prefix.
