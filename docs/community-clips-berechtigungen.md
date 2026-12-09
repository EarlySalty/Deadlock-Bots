# Community Clip Studio permissions

Routes the Clip Studio pages rely on but do not serve (login, brand assets, join page, the `/community-clips*` proxy) are listed with evidence in [community-clips-externe-routen.md](community-clips-externe-routen.md).

- YouTube connect (owner decision 2026-12-07): `publish` may connect a YouTube channel when the guild has none; replacing or disconnecting an active connection needs the owner-only `targets.manage` or being the person who connected it, checked when the flow starts and again inside the storing transaction.
