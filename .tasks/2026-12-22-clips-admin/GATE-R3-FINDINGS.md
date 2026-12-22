HIGH (Code): 12 | MEDIUM (Code): 2 | Gefiltert/Hinweise: 0
[claude-opus-5-6] BLOCK: 24 of 25 earlier findings are fixed at HEAD, but the dashboard is still delivered as an empty shell behind 'Wird geladen…' that several requests fill (#10), and the header shows signed-in admins a sign-in link until /api/auth/me answers.
LOW: rust/crates/dl-dashboard/src/web.rs:2154 | Code-Kommentar | // ── Fehlerseiten der Browser-Routen ─────────────────────────────────────────
1. service/static/dashboard.html:2609 | BLOCKING | medium | The header is delivered with both 'Mit Discord anmelden' and 'Abmelden' visible. Neither link is hidden in the markup, and the style at line 168 shows both as buttons. Only applyAuthHeader (3969-3976) hides the wrong one, after /api/auth/me has answered. | Every signed-in admin who opens /admin sees a sign-in button next to 'Abmelden' until that request answers, and the label then changes from the bare name to 'Angemeldet: …'. If the check fails with a 500 or a timeout, the sign-in button stays although the site session exists. The server already knows the session when it renders the page (web.rs:761-771). The lines are older than this change, but the page belongs to it.
FIXED: #1
FIXED: #2
FIXED: #3
FIXED: #4
FIXED: #5
FIXED: #6
FIXED: #7
FIXED: #8
FIXED: #9
STILL: #10
FIXED: #11
FIXED: #12
FIXED: #13
FIXED: #14
FIXED: #15
FIXED: #16
FIXED: #17
FIXED: #18
FIXED: #19
FIXED: #20
FIXED: #21
FIXED: #22
FIXED: #23
FIXED: #24
FIXED: #25
HOOK-TWIN: rust/crates/dl-dashboard/src/web.rs:742 | same token `{{DISCORD_LOGIN_URL}}` as service/static/dashboard.html:2609
