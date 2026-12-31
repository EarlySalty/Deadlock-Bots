use axum::extract::Path;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};

macro_rules! font {
    ($kind:literal, $file:literal) => {
        (
            $kind,
            include_bytes!(concat!("../../../../service/static/fonts/", $file)).as_slice(),
        )
    };
}

pub async fn serve(Path(name): Path<String>) -> Response {
    let (content_type, bytes) = match name.as_str() {
        "barlow-condensed-bold.ttf" => font!("font/ttf", "barlow-condensed-bold.ttf"),
        "manrope-latin.woff2" => font!("font/woff2", "manrope-latin.woff2"),
        "manrope-latin-ext.woff2" => font!("font/woff2", "manrope-latin-ext.woff2"),
        "skranji-bold.ttf" => font!("font/ttf", "skranji-bold.ttf"),
        "sora-latin.woff2" => font!("font/woff2", "sora-latin.woff2"),
        "sora-latin-ext.woff2" => font!("font/woff2", "sora-latin-ext.woff2"),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=604800"),
        ],
        bytes,
    )
        .into_response()
}
