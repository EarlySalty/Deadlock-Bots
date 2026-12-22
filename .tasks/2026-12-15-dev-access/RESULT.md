# Dev access through the Brain: result

Branch `feat/brain-dev-access`, origin/main `9d8f0f2e8` merged in. Not gated, merged or deployed.

## What works

- Owner and moderators write "gib @X Dev-Rechte, GitHub name Y" or "nimm @X die Dev-Rechte weg" to the Brain. The bot shows target, GitHub login and every effect with a confirm button.
- Confirming runs the Discord role, 13 GitHub repositories and 2 Tailscale device shares. Every step is stored; a retry runs only the failed steps.
- Permission is checked in code on the message author and again on the clicker, before any AI call.
- Invite links go to the new dev by DM only. A failed DM is reported without the links.
- 14 days before the Tailscale token expires the bot mails `info@earlysalty.de`, once per expiry. If Tailscale rejects the token, it mails once per week. Sending goes through the existing gateway mailer (`gateway_watchdog::send_mail_to`); there is no second SMTP path.

## Needed before it works live

1. Create the secret `DEV_ACCESS_GITHUB_TOKEN` (fine-grained, Administration read/write on the 13 repositories in `assets/dev_access.toml`).
2. Confirm that `tailscale` and `INFISICAL_SMTP_PASSWORD` are on the bot's own Infisical path. Not verified.
3. Ship `assets/dev_access.toml` with the release; `brain_command_enabled` must be true.

## Not verified

- No live call to GitHub, Tailscale, Discord or the mail server was made; those paths ran against fakes only.
- Whether deleting an already accepted Tailscale invite removes the share. The code lists the invites again afterwards.
- The expiry read from the Tailscale keys API.

## Choices made by the worker

- **Privacy:** member ids and GitHub logins in `core.dev_access_requests` and `core.dev_access_grants` survive a user data deletion and are on the allowlist in `privacy.rs`, like `core.discord_audit_log`. Reason: audit, and the bot needs them to revoke access. They have no row in `core.privacy_field_registry`, because its contract test allows no manual review for ids and names. To revert: add the columns to the erasure tables in `privacy.rs`.
- Config lives in `assets/dev_access.toml`; intent extraction reuses the `BrainAntwort` AI use case behind a "dev" keyword filter.
- A revoke without a known GitHub login fails the GitHub steps visibly. A revoke deletes only Tailscale invites the bot created.
- A request stuck in `running` can be claimed again after 15 minutes.
