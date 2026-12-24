# Community Clip Studio permissions

Routes the Clip Studio pages rely on but do not serve (login, brand assets, join page, the `/community-clips*` proxy) are listed with evidence in [community-clips-externe-routen.md](community-clips-externe-routen.md).

## Roles

Every signed-in guild member gets exactly one role, resolved in `Role::resolve` (`rust/crates/dl-clip-studio/src/model.rs`) in this order:

| Role | Who | Allowed actions |
|---|---|---|
| Owner | the guild owner | everything |
| Cutter | members with the cutter role | everything except changing the settings |
| Mod | members with the mod role | submit clips, vote, view the clip pool, moderate clips |
| Member | every other guild member | submit clips, vote |

The actions map to the studio as follows: moderate is releasing and blocking clips; build project covers projects and clip notes; export is the ZIP export; publish is the final video upload, scheduling, and discarding a private or scheduled publication that no longer passes the publication check; configure is the settings page.

## Where the roles are set

The owner picks the cutter role and the mod role on `/community-clips/studio/einstellungen`. Without a configured role nobody holds it, so only the owner can build, export and publish until a cutter role is set.

## YouTube

The studio does not store or manage a YouTube connection. Uploads and visibility changes go through the Twitch-Bot service (`runtime.clip_studio.tb_api_base`); publishing is offered only while that service is configured.
