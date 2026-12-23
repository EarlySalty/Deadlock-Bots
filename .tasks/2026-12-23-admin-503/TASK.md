# Two 503 answers of the admin dashboard

Goal: `GET /api/brain/graph` and `GET /api/admin/steam-betriebskonfiguration` stop answering 503 for the proven causes, with the same class fixed.

Acceptance: a graph file with null in any defaulted field loads like one without that field; the Steam proxy sends the snapshot token, not the environment one.

State: code fixed on `clips/admin-503`, not merged, not deployed. The knowledge map will still answer 503 after the deploy, see "Open".

## Cause 1: knowledge map

- Mechanism: the live `brain/model.json` has 2 of 124260 nodes with `"source_location": null`. `#[serde(default)]` on `String` covers a missing field, not null, so serde stops with a `Data` error. Reproduced by `null_in_der_graphdatei_zaehlt_wie_ein_fehlendes_feld` before the fix (`Data in Zeile 1, Spalte 28`).
- Why possible: the generator is external to this repo and may emit null; the reader treated "optional" as "may be absent" only.
- Why unnoticed: the test fixtures only omitted fields, never set them to null. The log line carried the serde category and position, no field name.
- Where else: all defaulted fields of `RawNode`, `Metadata`, `Link` and the `metadata` object now use `null_as_default`. `id`, `source`, `target` stay required.
  Exempt: `DiscordUser.username` (Discord sends a string), `Event.service` (overwritten by the receiver before parsing), `Event.occurrences` (the Rust producers in `dl-webcore` do not send it, so it is absent, not null).

## Cause 2: Steam settings

- Mechanism: `steam_request` read the token names with `std::env::var`. Services start with the private token snapshot, so the environment is empty. Reproduced by `steam_token_comes_from_the_snapshot_not_the_environment` before the fix (the service received the environment token).
- Why possible: `std::env::var` compiles for secret names; nothing forbids it next to `runtime_config::secret_value`.
- Why unnoticed: missing token, 401/403, 503 and network errors all collapsed into `Unavailable` without any log line. No test covered the token source.
- Where else: fixed `steam_request`. `dl-bridges` now logs one `tracing::warn!` with `cause = token_missing` or `token_rejected`; the member text is unchanged.
  Secret env reads in `rust/crates` and `rust/bin` left as they are:
  - `dsn_from_env` (reconciliation CLIs) and `deadlock-brain-api-ingest`: hand-run tools with a documented `DEADLOCK_CENTRAL_DSN` environment contract, no unit on this host, no snapshot.
  - `dl-verbinder`: started by `run_verbinder.sh` through `dl-infisical-env --profile all`, which injects the environment.
  - `dl-mcp`: loads no snapshot, no unit on this host; the start wrapper its error message names (`run_mcp_with_infisical.sh`) is not in `scripts/`.
  - `dl-infisical-env`: the injector itself, runs before any snapshot.
  - `dl-ai-gateway` `main.rs`: snapshot first, environment only as fallback.
  - `CCS_PREVIEW_SESSION_KEY`: optional override with a random fallback.
  - `discord_task_probe` example and the probe test in `modglue.rs`: not production.
  - `runtime_config::secret_value`: the legacy fallback for binaries without snapshot.

## Checks

- `rustfmt` on the three touched files, `git diff --check`.
- `cargo-slot test -p dl-dashboard -p dl-bridges`: dashboard 94 passed, 1 ignored (child of the snapshot test, run by its parent); bridges 58 passed; 0 failed.
- `cargo-slot clippy -p dl-dashboard -p dl-bridges --all-targets --no-deps -- -D warnings` is red on the current builder toolchain (clippy 1.99 observed, the release build unit calls `cargo +1.97.1`) only outside the changed lines (`double_must_use` in `dl-bridges/src/matcher.rs`, `dl-dashboard/src/authority.rs` and `names.rs`; `unwrap_used` in `dl-bridges/src/steam.rs` tests and older `visual_brain.rs` tests; dead code in `agent_access/rejections.rs` tests). The new tests add no finding. Green with `-A clippy::double_must_use -A clippy::unwrap_used -A dead_code`.
- Live graph file, field type census with `jq`: every field the reader parses is a string, an object or absent, except the 2 null `source_location`. The real loader was not run on the live file (`cargo-slot` sends `dl-dashboard` tests to a remote builder and refuses a local run).

## Open

1. **The knowledge map stays on 503 after the deploy.** The live `brain/model.json` contains 0 nodes with `metadata.kind = "corpus"`, so `select_nodes` answers "Die Wissenskarte enthält noch keine Wissensdokumente." `manifest.json` confirms `corpusNodes: 0`, built 2026-12-10. `graphify-refresh.service` (pinned release under `~/.local/share/graphify-site/releases/`) has been failing at least since 2026-12-21 and has not rebuilt `brain/model.json` since 2026-12-10. The run of 2026-12-23 ends with `ENOENT ... projects/deadlock-2nd-brain/graphify-out/graph.json`: the pinned repo list still names an archived repository. Why the 2026-12-10 build produced 0 documents is not established (the knowledge folder is present today). The fix belongs to `claude-config/tools/graphify-site`, outside this task.
2. No guard stops the next `std::env::var` on a secret name (a clippy `disallowed-methods` rule or a repo check would). Candidate for `orchestrierung/OFFENE-URSACHEN.md`.
3. The clippy findings above.
