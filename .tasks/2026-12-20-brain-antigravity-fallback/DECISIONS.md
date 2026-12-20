# Decisions

## OPEN: Production rollout and live gateway config sync

- **Question:** Should `/opt/deadlock/bots/current/dl-ai-gateway` be rebuilt/deployed and `/home/nathanael/.config/deadlock-bots/dl-ai-gateway.toml` updated + `dl-ai-gateway.service` restarted immediately?
- **Options:**
  1. Wait for maintainer review and merge of the PR, then roll out via the normal release process. (Recommended)
  2. Deploy from this branch before merge.
- **Status:** OPEN (production deploys never take the 20-minute default per `CODE-REVIEW.md` section 11).
