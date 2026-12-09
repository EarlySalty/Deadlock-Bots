# Register: coaching-umbau

status: aktiv (2026-11-30)

| Rolle | Bereich | Harness | Vollständige Session-ID | Ersteller-ID | Startnachweis | Modell | Worktree | Branch | HEAD | Versuch | Status | Letztes Signal |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Haupt-Orchestrator | Gesamtauftrag, Launch, Discord | T3 claudeAgent | mcp:launch:ccee5c0e6e0fa0a78d4baa92cff6810a5eaf24968f1ec265536d6fb5dbf7088e (session c2df3731-11c7-4780-89fb-6aa1908b7524) | interview session 3b2920b8-14cd-4835-9759-f0d536c30987 | handover 2026-11-30 | claude-opus-5-5 medium | ~/.worktrees/coaching-umbau-bot | feat/coaching-umbau | 461ddd88 | 1 | aktiv | 2026-11-30 |
| Teil-Orchestrator | A Bot | T3 claudeAgent | mcp:launch:289d629a5813593ae91d0e72114b686b037cf554f9379f4a72eba54b822247f1 | mcp:launch:ccee5c0e…088e | t3_thread_launch status preparing 2026-11-30 | claude-opus-5-5 medium | ~/.worktrees/coaching-umbau-bot | feat/coaching-umbau | 461ddd88 | 1 | gestartet | 2026-11-30 |
| Teil-Orchestrator | B Website, Docs | T3 claudeAgent | mcp:launch:d7073e62793bf469b110a0fdb9b9a457b22e367382b1129bad853194d971cdc4 | mcp:launch:ccee5c0e…088e | t3_thread_launch status preparing 2026-11-30 | claude-opus-5-5 medium | ~/.worktrees/coaching-umbau-web, ~/.worktrees/coaching-umbau-docs | feat/coaching-umbau, feat/coaching-so-laeufts | 8ed7f87, ade8e90 | 1 | gestartet | 2026-11-30 |

Threads launched with workspace root because `existing_worktree` was refused ("worktreePath must be one of the project's git
worktrees"); briefings pin the worktree. `t3-thread.py new` returned `create 404` on /api/orchestration/dispatch.
