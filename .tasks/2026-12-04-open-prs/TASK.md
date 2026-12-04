# Open PRs 481, 475, 451 (2026-12-04)

Goal: bring each open PR to main or close it with a reason, then deploy dl-bot.

## #475 rustls (Dependabot)

Superseded by branch `deps/rustls-20261204`: `cargo update -p rustls@0.23.40` gives rustls 0.23.48 and rustls-webpki 0.103.17, newer than the PR's 0.23.46. Closes alerts 108 to 111. The rustls 0.22.4 / rustls-webpki 0.102.8 line from other dependencies stays and is out of scope.

## #451 Brain build publishing

Closed as obsolete. dl-bot main no longer spawns the Brain CLI (`review-build` is gone from the tree); the bot uses brain-client 48782721 and the Brain has a `brain.build_publish.v1` contract. The branch was 635 commits behind and added a bot-owned slash command, texts and a migration on the removed path. Rebuilding build-on-request on the Brain contract is a new feature and a user decision.

## #481 Discord follow-up addressee

Held, not merged. It conflicts with 8def25cb (reply-owner registry, question/answer turns) and needs a reimplementation, not a text merge. The new `BrainFollowupAddressee` classifier sends other members' recent public chat lines to an LLM outside the Brain answer path; the privacy approval of 2026-10-07 covers the Brain answer path only and excludes third-party data, and it adds production AI cost. Needs an owner decision. Comment on the PR.
