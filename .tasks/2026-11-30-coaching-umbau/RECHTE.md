# Discord permission diff (status: draft, awaiting owner approval)

Read live on 2026-11-30. The bot role (Deadlock Master Bot) is Administrator and needs no overwrites.

| Channel | Overwrite | Today | Planned |
|---|---|---|---|
| 🎓coaching-anfragen 1576601921542688828 | @everyone | none, so everyone can write | deny: send messages, create threads, send in threads, add reactions |
| 🎓coaching-anfragen | Coach | allow view and channel management, no send | unchanged, so coaches cannot write |
| 💬coaching-chat 1461682293105229979 | @everyone | deny send, create threads, send in threads | unchanged |
| 💬coaching-chat | Coach | allow send | allow send, send in threads |
| 💬coaching-chat | Coaching Zugriff 1371929762913587292 | allow send | allow send, send in threads |
| new 📘coach-faq in 🎓 COACHING | @everyone | | deny view |
| new 📘coach-faq | Coach | | allow view, send, read history |
| new 📘coach-faq | Community Moderator | | allow view |

"Coaching Zugriff" has no guild permissions and appears nowhere else, so keeping it until completion unlocks only writing in
💬coaching-chat and its threads. Admin roles (Owner, Moderator, Scrim/Turnier Leiter, Hidden Admin) keep writing everywhere.
