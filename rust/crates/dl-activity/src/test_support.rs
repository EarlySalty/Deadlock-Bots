pub async fn load_dm_suppression_keys(pool: &sqlx::PgPool) {
    let _ =
        dl_central_db::dm_optout::initialize_suppression_keys(&format!("1;1:{}", "11".repeat(32)));
    dl_central_db::dm_optout::register_suppression_policy(pool)
        .await
        .expect("suppression policy");
}
