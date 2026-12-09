# Gate fixer brief, Caddy round 4

Worktree /home/nathanael/.worktrees/Caddy-ccs-rebuild, branch feat/ccs-rebuild. Verdict: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/gate-caddy-r4.log. All code findings are FIXED; only two hook findings block: no sichtpruefung target for the Caddy repo. Load skill gate-learning first; one ledger line per finding.

## Task
- Add a target (e.g. "caddy-fehlerseite") to /home/nathanael/Documents/claude-config/tools/sichtpruefung/ziele.json, following the format of the existing targets (ccs-bots, website-mitglieder): "repo": "/home/nathanael/repos/Caddy", a "server_von_hand" start command with {repo} and {port} that runs a throwaway Caddy on 127.0.0.1:{port} serving the real {repo}/hosts/v50671/errors/404.html through the same `handle_errors 404` mechanism (a minimal generated Caddyfile in a temp dir; no change to live Caddy, no fixed port), "deckt" matching `^hosts/v50671/errors/`, pages: an unknown path like `/docs/` and `/gibt-es-nicht`, widths 390 and 1440, "erkennung" text from the page. Read fuer-kritiker.mjs and produkt.mjs to see which keys they need (incl. "produkt" if required).
- ziele.json in claude-config has unrelated uncommitted changes by other sessions: edit only your target, and commit only your hunk (`git add -p` is interactive and unavailable; use `git apply --cached` with a patch of only your hunk). Do not push claude-config.
- Run fuer-kritiker.mjs and produkt.mjs for this Caddy worktree; both must pass.

## Report
Append "Gate round 4 fix" to /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild/.tasks/2026-12-09-ccs-rebuild/WORKER-CADDY.md. If the Caddy repo itself needs no change, say so. Do not run the gate. Final reply: result, proof, open points, detail path.
