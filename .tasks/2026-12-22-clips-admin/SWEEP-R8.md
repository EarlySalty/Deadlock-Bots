# Integrator twin sweep, round 8

Scope: `git diff origin/main...HEAD` at `e918f95fd`, whole branch, not only the fix commits.

| Class | Pattern | Members left after the fix | Verdict |
|---|---|---|---|
| Raw error text in an answer | `(err_text\|err_json\|import_error_json)(...(err\|error\|e).to_string` and `map_err(\|e\| err_...)` | 0 | fixed |
| Dropped error cause | `Err(_) =>`, `map_err(\|_\|` | 32 | exempt: 29 answer 400/404 or raise a bad-request variant, `page_data.rs:76` is a timeout warning, `oauth.rs:185` logs, `scrims.rs:105` answers 400 |
| Openable sections without a mark | `summary` rules and `::marker` | shared `summary::before` rule; no later rule overrides `list-style` or `::before` | fixed |
| Constant label merges entries | `\|\|` / `??` with a constant word in `dashboard.html` | 11 | exempt: hero list, member search and scrim need carry a number or slot next to the label, member lists carry the id in the label, `LEAVE`/`membership_status` map all server values, the rest are single elements |

`visual_brain.rs` `read_game_status(...).ok()` drops the cause of an optional block inside a 200 answer. Unchanged behaviour from `main`, not a 5xx answer, left as it is.
