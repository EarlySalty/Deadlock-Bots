use std::sync::Arc;
use std::time::Duration;

use base64::{engine::general_purpose, Engine as _};
use reqwest::StatusCode;
use serde_json::{json, Value};

use crate::chat_provider::{
    anbieter_hinweis, ChatMessage, ChatParams, ChatProvider, ChatProviderError, ChatResponse,
    ChatRole, TokenUsage,
};
use crate::{
    GenerateMultimodalRequest, VisionGenerator, VisionResponse, DEFAULT_MAX_OUTPUT_TOKENS,
};

pub const DEFAULT_GATEWAY_BASE_URL: &str = "http://127.0.0.1:18790/v1";
pub const GATEWAY_URL_KEY: &str = "DL_AI_GATEWAY_URL";
pub const MODERATION_IMAGE_SLOT: &str = "moderation_image";
pub const GATEWAY_PROVIDER_LABEL: &str = "dl_ai_gateway";
const SLOT_HEADER: &str = "x-dl-ai-slot";
const TIMEOUT_HEADER: &str = "x-dl-ai-timeout-ms";
const PROVIDER_TIMEOUT_HEADER: &str = "x-dl-ai-provider-timeout-ms";
const GATEWAY_IMAGES_PER_REQUEST: usize = 2;
const MAX_GATEWAY_IMAGE_BASE64_BYTES: u64 = 10_000_000;
const MAX_GATEWAY_IMAGE_BYTES: u64 = MAX_GATEWAY_IMAGE_BASE64_BYTES / 4 * 3;
const MAX_GATEWAY_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;

pub fn gateway_model_label(slot: &str) -> String {
    format!("{GATEWAY_PROVIDER_LABEL}/{slot}")
}

pub fn gateway_base_url(lookup: &impl Fn(&str) -> Option<String>) -> String {
    lookup(GATEWAY_URL_KEY)
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_GATEWAY_BASE_URL.to_string())
}

fn http_client(timeout: Duration) -> reqwest::Client {
    crate::http_client_builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default()
}

pub struct GatewayChatProvider {
    http: reqwest::Client,
    base_url: String,
    slot: String,
    limits: Option<CallLimits>,
}

#[derive(Debug, Clone, Copy)]
pub struct CallLimits {
    pub total: Duration,
    pub per_provider: Duration,
}

impl GatewayChatProvider {
    pub fn new(
        base_url: impl Into<String>,
        slot: impl Into<String>,
        timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            http: http_client(timeout),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            slot: slot.into(),
            limits: None,
        })
    }

    pub fn within(
        base_url: impl Into<String>,
        slot: impl Into<String>,
        limits: CallLimits,
    ) -> Arc<Self> {
        Arc::new(Self {
            http: http_client(limits.total),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            slot: slot.into(),
            limits: Some(limits),
        })
    }

    fn wire_body(&self, messages: &[ChatMessage], params: &ChatParams) -> Value {
        let system = params
            .system_prompt
            .iter()
            .map(String::as_str)
            .chain(
                messages
                    .iter()
                    .filter(|message| message.role == ChatRole::System)
                    .map(|message| message.content.as_str()),
            )
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let turns = messages
            .iter()
            .filter_map(|message| {
                let role = match message.role {
                    ChatRole::System => return None,
                    ChatRole::User => "user",
                    ChatRole::Assistant => "assistant",
                };
                Some(json!({"role": role, "content": [{"type": "text", "text": message.content}]}))
            })
            .collect::<Vec<_>>();
        wire_request(
            &self.slot,
            params.max_tokens.unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS),
            &system,
            turns,
        )
    }
}

fn wire_request(slot: &str, max_tokens: u32, system: &str, messages: Vec<Value>) -> Value {
    let mut body = json!({
        "slot": slot,
        "max_tokens": max_tokens,
        "messages": messages,
    });
    if !system.trim().is_empty() {
        body["system"] = json!(system);
    }
    body
}

