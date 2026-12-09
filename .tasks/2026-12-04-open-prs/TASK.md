# Open PRs 481, 475, 451 (2026-12-04)

Goal: bring each open PR to main or close it with a reason, then deploy dl-bot.

## #475 rustls (Dependabot)

Superseded by branch `deps/rustls-20261204`: `cargo update -p rustls@0.23.40` gives rustls 0.23.48 and rustls-webpki 0.103.17, newer than the PR's 0.23.46. Closed alert 108. Alerts 109 to 111 (fixed in rustls 0.23.46) stay open: serenity 0.12.5 pins tokio-tungstenite 0.21 and with it rustls 0.22.4, which has no patched release; the same applies to rustls-webpki 0.102.8 (alerts 70 to 73). Closing them needs a serenity upgrade, out of scope here.

Deployed as release 73c513d1 (dl-bot, dl-ai-gateway, dl-infisical-env rebuilt): deadlock-bot-rust.service runs releases/73c513d1.../dl-bot, Gateway READY at 12:14:58, no error journal lines.

## #451 Brain build publishing

Closed as obsolete. dl-bot main no longer spawns the Brain CLI (`review-build` is gone from the tree); the bot uses brain-client 48782721 and the Brain has a `brain.build_publish.v1` contract. The branch was 635 commits behind and added a bot-owned slash command, texts and a migration on the removed path. Rebuilding build-on-request on the Brain contract is a new feature and a user decision.

## #481 Discord follow-up addressee

Held, not merged. It conflicts with 8def25cb (reply-owner registry, question/answer turns) and needs a reimplementation, not a text merge. The new `BrainFollowupAddressee` classifier sends other members' recent public chat lines to an LLM outside the Brain answer path; the privacy approval of 2026-10-07 covers the Brain answer path only and excludes third-party data, and it adds production AI cost. Needs an owner decision. Comment on the PR.
