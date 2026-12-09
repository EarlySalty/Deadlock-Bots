# Security alerts 2026-12-04

Goal: close the open Dependabot and code-scanning alerts at their root dependency, document what upstream cannot fix yet.

Acceptance: every alert either has a lockfile entry outside its vulnerable range, or an evidence entry below.

## Before

- Dependabot: 21 open (#70-#118).
- Code scanning: 28 open (CodeQL 19, Trivy 9, Scorecard 1).

## Fixed in this branch

| Group | Alerts | Root | Change |
| --- | --- | --- | --- |
| npm eslint-security runner | #99 #102 #103 #104 #105 #106 #107 #115 #116 #117 #118 | `.github/eslint-security` pinned eslint 10.0.0 | eslint ^10.16.0, eslint-plugin-security ^4.2.1, eslint-plugin-no-secrets ^2.3.3 (caret ranges); cross-spawn 7.1.2 inside eslint's range; `npm audit`: 0 vulnerabilities |
| zip | #112 #114 | `bin/dl-knowledge` optional `dense-candle` pinned candle 0.9.1 (zip 1.1.4) | candle-core/nn/transformers 0.11.1, zip 9.4.1; embedder contract string `candle-0.11.1` so old candle indexes are not mistaken for new ones |

eslint-plugin-security 3.0.1 crashed on eslint 10 (`context.getSourceCode is not a function`), so the runner was already broken before this change; 4.2.1 runs clean.

## Open, upstream-blocked

### serenity: rustls 0.22.4 and rustls-webpki 0.102.8 (#70 #71 #72 #73 #109 #110 #111)

- Chain: serenity 0.12.5 -> tokio-tungstenite 0.21 -> tokio-rustls 0.25 -> rustls 0.22.4 -> rustls-webpki 0.102.8.
- serenity 0.12.5 (2025-12-20) is the newest release on crates.io; its `current` branch still pins tokio-tungstenite 0.21. Only the unreleased `next` branch (tokio-tungstenite 0.30, MSRV 1.95, new API) moves off rustls 0.22.
- rustls-webpki 0.102.8 is the last 0.102.x; all fixes are in 0.103.x. rustls fixes are only in 0.23.46+.
- Exposure: only the Discord gateway websocket uses this stack, with webpki roots, against Discord's servers. Advisories: CRL parsing panic and CRL matching (CRLs are not used by this client), name-constraint acceptance (needs a misissued constrained CA cert), ServerHello key-share poisoning, Debug formatting of session secrets (our code holds no rustls connection objects; serenity owns them), Brotli cert decompression memory (rustls 0.22 is built with features `default`, `log`, `logging`, `ring` only; no brotli in Cargo.lock).
- Options, all need an owner decision:
  1. serenity `next` from git: unreleased, breaking API across dl-bot and dl-voice; songbird 0.6 is built against serenity 0.12 and would break.
  2. Vendored serenity 0.12.5 fork with tokio-tungstenite 0.26 (shared with songbird): requires patching serenity's websocket code, ongoing maintenance.
  3. serenity `native_tls_backend`: pulls openssl, which this build host does not have dev files for, and flips reqwest TLS unification.
  4. Wait for serenity 0.13 / a 0.12.x release.

### libcrux-chacha20poly1305 0.0.7 (#98)

- Chain: songbird 0.6 -> davey 0.1.4 -> openmls_rust_crypto 0.5.1 -> hpke-rs ^0.6 -> optional hpke-rs-libcrux 0.6.1 -> libcrux-aead ^0.0.7 -> libcrux-chacha20poly1305 =0.0.7.
- Not compiled in any feature set: `cargo tree --all-features --target all -e all -i libcrux-chacha20poly1305` prints nothing. Cargo.lock lists the optional dependency anyway, which is what Dependabot reads.
- No patched path: hpke-rs 0.6.1 is the last 0.6.x; davey 0.2.0 (latest) and songbird 0.6.1 still require openmls_rust_crypto ^0.5.1.

## Code scanning (28)

No analyzer has run since 2026-09-28 (CodeQL default setup `not-configured`, no `.github/workflows` on main). Alerts on deleted files (`service/dashboard.py`, `cogs/*`, `service/public_stats.py`, `cogs/steam/steam_presence/package-lock.json` Trivy protobufjs, `.github/workflows/lint-and-typecheck.yml` Scorecard) cannot close by themselves. Remaining live-file items are code-quality notes in `service/static/dashboard.html`, `service/static/visual-brain.js` and `scripts/test_dashboard_ui.cjs`. Closing them needs either re-enabling a scanner or dismissing them as "file removed", which is an owner decision.

## Why these sat open

- Dependabot security updates are enabled (`automated-security-fixes: enabled`) and do open PRs for fixable cargo alerts (rustls 0.23.46, PR 475; quinn-proto, PR 426). They cannot move exact pins (`eslint` `10.0.0`, candle `=0.9.1`) or upstream-blocked chains, so those alerts got no PR. `.github/dependabot.yml` only configures version updates for github-actions; that is not the gap for security fixes.
- The eslint runner and the dl-knowledge `dense-candle` path are not built by any job, so nothing forced their pins forward.
- No CI or scanner has run since 2026-09-28; the code-scanning workflows were removed without dismissing or re-homing their alerts, and Dependabot alerts were not triaged.
- The runner now declares caret ranges (`^10.16.0`, `^4.2.1`, `^2.3.3`), so a security update can move it within the major without a manual edit. The remaining exact pins in dl-knowledge (`candle-*` `=0.11.1`, `fastembed` `=5.2.0`, `tokenizers` `=0.21.4`) are embedding contracts: the version string is hashed into the embedder fingerprint (`ModelFiles::load(root, "candle-0.11.1", ...)`, `"fastembed-5.2.0"`), so a silent bump would mix vectors from different builds. They must stay exact and are bumped by hand together with that string, as done here.

## Scope

- In: the 21 Dependabot alerts, root-cause dependency bumps, evidence for unfixable ones, code-scanning triage notes.
- Out: serenity migration or fork, re-enabling CI/CodeQL, dismissing alerts, legacy Python code, pre-existing fmt and clippy drift.

## Lockfile side effects

`cargo update -p candle-core -p candle-nn -p candle-transformers` also re-resolved shared edges: regex-automata 0.4.14 -> 0.4.19, regex-syntax 0.8.11 -> 0.8.12, hyper-util/quinn/quinn-udp onto the already locked socket2 0.6.4 (was 0.5.10), tempfile onto getrandom 0.4.2 and windows-sys 0.61.2. All are semver-compatible within the declared ranges; dl-bot and dl-web are rebuilt and checked live after the merge.

## Verification

- Lockfile check against each open alert's vulnerable range: 13 fixed, 8 still in range (the serenity and libcrux groups above).
- `npm audit` in `.github/eslint-security`: 0 vulnerabilities; `npx eslint` with both plugins runs on a sample file.
- `cargo-slot check -p dl-knowledge --no-default-features --features dense-candle --all-targets`: ok. Its non-DB tests pass (128); 13 DB tests need `CENTRAL_TEST_DSN`. The default dl-knowledge build needs openssl dev files (fastembed -> ort-sys -> ureq native-tls), which this host lacks; unchanged by this branch.
- `cargo-slot clippy --workspace --exclude dl-knowledge --all-targets`: compiles. With `-D warnings` it stops at `dl-tierlist` `result_large_err` from clippy 1.100; no axum/http version changed, so it predates this branch, as do the `cargo fmt --check` diffs in dl-verbinder, dl-activity, dl-voice and others.
- Lib tests of dl-moderation, dl-answer, dl-changelog (regex-automata 0.4.19, regex-syntax 0.8.12 came in with the update): all pass.