#[async_trait::async_trait]
impl ChatProvider for GatewayChatProvider {
    async fn chat(
        &self,
        messages: &[ChatMessage],
        params: ChatParams,
    ) -> Result<ChatResponse, ChatProviderError> {
        if !messages
            .iter()
            .any(|message| message.role != ChatRole::System)
        {
            return Err(ChatProviderError::Provider(
                "Gateway-Anfrage ohne Nutzernachricht".into(),
            ));
        }
        let body = self.wire_body(messages, &params);
        let reply = post(&self.http, &self.base_url, &self.slot, self.limits, &body).await?;
        let response = reply_to_response(&reply)?;
        if params.json_mode {
            let Some(object) = json_object_text(&response.content) else {
                return Err(ChatProviderError::Provider(
                    "Gateway-Antwort enthaelt kein JSON-Objekt".into(),
                ));
            };
            return Ok(ChatResponse {
                content: object.to_string(),
                ..response
            });
        }
        Ok(response)
    }

    fn effective_model(&self, _params: &ChatParams) -> Option<String> {
        Some(gateway_model_label(&self.slot))
    }
}

async fn post(
    http: &reqwest::Client,
    base_url: &str,
    slot: &str,
    limits: Option<CallLimits>,
    body: &Value,
) -> Result<Value, ChatProviderError> {
    let mut request = http
        .post(format!("{base_url}/messages"))
        .header(SLOT_HEADER, slot);
    if let Some(limits) = limits {
        request = request
            .header(TIMEOUT_HEADER, millis(limits.total))
            .header(PROVIDER_TIMEOUT_HEADER, millis(limits.per_provider));
    }
    let response = request.json(body).send().await.map_err(|error| {
        if error.is_timeout() {
            ChatProviderError::Timeout
        } else {
            ChatProviderError::Provider(format!("Gateway nicht erreichbar (Slot {slot})"))
        }
    })?;
    let status = response.status();
    let bytes = crate::bounded_response(response, MAX_GATEWAY_RESPONSE_BYTES)
        .await
        .ok_or_else(|| {
            ChatProviderError::Provider(format!("Gateway-Antwort unlesbar (Slot {slot})"))
        })?;
    if !status.is_success() {
        return Err(status_error(status, &String::from_utf8_lossy(&bytes)));
    }
    serde_json::from_slice(&bytes).map_err(|_| {
        ChatProviderError::Provider(format!("Gateway-Antwort ist kein JSON (Slot {slot})"))
    })
}

fn millis(duration: Duration) -> String {
    duration.as_millis().max(1).to_string()
}

fn status_error(status: StatusCode, text: &str) -> ChatProviderError {
    match status {
        StatusCode::TOO_MANY_REQUESTS => ChatProviderError::RateLimit,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => ChatProviderError::Auth,
        StatusCode::GATEWAY_TIMEOUT => ChatProviderError::Timeout,
        _ => ChatProviderError::Provider(anbieter_hinweis(status.as_u16(), text)),
    }
}

fn reply_to_response(reply: &Value) -> Result<ChatResponse, ChatProviderError> {
    let content = reply
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect::<String>()
        })
        .unwrap_or_default();
    if content.trim().is_empty() {
        return Err(ChatProviderError::Provider(
            "Gateway-Antwort ohne Text".into(),
        ));
    }
    let tokens = |key: &str| {
        reply
            .get("usage")
            .and_then(|usage| usage.get(key))
            .and_then(Value::as_u64)
    };
    let prompt_tokens = tokens("input_tokens");
    let completion_tokens = tokens("output_tokens");
    Ok(ChatResponse {
        content: content.trim().to_string(),
        model: reply
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_string),
        usage: TokenUsage {
            prompt_tokens,
            completion_tokens,
            total_tokens: prompt_tokens.zip(completion_tokens).map(|(a, b)| a + b),
        },
    })
}

