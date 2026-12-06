use dl_community::community_clips_discord as c;
use dl_discord::InteractionRouter;
use sqlx::PgPool;

pub fn register_c(router: &mut InteractionRouter, pool: PgPool) {
    c::native_handler::register(router, c::pg_authority::PgSettings(pool));
}
