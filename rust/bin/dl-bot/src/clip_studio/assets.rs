use axum::extract::Path;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use sha2::{Digest, Sha256};

use super::{Shared, BASE};

const CSS: &str = include_str!("static/ccs.css");
const JS: &str = include_str!("static/ccs.js");

pub struct Assets {
    pub css_name: String,
    pub js_name: String,
}

fn hashed(stem: &str, ext: &str, body: &str) -> String {
    let digest = Sha256::digest(body.as_bytes());
    format!("{stem}.{}.{ext}", &hex::encode(digest)[..12])
}

impl Assets {
    pub fn new() -> Self {
        Self {
            css_name: hashed("ccs", "css", CSS),
            js_name: hashed("ccs", "js", JS),
        }
    }

    pub fn css_url(&self) -> String {
        format!("{BASE}/static/{}", self.css_name)
    }

    pub fn js_url(&self) -> String {
        format!("{BASE}/static/{}", self.js_name)
    }
}

impl Default for Assets {
    fn default() -> Self {
        Self::new()
    }
}

async fn serve(
    axum::extract::State(studio): axum::extract::State<Shared>,
    Path(name): Path<String>,
) -> Response {
    let (body, mime) = if name == studio.assets.css_name {
        (CSS, "text/css; charset=utf-8")
    } else if name == studio.assets.js_name {
        (JS, "text/javascript; charset=utf-8")
    } else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [
            (CONTENT_TYPE, mime),
            (CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        body,
    )
        .into_response()
}

pub fn router() -> Router<Shared> {
    Router::new().route(&format!("{BASE}/static/{{name}}"), get(serve))
}
