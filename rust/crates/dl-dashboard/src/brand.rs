use axum::extract::Path;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};

macro_rules! brand {
    ($kind:literal, $file:literal) => {
        (
            $kind,
            include_bytes!(concat!("../../../../service/static/brand/", $file)).as_slice(),
        )
    };
}

pub async fn serve(Path(name): Path<String>) -> Response {
    let (content_type, bytes) = match name.as_str() {
        "alley-1920.webp" => brand!("image/webp", "alley-1920.webp"),
        "grain.svg" => brand!("image/svg+xml", "grain.svg"),
        "logo-192.png" => brand!("image/png", "logo-192.png"),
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