fn json_object_text(text: &str) -> Option<&str> {
    let open = text.find('{')?;
    let close = text.rfind('}')?;
    if close <= open {
        return None;
    }
    let candidate = &text[open..=close];
    serde_json::from_str::<Value>(candidate)
        .ok()
        .filter(Value::is_object)
        .map(|_| candidate)
}

pub struct GatewayVisionClient {
    http: reqwest::Client,
    images: reqwest::Client,
    base_url: String,
    slot: String,
}

impl GatewayVisionClient {
    pub fn new(
        base_url: impl Into<String>,
        slot: impl Into<String>,
        timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            http: http_client(timeout),
            images: http_client(timeout),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            slot: slot.into(),
        })
    }

    async fn prepare_image_blocks(&self, urls: &[String]) -> (Vec<Value>, usize) {
        if urls.is_empty() || urls.len() > GATEWAY_IMAGES_PER_REQUEST {
            return (Vec::new(), urls.len());
        }
        let mut blocks = Vec::new();
        let mut unanalysed_count = 0usize;
        for url in urls {
            if !crate::trusted_image_url(url) {
                unanalysed_count += 1;
                continue;
            }
            match download_image(&self.images, url).await {
                Some((media_type, data)) => {
                    blocks.push(json!({
                        "type": "image",
                        "source": {"type": "base64", "media_type": media_type, "data": data},
                    }));
                }
                None => {
                    unanalysed_count += 1;
                }
            }
        }
        (blocks, unanalysed_count)
    }

    async fn request_detailed(&self, request: GenerateMultimodalRequest) -> VisionResponse {
        let (mut content, unanalysed_count) = self.prepare_image_blocks(&request.image_urls).await;
        if unanalysed_count > 0 {
            tracing::warn!(
                slot = %self.slot,
                unanalysed_count,
                total = request.image_urls.len(),
                "Gateway-Vision: Bild(er) konnten nicht für die Vision-API aufbereitet werden"
            );
        }
        if content.is_empty() {
            return VisionResponse::UnanalysableInput { unanalysed_count };
        }
        content.push(json!({"type": "text", "text": request.prompt}));
        let body = wire_request(
            &self.slot,
            request
                .max_output_tokens
                .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS),
            request.system_prompt.as_deref().unwrap_or_default(),
            vec![json!({"role": "user", "content": content})],
        );
        let result = async {
            let reply = post(&self.http, &self.base_url, &self.slot, None, &body).await?;
            let response = reply_to_response(&reply)?;
            json_object_text(&response.content)
                .map(str::to_string)
                .ok_or_else(|| {
                    ChatProviderError::Provider("Gateway-Vision-Antwort ohne JSON-Objekt".into())
                })
        }
        .await;
        match result {
            Ok(text) if unanalysed_count == 0 => VisionResponse::Complete(text),
            Ok(text) => VisionResponse::Partial {
                text,
                unanalysed_count,
            },
            Err(error) => {
                tracing::warn!(slot = %self.slot, %error, "Gateway-Vision-Anfrage fehlgeschlagen");
                VisionResponse::ProviderUnavailable
            }
        }
    }
}

#[async_trait::async_trait]
impl VisionGenerator for GatewayVisionClient {
    async fn generate_multimodal(&self, request: GenerateMultimodalRequest) -> Option<String> {
        match self.request_detailed(request).await {
            VisionResponse::Complete(text) => Some(text),
            VisionResponse::Partial { .. }
            | VisionResponse::UnanalysableInput { .. }
            | VisionResponse::ProviderUnavailable => None,
        }
    }

    async fn generate_multimodal_detailed(
        &self,
        request: GenerateMultimodalRequest,
    ) -> VisionResponse {
        self.request_detailed(request).await
    }

    fn max_images_per_request(&self) -> usize {
        GATEWAY_IMAGES_PER_REQUEST
    }
}

async fn download_image(http: &reqwest::Client, url: &str) -> Option<(String, String)> {
    let source = image_source(http, url).await?;
    let (media_type, bytes) = tokio::task::spawn_blocking(move || {
        crate::vision_image::prepare_for_vision(source, MAX_GATEWAY_IMAGE_BYTES)
    })
    .await
    .ok()??;
    Some((
        media_type.to_string(),
        general_purpose::STANDARD.encode(bytes),
    ))
}

