use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use dl_webcore::card_page::{CardAction, CardPage, CardText};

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
        CardPage {
            heading: self.heading,
            paragraphs: &[CardText::Plain(self.message)],
            actions: &[CardAction {
                label: self.way_label,
                href: self.way_href,
            }],
        }
        .html()
    }
}
