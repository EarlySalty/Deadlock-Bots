# Timers must keep running after a user manager restart

Goal: the user timers of this repo keep running after a systemd user manager restart.

Boundaries: repo unit files only. No live install, no merge. `dl-insights-sync` stays untouched.

Acceptance: no timer in the repo depends on `OnUnitActiveSec`/`OnUnitInactiveSec`; `systemd-analyze verify` and `systemd-analyze calendar` pass for the changed schedules.

## Cause

1. Mechanism: a timer with only `OnBootSec` plus `OnUnitActiveSec` has no next elapse once the boot trigger is consumed and its service never ran in the current manager. It stays `elapsed` with `NextElapse=infinity`. Reproduced live on 2026-12-25 (`dl-community-points-sync` stood still for days, orchestrator evidence).
2. Why possible: the recurring schedule was relative to the service's last activation, which the manager forgets on restart. `Persistent=true` only affects `OnCalendar`, so it did not help.
3. Why unnoticed: an elapsed timer is not a failed unit, so no failure is raised.
4. Same pattern: in this repo only `dl-community-points-sync.timer` and `dl-repostats.timer`. Outside the repo, enabled user timers with the pattern: `plasma-monitor-reaper`, `ra-reaper`, `rust-cache-pressure`, `sccache-watchdog`, `test-container-waechter`.

## Notes

`dl-repostats` rebuilds and overwrites its whole artifact from git history on every run, so a missed run needs no catch-up and `Persistent` is dropped.

The schedules stated in unit descriptions and docs stay true.
