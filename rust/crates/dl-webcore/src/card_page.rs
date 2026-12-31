use std::sync::OnceLock;

use base64::Engine as _;

const CARD_STYLE: &str = r"*{box-sizing:border-box}
html{background:#101415}
body{margin:0;min-height:100vh;min-height:100svh;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:34px;padding:40px 20px;position:relative;isolation:isolate;overflow-x:hidden;color:#f7e9d5;font:400 17px/1.6 'Manrope',system-ui,'Segoe UI',sans-serif}
body::before{content:'';position:absolute;inset:62% 0 0;z-index:-1;background:#382720;clip-path:polygon(0 26px,8% 12px,17% 30px,28% 14px,41% 24px,54% 8px,70% 28px,84% 12px,95% 26px,100% 16px,100% 100%,0 100%)}
.home{margin:0;font-family:'DDC World Display','Arial Narrow',Impact,sans-serif;font-weight:700;font-size:18px;line-height:1.2;text-transform:uppercase;text-align:center}
main{position:relative;isolation:isolate;width:100%;max-width:620px;padding:52px 56px 50px;color:#101415;overflow-wrap:break-word}
main::before{content:'';position:absolute;inset:0;z-index:-1;background:#f7e9d5;border:5px solid #c9bda7;box-shadow:12px 12px 0 #0006;transform:rotate(-1deg)}
h1{margin:0 0 22px;font-family:'DDC World Display','Arial Narrow',Impact,sans-serif;font-weight:700;font-size:46px;line-height:1.08;text-transform:uppercase;text-wrap:balance;transform:rotate(-2deg);transform-origin:left center}
main p{margin:0;color:#2c2a26}
main p+p{margin-top:14px}
.actions{display:flex;flex-wrap:wrap;gap:14px;margin-top:30px}
.way,.back{display:inline-flex;align-items:center;justify-content:center;min-height:52px;padding:12px 24px;border:1px solid #101415;border-radius:2px;font-size:15px;font-weight:700;line-height:1.3;text-align:center;text-decoration:none}
.way{background:#101415;color:#f7e9d5}
.back{color:#101415}
.way:hover{background:#252a2a}
.back:hover{background:#10141514}
.way:focus-visible,.back:focus-visible{outline:3px solid #d95d2f;outline-offset:4px}
@media(max-width:600px){body{gap:26px;padding:32px 16px;font-size:16px}.home{font-size:15px}main{padding:36px 26px 34px}main::before{box-shadow:6px 6px 0 #0006}h1{font-size:min(32px,7.8vw);margin-bottom:18px}.actions{flex-direction:column;margin-top:26px}}";

pub enum CardText<'a> {
    Plain(&'a str),
    TrustedHtml(&'a str),
}

impl CardText<'_> {
    fn html(&self) -> String {
        match self {
            CardText::Plain(text) => escape_html(text),
            CardText::TrustedHtml(html) => (*html).to_string(),
        }
    }
}

pub struct CardAction<'a> {
    pub label: &'a str,
    pub href: &'a str,
}

pub struct CardPage<'a> {
    pub heading: &'a str,
    pub paragraphs: &'a [CardText<'a>],
    pub actions: &'a [CardAction<'a>],
}

impl CardPage<'_> {
    pub fn html(&self) -> String {
        let heading = escape_html(self.heading);
        let paragraphs: String = self
            .paragraphs
            .iter()
            .map(|text| format!("<p>{}</p>", text.html()))
            .collect();
        let actions = self.actions_html();
        let fonts = font_faces();
        format!(
            "<!doctype html><html lang=\"de\"><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
             <meta name=\"robots\" content=\"noindex, nofollow\">\
             <meta name=\"referrer\" content=\"no-referrer\">\
             <title>{heading} | Deutsche Deadlock Community</title>\
             <style>{fonts}{CARD_STYLE}</style></head><body>\
             <p class=\"home\">Deutsche Deadlock Community</p>\
             <main><h1>{heading}</h1>{paragraphs}{actions}</main></body></html>"
        )
    }

    fn actions_html(&self) -> String {
        if self.actions.is_empty() {
            return String::new();
        }
        let links: String = self
            .actions
            .iter()
            .enumerate()
            .map(|(index, action)| {
                let class = if index == 0 { "way" } else { "back" };
                let href = escape_html(action.href);
                let label = escape_html(action.label);
                format!("<a class=\"{class}\" href=\"{href}\">{label}</a>")
            })
            .collect();
        format!("<div class=\"actions\">{links}</div>")
    }
}

pub fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

fn font_faces() -> &'static str {
    static FACES: OnceLock<String> = OnceLock::new();
    FACES.get_or_init(|| {
        let display = font_face(
            "DDC World Display",
            "700",
            include_bytes!("../../../../service/static/fonts/ddc-world-display-caps.woff2"),
        );
        let body = font_face(
            "Manrope",
            "200 800",
            include_bytes!("../../../../service/static/fonts/manrope-latin.woff2"),
        );
        display + &body
    })
}

fn font_face(family: &str, weight: &str, woff2: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(woff2);
    format!(
        "@font-face{{font-family:'{family}';font-weight:{weight};font-display:swap;\
         src:url(data:font/woff2;base64,{encoded}) format('woff2')}}"
    )
}
