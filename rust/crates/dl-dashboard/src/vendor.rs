use axum::http::header;
use axum::response::IntoResponse;

pub async fn chart_library() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=604800"),
        ],
        include_str!("../../../../service/static/vendor/chart-4.4.6.umd.min.js"),
    )
}
