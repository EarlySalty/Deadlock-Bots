# Twin sweep before gate round 2

Searched over `git diff origin/main...HEAD` plus the working tree, and for the read-only class over the whole CCS code.

| Class | Search pattern | Members | Result |
|---|---|---|---|
| Retry counter reset | every `HashMap`/state that counts failures in `finalize_round`, `record`, `due` | 1 (`Binding::stalled`) | fixed: counter lives on `Binding`, reset only on success, forgotten after 2 h |
| Unbounded per-view work | every `Command::new`/`probe`/`ffmpeg` call reachable from an HTTP route in the diff | 1 (`self_poster` cut) | fixed: 2-cut cap, 32 MiB cache with `Store::admitted` gate on every hit, client queue 2 in flight |
| Lock held across a second pool acquire | every `Mutex`/`Semaphore`/advisory lock held while `.await` on `pool.begin`/`acquire` in the diff | 1 (`link_fence`) | fixed: `LINK_FENCE` semaphore, `self_subjects` lock-free |
| New gate missing sibling fences | every `Gate`/`OwnerGate` impl in the diff compared to `PgAuthority::admit` fences | 1 (`OwnerGate`) | fixed: privacy read fence, guild enabled, restore ready, erased |
| Error mapped to denial | every `Err(_) =>`, `.ok()`, `map_err(|_| Forbidden)` in the diff | 4 | 1 fixed (`member_error`), 3 exempt (see README item 4) |
| Background replay of a member flow without e2e | every server path calling a member-facing flow (`finalize_reviewed`) | 1 | finalize logic guarded by `server_finalizes_a_reviewed_upload_once_for_a_member_submitter`, which runs inside `as_member`; the production branch without request member (live lookup) is not exercised by any test and stays an integrator live proof |
| Row lock inside a READ ONLY snapshot | every `SET TRANSACTION READ ONLY` opener and the `FOR SHARE`/`FOR UPDATE` it reaches | 5 openers | see below |

## READ ONLY snapshot reaching a row lock

Found by the new end-to-end test: Postgres 25006 "cannot execute SELECT FOR SHARE in a read-only transaction". Pre-existing on `origin/main` since 3bca94c3 (lock-free Gate recheck).

| Opener | Reached lock | Result |
|---|---|---|
| `PgSubmissionAuthority::open(true)` (`recheck_intent`, upload begin/append/complete gate) | `intent::current` -> `pending` -> `configuration_tx` `FOR SHARE OF p,a,l`; `creator_for` Twitch links `FOR SHARE` | fixed: `share_lock` drops the clause when `transaction_read_only` is on, same rule as migration 20261206104400 |
| `Policy::snapshot` (`PreviewGate` recheck) | `reviewer` -> `Policy::pending` -> `intent::current` (same two locks) | fixed by the same change |
| `review.rs` `verify(read_only)` | `check_subject` -> `web_permission_revision()` | no row lock |
| `pg.rs` `PgAuthority::snapshot` | use-gate SQL functions | already branch on `transaction_read_only` (migration 20261206104400) |
| `pg_http.rs` test | test only | exempt |

Leaves of `intent::current` -> `status_row` checked call-deep, not only by pattern:

| Callee | Chain | Result |
|---|---|---|
| `reimport::require_subject_upload` | `receipt_locked` -> `reimport_upload_receipt()` -> `reimport_upload_offer()` -> `reimport_current_generation()` | all `LANGUAGE sql STABLE`, plain SELECTs; no row lock. `state_locked` (`delta_privacy_reimport.rs:136`, read fence plus `FOR SHARE`) is not on this path; its callers (`reimport::state` via `Store::lock`, privacy `status` via `link_fence`, which itself takes `FOR SHARE`) open read-write transactions |
| `require_not_erased`, `purpose_denied` | plain SELECTs | no row lock |
| `grant_attestation_ok()` | `LANGUAGE sql STABLE` | no row lock |
| `attestation::require_grant` -> `evidence::verify_grant` -> `verify_event` | plain SELECTs | no row lock |
| `pending` -> `configuration_tx`, `creator_for` (Twitch) | `FOR SHARE` | fixed (`share_lock`) |

Consumed intent in the server finalize: the shortcut reuses `accepted_current`, the same check as the Accepted arm of `snapshot`, so the guard is shared, not re-implemented. Callers: `finalize_round` (sweep) and the approve handler; both only map the phase to `accepted` and backoff.

## Round 3

Searched over `git diff origin/main...HEAD`.

| Class | Search pattern | Members | Result |
|---|---|---|---|
| Postgres lock or fence taken under the store file flock | every `Gate::recheck` (called by `Store::open`, `Store::admitted` and `GuardedReader` under or after `self.lock()`) in the diff | 3: `OwnerGate::recheck` (self_poster), `PreviewGate::recheck` (delta_web_submission_binding), test `Permit` (admin.rs) | `OwnerGate` fixed: `owned_clip(.., fenced=false)` opens a READ ONLY snapshot without `lock_privacy_read_fence` and without `FOR SHARE`; fence stays in `allowed`, which runs before the store lock. `PreviewGate` exempt: already `verify(c, true)` on `Policy::snapshot` (READ ONLY, no fence). `Permit` exempt: test, no DB |
| Server-side member flow without request member scope | every server path calling `finalize_reviewed` (sweep `finalize_round`, approve handler) | 2 callers, 1 entry | fixed at the entry: submitter resolved once (`request_member` or one `Members::fresh`), rest of finalize inside `e::pg::with_request_member`. Approve no longer waits for finalize: it is spawned after the approval commit, failure goes to backoff and the sweep. Response is `{"reviewed":true}`; no client reads `accepted` |
| Permit held only by the outer future around detached blocking work | every `spawn_blocking`/`spawn_blocking_scoped`/`tokio::spawn` in the diff guarded by a semaphore permit | 1 (`self_poster::cut`, `CUTS`) | fixed: permit moved into the blocking closure. Other members: cached poster path (no permit, gate only), test `upload` (no permit), `LINK_FENCE` (held across awaits in the same future, no detached work) exempt |
