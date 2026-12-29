use super::*;
use crate::coaching_rework::texts;

const THREAD_HEADLINE: &str = "## Euer Coaching";

pub(super) fn opening_card(
    request: &RequestData,
    coach_id: u64,
    components: Value,
) -> Map<String, Value> {
    let header = format!(
        "{THREAD_HEADLINE}\n<@{}> mit Coach <@{coach_id}>\n{}",
        request.user_id,
        texts::THREAD_PANEL_INTRO
    );
    let blocks = vec![
        rank_line(request),
        profile_block(request),
        problems_block(request),
        texts::THREAD_PANEL_RULES.to_string(),
    ];
    card(COACHING_ACCENT_ACTIVE, header, blocks, Some(components))
}

pub(super) fn notice_card(
    accent: u64,
    text: String,
    components: Option<Value>,
) -> Map<String, Value> {
    card(accent, THREAD_HEADLINE.to_string(), vec![text], components)
}

fn card(
    accent: u64,
    header: String,
    blocks: Vec<String>,
    components: Option<Value>,
) -> Map<String, Value> {
    let mut container = vec![media_gallery(REQUEST_BANNER_FILENAME), text_display(header)];
    for block in blocks {
        container.push(separator());
        container.push(text_display(block));
    }
    if let Some(Value::Array(rows)) = components {
        container.push(separator());
        container.extend(rows);
    }
    let mut body = Map::new();
    body.insert("flags".into(), json!(COACHING_COMPONENTS_V2_FLAG));
    body.insert(
        "components".into(),
        json!([{ "type": 17, "accent_color": accent, "components": container }]),
    );
    body.insert("attachments".into(), request_attachment_refs());
    body
}

impl CoachingRequests {
    pub(super) async fn post_thread_card(
        &self,
        thread_id: u64,
        body: Map<String, Value>,
        mention_users: Vec<u64>,
    ) -> Result<(), String> {
        self.port
            .post_message(thread_id, body, request_banner_attachments(), mention_users)
            .await
            .map(|_| ())
    }

    pub(super) async fn post_thread_notice(&self, thread_id: u64, accent: u64, text: String) {
        let body = notice_card(accent, text, None);
        if let Err(err) = self.post_thread_card(thread_id, body, Vec::new()).await {
            tracing::warn!(%err, thread_id, "Coaching: Hinweis im Thread nicht gesendet");
        }
    }
}
