use std::sync::OnceLock;

use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;

use crate::web::html_escape_attr;

pub(crate) const COMMUNITY_URL: &str = "https://deutsche-deadlock-community.de/";

pub(crate) struct ErrorPage<'a> {
    pub status: u16,
    pub heading: &'a str,
    pub message: &'a str,
    pub way_label: &'a str,
    pub way_href: &'a str,
}

impl ErrorPage<'_> {
    pub(crate) fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (
            status,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
                (header::REFERRER_POLICY, "no-referrer"),
            ],
            self.html(),
        )
            .into_response()
    }

    fn html(&self) -> String {
        let heading = html_escape_attr(self.heading);
        let message = html_escape_attr(self.message);
        let label = html_escape_attr(self.way_label);
        let href = html_escape_attr(self.way_href);
        let font = font_face();
        format!(
            "<!doctype html><html lang=\"de\"><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
             <meta name=\"robots\" content=\"noindex\">\
             <title>{heading} | Deutsche Deadlock Community</title><style>\
             {font}\
             *{{box-sizing:border-box}}\
             html{{background:#0e0d0b}}\
             body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;\
             padding:24px 16px;background:#0e0d0b;color:#ece6da;line-height:1.55;\
             font-family:'Manrope',system-ui,sans-serif}}\
             main{{width:100%;max-width:480px;background:#1a1815;border:1px solid rgba(205,168,92,.34);\
             border-radius:14px;padding:28px 24px;overflow-wrap:anywhere}}\
             .brand{{margin:0 0 16px;font-size:12px;font-weight:700;letter-spacing:.12em;\
             text-transform:uppercase;color:#cfa85c}}\
             h1{{margin:0 0 10px;font-size:24px;line-height:1.25;font-weight:800}}\
             p{{margin:0;font-size:15px}}\
             .way{{display:inline-flex;align-items:center;justify-content:center;min-height:44px;\
             margin-top:22px;padding:10px 20px;border-radius:10px;background:#cfa85c;color:#0e0d0b;\
             font-size:14px;font-weight:700;text-decoration:none}}\
             .way:focus-visible{{outline:2px solid #e0bc73;outline-offset:2px}}\
             @media(max-width:480px){{main{{padding:22px 18px}}.way{{width:100%}}}}\
             </style></head><body><main>\
             <p class=\"brand\">Deutsche Deadlock Community</p>\
             <h1>{heading}</h1><p>{message}</p>\
             <a class=\"way\" href=\"{href}\">{label}</a>\
             </main></body></html>"
        )
    }
}

fn font_face() -> &'static str {
    static FACE: OnceLock<String> = OnceLock::new();
    FACE.get_or_init(|| {
        let encoded = base64::engine::general_purpose::STANDARD.encode(include_bytes!(
            "../../../../service/static/fonts/manrope-latin.woff2"
        ));
        format!(
            "@font-face{{font-family:'Manrope';font-weight:200 800;font-display:swap;\
             src:url(data:font/woff2;base64,{encoded}) format('woff2')}}"
        )
    })
}
