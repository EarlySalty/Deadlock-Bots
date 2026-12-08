# Twin sweep before gate round 2

Searched over `git diff origin/main...HEAD` plus the working tree, and for the read-only class over the whole CCS code.

| Class | Search pattern | Members | Result |
|---|---|---|---|
| Retry counter reset | every `HashMap`/state that counts failures in `finalize_round`, `record`, `due` | 1 (`Binding::stalled`) | fixed: counter lives on `Binding`, reset only on success, forgotten after 2 h |
| Unbounded per-view work | every `Command::new`/`probe`/`ffmpeg` call reachable from an HTTP route in the diff | 1 (`self_poster` cut) | fixed: 2-cut cap, 32 MiB cache with `Store::admitted` gate on every hit, client queue 2 in flight |
| Lock held across a second pool acquire | every `Mutex`/`Semaphore`/advisory lock held while `.await` on `pool.begin`/`acquire` in the diff | 1 (`link_fence`) | fixed: `LINK_FENCE` semaphore, `self_subjects` lock-free |
| New gate missing sibling fences | every `Gate`/`OwnerGate` impl in the diff compared to `PgAuthority::admit` fences | 1 (`OwnerGate`) | fixed: privacy read fence, guild enabled, restore ready, erased |
| Error mapped to denial | every `Err(_) =>`, `.ok()`, `map_err(|_| Forbidden)` in the diff | 4 | 1 fixed (`member_error`), 3 exempt (see README item 4) |
| Background replay of a member flow without e2e | every server path calling a member-facing flow (`finalize_reviewed`) | 1 | fixed and guarded by `server_finalizes_a_reviewed_upload_once_for_a_member_submitter` |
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