async fn image_source(http: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    let max_source = crate::vision_image::MAX_SOURCE_IMAGE_BYTES;
    if let Some(rest) = url.strip_prefix("data:") {
        let (_, data) = rest.split_once(";base64,")?;
        if data.len() as u64 > max_source.div_ceil(3) * 4 {
            return None;
        }
        return general_purpose::STANDARD.decode(data).ok();
    }
    let response = http.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let bytes = crate::bounded_response(response, max_source).await?;
    (!bytes.is_empty()).then_some(bytes)
}

pub fn gateway_vision_from_lookup(
    lookup: impl Fn(&str) -> Option<String>,
    slot: &str,
    timeout: Duration,
) -> (Arc<dyn VisionGenerator>, String) {
    let client = GatewayVisionClient::new(gateway_base_url(&lookup), slot, timeout);
    (client, gateway_model_label(slot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_chat::{ContentBlock, Message, SystemPrompt};
    use axum::extract::State;
    use axum::http::HeaderMap;
    use axum::routing::post as axum_post;
    use axum::{Json, Router};
    use std::sync::Mutex;

    type Seen = Arc<Mutex<Vec<(Option<String>, Value)>>>;

    async fn serve(status: u16, reply: Value) -> (String, Seen) {
        let seen: Seen = Arc::default();
        let app = Router::new()
            .route(
                "/v1/messages",
                axum_post(
                    move |State(seen): State<Seen>, headers: HeaderMap, Json(body): Json<Value>| {
                        let reply = reply.clone();
                        async move {
                            let slot = headers
                                .get(SLOT_HEADER)
                                .and_then(|value| value.to_str().ok())
                                .map(str::to_string);
                            seen.lock().expect("seen").push((slot, body));
                            (
                                axum::http::StatusCode::from_u16(status)
                                    .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR),
                                Json(reply),
                            )
                        }
                    },
                ),
            )
            .layer(axum::extract::DefaultBodyLimit::max(16 * 1024 * 1024))
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{address}/v1"), seen)
    }

    fn answer(text: &str) -> Value {
        json!({
            "type": "message",
            "role": "assistant",
            "model": "claude-haiku-5-5",
            "content": [{"type": "text", "text": text}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 12, "output_tokens": 5},
        })
    }

    #[tokio::test]
    async fn text_request_uses_slot_header_and_the_gateway_wire_format() {
        let (base, seen) = serve(200, answer("```json\n{\"category\":\"scam\"}\n```")).await;
        let provider = GatewayChatProvider::new(base, "moderation_text", Duration::from_secs(5));
        let response = provider
            .chat(
                &[ChatMessage::user("synthetischer Test")],
                ChatParams {
                    json_mode: true,
                    system_prompt: Some("System".into()),
                    max_tokens: Some(300),
                    ..ChatParams::default()
                },
            )
            .await
            .expect("Antwort");
        assert_eq!(response.content, "{\"category\":\"scam\"}");
        assert_eq!(response.usage.total_tokens, Some(17));
        let seen = seen.lock().expect("seen");
        let (slot, body) = &seen[0];
        assert_eq!(slot.as_deref(), Some("moderation_text"));
        assert_eq!(body["slot"], "moderation_text");
        assert_eq!(body["max_tokens"], 300);
        assert!(body.get("model").is_none());
        let system: SystemPrompt =
            serde_json::from_value(body["system"].clone()).expect("System-Prompt");
        assert_eq!(system, SystemPrompt::Text("System".into()));
        let messages: Vec<Message> =
            serde_json::from_value(body["messages"].clone()).expect("Gateway-Nachrichten");
        assert_eq!(messages.len(), 1);
    }

    #[tokio::test]
    async fn json_mode_without_json_object_is_an_error_not_a_benign_answer() {
        let (base, _) = serve(200, answer("Ich kann das nicht beurteilen.")).await;
        let provider = GatewayChatProvider::new(base, "moderation_text", Duration::from_secs(5));
        let result = provider
            .chat(
                &[ChatMessage::user("x")],
                ChatParams {
                    json_mode: true,
                    ..ChatParams::default()
                },
            )
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn gateway_failures_map_to_provider_errors() {
        let overloaded =
            json!({"type": "error", "error": {"type": "overloaded_error", "message": "busy"}});
        for (status, expected) in [
            (429, ChatProviderError::RateLimit),
            (504, ChatProviderError::Timeout),
        ] {
            let (base, _) = serve(status, overloaded.clone()).await;
            let provider = GatewayChatProvider::new(base, "faq", Duration::from_secs(5));
            let error = provider
                .chat(&[ChatMessage::user("x")], ChatParams::default())
                .await
                .expect_err("Fehler");
            assert_eq!(error, expected);
        }
        let (base, _) = serve(529, overloaded).await;
        let provider = GatewayChatProvider::new(base, "faq", Duration::from_secs(5));
        assert!(matches!(
            provider
                .chat(&[ChatMessage::user("x")], ChatParams::default())
                .await,
            Err(ChatProviderError::Provider(_))
        ));
        let unreachable =
            GatewayChatProvider::new("http://127.0.0.1:9/v1", "faq", Duration::from_secs(2));
        assert!(unreachable
            .chat(&[ChatMessage::user("x")], ChatParams::default())
            .await
            .is_err());
    }

    fn image_data_uri(format: image::ImageFormat, mime: &str) -> String {
        let mut bytes = Vec::new();
        image::DynamicImage::new_rgb8(4, 4)
            .write_to(&mut std::io::Cursor::new(&mut bytes), format)
            .expect("encode fixture");
        format!(
            "data:{mime};base64,{}",
            general_purpose::STANDARD.encode(bytes)
        )
    }

    #[tokio::test]
    async fn vision_request_sends_base64_image_blocks_the_gateway_accepts() {
        let (base, seen) = serve(200, answer("{\"category\":\"scam\",\"confidence\":0.9}")).await;
        let client = GatewayVisionClient::new(base, MODERATION_IMAGE_SLOT, Duration::from_secs(5));
        let text = client
            .generate_multimodal(GenerateMultimodalRequest {
                prompt: "Bild pruefen".into(),
                image_urls: vec![
                    image_data_uri(image::ImageFormat::Png, "image/png"),
                    image_data_uri(image::ImageFormat::Bmp, "image/bmp"),
                ],
                system_prompt: Some("System".into()),
                model: Some("ignoriert".into()),
                max_output_tokens: Some(300),
                temperature: 0.0,
            })
            .await
            .expect("Antwort");
        assert_eq!(text, "{\"category\":\"scam\",\"confidence\":0.9}");
        let seen = seen.lock().expect("seen");
        let (slot, body) = &seen[0];
        assert_eq!(slot.as_deref(), Some(MODERATION_IMAGE_SLOT));
        let messages: Vec<Message> =
            serde_json::from_value(body["messages"].clone()).expect("Gateway-Nachrichten");
        let blocks = &messages[0].content;
        assert_eq!(blocks.len(), 3);
        assert!(
            matches!(&blocks[0], ContentBlock::Image { source, .. } if source.media_type == "image/png")
        );
        assert!(
            matches!(&blocks[1], ContentBlock::Image { source, .. } if source.media_type == "image/jpeg")
        );
        assert!(matches!(&blocks[2], ContentBlock::Text { text, .. } if text == "Bild pruefen"));
    }

    #[tokio::test]
    async fn vision_without_usable_image_reports_unanalysable_input_without_calling_the_gateway() {
        let (base, seen) = serve(200, answer("{}")).await;
        let client = GatewayVisionClient::new(base, MODERATION_IMAGE_SLOT, Duration::from_secs(5));
        let wrapped = crate::usage::vision(client.clone(), "moderation_image");
        let avif = format!(
            "data:image/avif;base64,{}",
            general_purpose::STANDARD.encode(b"\0\0\0\x1cftypavif\0\0\0\0avifmif1miaf")
        );
        let heic = format!(
            "data:image/heic;base64,{}",
            general_purpose::STANDARD.encode(b"\0\0\0\x18ftypheic\0\0\0\0mif1heic")
        );
        for url in [
            "data:image/bmp;base64,AAAA".to_string(),
            avif,
            heic,
            "https://example.com/fremd.png".to_string(),
        ] {
            let detailed = wrapped
                .generate_multimodal_detailed(GenerateMultimodalRequest {
                    prompt: "p".into(),
                    image_urls: vec![url.clone()],
                    system_prompt: None,
                    model: None,
                    max_output_tokens: None,
                    temperature: 0.0,
                })
                .await;
            assert_eq!(
                detailed,
                VisionResponse::UnanalysableInput {
                    unanalysed_count: 1
                }
            );
            let legacy = client
                .generate_multimodal(GenerateMultimodalRequest {
                    prompt: "p".into(),
                    image_urls: vec![url],
                    system_prompt: None,
                    model: None,
                    max_output_tokens: None,
                    temperature: 0.0,
                })
                .await;
            assert!(legacy.is_none());
        }
        assert!(seen.lock().expect("seen").is_empty());
    }

    #[tokio::test]
    async fn mixed_usable_and_unusable_images_judge_the_usable_ones_and_report_partial() {
        let (base, seen) = serve(200, answer("{\"category\":\"scam\",\"confidence\":0.9}")).await;
        let client = GatewayVisionClient::new(base, MODERATION_IMAGE_SLOT, Duration::from_secs(5));
        let usable = image_data_uri(image::ImageFormat::Png, "image/png");
        let heic = format!(
            "data:image/heic;base64,{}",
            general_purpose::STANDARD.encode(b"\0\0\0\x18ftypheic\0\0\0\0mif1heic")
        );
        let detailed = client
            .generate_multimodal_detailed(GenerateMultimodalRequest {
                prompt: "p".into(),
                image_urls: vec![usable.clone(), heic.clone()],
                system_prompt: None,
                model: None,
                max_output_tokens: None,
                temperature: 0.0,
            })
            .await;
        assert_eq!(
            detailed,
            VisionResponse::Partial {
                text: "{\"category\":\"scam\",\"confidence\":0.9}".to_string(),
                unanalysed_count: 1,
            }
        );
        assert_eq!(seen.lock().expect("seen").len(), 1);

        // Legacy Option<String> callers still refuse partial verdicts as complete.
        let legacy = client
            .generate_multimodal(GenerateMultimodalRequest {
                prompt: "p".into(),
                image_urls: vec![usable.clone(), heic],
                system_prompt: None,
                model: None,
                max_output_tokens: None,
                temperature: 0.0,
            })
            .await;
        assert!(legacy.is_none());

        // Lists over GATEWAY_IMAGES_PER_REQUEST are rejected without calling the gateway.
        let before = seen.lock().expect("seen").len();
        let too_many = client
            .generate_multimodal_detailed(GenerateMultimodalRequest {
                prompt: "p".into(),
                image_urls: vec![usable; GATEWAY_IMAGES_PER_REQUEST + 1],
                system_prompt: None,
                model: None,
                max_output_tokens: None,
                temperature: 0.0,
            })
            .await;
        assert_eq!(
            too_many,
            VisionResponse::UnanalysableInput {
                unanalysed_count: GATEWAY_IMAGES_PER_REQUEST + 1,
            }
        );
        assert_eq!(seen.lock().expect("seen").len(), before);
        assert_eq!(client.max_images_per_request(), GATEWAY_IMAGES_PER_REQUEST);
    }

    #[tokio::test]
    async fn gateway_outage_on_usable_image_reports_provider_unavailable() {
        let (base, _) = serve(
            503,
            json!({"type": "error", "error": {"type": "overloaded_error", "message": "down"}}),
        )
        .await;
        let client = GatewayVisionClient::new(base, MODERATION_IMAGE_SLOT, Duration::from_secs(5));
        let detailed = client
            .generate_multimodal_detailed(GenerateMultimodalRequest {
                prompt: "p".into(),
                image_urls: vec![image_data_uri(image::ImageFormat::Png, "image/png")],
                system_prompt: None,
                model: None,
                max_output_tokens: None,
                temperature: 0.0,
            })
            .await;
        assert_eq!(detailed, VisionResponse::ProviderUnavailable);
    }

    #[tokio::test]
    async fn bmp_tiff_and_oversized_png_are_judged_while_heic_and_avif_are_unanalysable_not_outage()
    {
        let (base, seen) = serve(
            200,
            answer("{\"category\":\"game_related_ok\",\"confidence\":0.96}"),
        )
        .await;
        let client = GatewayVisionClient::new(base, MODERATION_IMAGE_SLOT, Duration::from_secs(5));
        let mut oversized_png_bytes = Vec::new();
        let noisy =
            image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(2200, 1400, |x, y| {
                let seed = x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503);
                let [a, b, c, _] = seed.to_le_bytes();
                image::Rgba([a, b, c, 255])
            }));
        noisy
            .write_to(
                &mut std::io::Cursor::new(&mut oversized_png_bytes),
                image::ImageFormat::Png,
            )
            .expect("encode oversized png");
        assert!(oversized_png_bytes.len() as u64 > MAX_GATEWAY_IMAGE_BYTES);
        let oversized_png = format!(
            "data:image/png;base64,{}",
            general_purpose::STANDARD.encode(oversized_png_bytes)
        );

        for uri in [
            image_data_uri(image::ImageFormat::Bmp, "image/bmp"),
            image_data_uri(image::ImageFormat::Tiff, "image/tiff"),
            oversized_png,
        ] {
            let detailed = client
                .generate_multimodal_detailed(GenerateMultimodalRequest {
                    prompt: "p".into(),
                    image_urls: vec![uri],
                    system_prompt: None,
                    model: None,
                    max_output_tokens: None,
                    temperature: 0.0,
                })
                .await;
            assert_eq!(
                detailed,
                VisionResponse::Complete(
                    "{\"category\":\"game_related_ok\",\"confidence\":0.96}".to_string()
                )
            );
        }
        assert_eq!(seen.lock().expect("seen").len(), 3);

        for uri in [
            format!(
                "data:image/heic;base64,{}",
                general_purpose::STANDARD.encode(b"\0\0\0\x18ftypheic\0\0\0\0mif1heic")
            ),
            format!(
                "data:image/avif;base64,{}",
                general_purpose::STANDARD.encode(b"\0\0\0\x1cftypavif\0\0\0\0avifmif1miaf")
            ),
        ] {
            let detailed = client
                .generate_multimodal_detailed(GenerateMultimodalRequest {
                    prompt: "p".into(),
                    image_urls: vec![uri],
                    system_prompt: None,
                    model: None,
                    max_output_tokens: None,
                    temperature: 0.0,
                })
                .await;
            assert_eq!(
                detailed,
                VisionResponse::UnanalysableInput {
                    unanalysed_count: 1
                }
            );
        }
        assert_eq!(seen.lock().expect("seen").len(), 3);
    }

    #[test]
    fn raw_image_cap_stays_inside_the_base64_limit_per_image() {
        let encoded = (MAX_GATEWAY_IMAGE_BYTES as usize).div_ceil(3) * 4;
        assert!(encoded as u64 <= MAX_GATEWAY_IMAGE_BASE64_BYTES);
        let request_images = MAX_GATEWAY_IMAGE_BASE64_BYTES * GATEWAY_IMAGES_PER_REQUEST as u64;
        assert!(request_images <= 24_000_000);
    }
}
