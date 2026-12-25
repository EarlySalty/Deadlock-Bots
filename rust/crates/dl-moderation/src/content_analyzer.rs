use std::sync::Arc;

use crate::content_verifier::ContentVerifier;
use crate::moderation_verdict::{
    parse_content_analysis, ContentAnalysis, ModerationCategory, ModerationVerdict,
    VerificationDecision,
};

#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    pub(crate) struct LogCapture {
        bytes: Arc<Mutex<Vec<u8>>>,
    }

    impl LogCapture {
        pub(crate) fn text(&self) -> String {
            String::from_utf8_lossy(&self.bytes.lock().expect("log capture")).to_string()
        }
    }

    pub(crate) struct LogCaptureWriter {
        bytes: Arc<Mutex<Vec<u8>>>,
    }

    impl std::io::Write for LogCaptureWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.bytes
                .lock()
                .expect("log capture")
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogCapture {
        type Writer = LogCaptureWriter;

        fn make_writer(&'a self) -> Self::Writer {
            LogCaptureWriter {
                bytes: self.bytes.clone(),
            }
        }
    }
}

pub const ANALYZER_SYSTEM_PROMPT: &str = r#"Du bist ein Discord-Moderations-Analyzer für einen Gaming-Server.
Analysiere Text und Bilder knapp und konservativ.
Gib eine Kategorie, Confidence und eine kurze Begründung auf Deutsch zurück.
Flagge nur echte Risiken; normaler Gaming-Trash-Talk und harmlose Meldungen sollen game_related_ok oder ragebait_ok sein.
Ein normales Bild, ein Screenshot, ein Social-Media-Post, ein Meme, eine News-Grafik oder ein Gaming-Bild ist für sich kein Scam oder Account-Takeover.
Wichtig: Das Screenshot-Format macht schädlichen Inhalt nicht harmlos. Sichtbare Fake-Giveaways, Promi-Impersonation, Krypto-/Casino-Boni, Promo-Codes, garantierte Gewinne oder Auszahlungsversprechen sind als scam zu klassifizieren, wenn die Nachricht sie selbst bewirbt und kein sichtbarer Reporting-/Warnkontext sie klar einordnet.
Kategorie und Begründung müssen logisch zusammenpassen. Wenn deine Begründung einen tatsächlichen Scam, Betrugsversuch oder Phishing-Inhalt beschreibt, darf category nicht other sein.
Helden-, Rollen-, Rank- oder Spielergruppen-Spott im Spielkontext ist Trash-Talk/Ragebait, nicht harassment oder hate_speech.
Antworte ausschließlich als JSON:
{"category":"scam|csam|nsfw_explicit|harassment|hate_speech|ragebait_ok|game_related_ok|other","confidence":0.0,"reason":"kurz auf Deutsch"}"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModerationInput {
    pub content: String,
    pub image_urls: Vec<String>,
}

impl ModerationInput {
    pub fn new(content: impl Into<String>, image_urls: Vec<String>) -> Self {
        Self {
            content: content.into(),
            image_urls,
        }
    }

    pub fn text(content: impl Into<String>) -> Self {
        Self::new(content, Vec::new())
    }

    pub fn is_image_only(&self) -> bool {
        self.content.trim().is_empty() && !self.image_urls.is_empty()
    }

    pub fn has_text(&self) -> bool {
        !self.content.trim().is_empty()
    }

    pub fn prompt_text(&self) -> String {
        let content = self.content.trim();
        if content.is_empty() && !self.image_urls.is_empty() {
            "[Bild ohne Text]".to_string()
        } else {
            content.to_string()
        }
    }

    pub fn trigger_preview(&self) -> String {
        let mut trigger = self.prompt_text();
        if !self.image_urls.is_empty() {
            if !trigger.is_empty() {
                trigger.push('\n');
            }
            trigger.push_str(
                &self
                    .image_urls
                    .iter()
                    .take(3)
                    .map(|url| {
                        if url.starts_with("data:") {
                            "[eingebettetes Bild]".to_string()
                        } else {
                            url.clone()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        trigger.chars().take(900).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentAnalyzerConfig {
    pub text_model: String,
    pub image_model: String,
}

impl Default for ContentAnalyzerConfig {
    fn default() -> Self {
        Self {
            text_model: dl_ai::DEFAULT_FIREWORKS_MODEL.to_string(),
            image_model: dl_ai::DEFAULT_OPENAI_MODEL.to_string(),
        }
    }
}

#[derive(Clone)]
pub struct ContentAnalyzer {
    text: Arc<dyn dl_ai::TextGenerator>,
    vision: Option<Arc<dyn dl_ai::VisionGenerator>>,
    config: ContentAnalyzerConfig,
}

impl ContentAnalyzer {
    pub fn new(
        text: Arc<dyn dl_ai::TextGenerator>,
        vision: Option<Arc<dyn dl_ai::VisionGenerator>>,
        config: ContentAnalyzerConfig,
    ) -> Self {
        Self {
            text,
            vision,
            config,
        }
    }

    pub async fn analyze(&self, input: &ModerationInput) -> ContentAnalysis {
        self.analyze_modal(input).await.0.analysis
    }

    async fn analyze_modal(&self, input: &ModerationInput) -> (ModalAnalysis, bool) {
        let mut analyses = Vec::new();
        let mut image_high_damage = false;

        if input.has_text() {
            let prompt = analyzer_prompt("text", input.content.trim(), 0);
            let raw = self
                .text
                .generate_text(dl_ai::GenerateRequest {
                    prompt,
                    system_prompt: Some(ANALYZER_SYSTEM_PROMPT.to_string()),
                    model: Some(self.config.text_model.clone()),
                    max_output_tokens: Some(300),
                    reasoning_effort: None,
                    temperature: 0.0,
                })
                .await;
            if raw.is_none() {
                log_provider_failure(input, "text", &self.config.text_model);
            }
            analyses.push(ModalAnalysis {
                analysis: parse_content_analysis(raw.as_deref()),
                modality: AnalysisModality::Text,
            });
        }

        if !input.image_urls.is_empty() {
            let analysis = self.analyze_images(input).await;
            if analysis.is_unavailable() {
                log_provider_failure(input, "image", &self.config.image_model);
            } else if analysis.is_unanalysable_input() {
                tracing::warn!(
                    input = %input.trigger_preview(),
                    reason = "unanalysable_image_input",
                    model = %self.config.image_model,
                    "Moderation: Bilder konnten für die Vision-KI nicht aufbereitet werden"
                );
            } else if analysis.category.is_high_damage() {
                image_high_damage = true;
            }
            analyses.push(ModalAnalysis {
                analysis,
                modality: AnalysisModality::Image,
            });
        }

        let selected = analyses
            .into_iter()
            .reduce(choose_more_severe)
            .unwrap_or(ModalAnalysis {
                analysis: parse_content_analysis(None),
                modality: AnalysisModality::Text,
            });
        (selected, image_high_damage)
    }
}

pub(crate) const MAX_JUDGED_IMAGES: usize = 40;

pub(crate) fn vision_batches<'a>(
    vision: &dyn dl_ai::VisionGenerator,
    urls: &'a [String],
) -> (std::slice::Chunks<'a, String>, usize) {
    let judged_len = urls.len().min(MAX_JUDGED_IMAGES);
    let overflow = urls.len() - judged_len;
    (
        urls[..judged_len].chunks(vision.max_images_per_request().max(1)),
        overflow,
    )
}

impl ContentAnalyzer {
    async fn analyze_images(&self, input: &ModerationInput) -> ContentAnalysis {
        let Some(vision) = &self.vision else {
            return parse_content_analysis(None);
        };
        let (batches, mut unanalysed_count) = vision_batches(vision.as_ref(), &input.image_urls);
        let mut judged: Option<ModalAnalysis> = None;
        for batch in batches {
            let response = vision
                .generate_multimodal_detailed(dl_ai::GenerateMultimodalRequest {
                    prompt: analyzer_prompt("image", &input.prompt_text(), batch.len()),
                    image_urls: batch.to_vec(),
                    system_prompt: Some(ANALYZER_SYSTEM_PROMPT.to_string()),
                    model: Some(self.config.image_model.clone()),
                    max_output_tokens: Some(300),
                    temperature: 0.0,
                })
                .await;
            let raw = match response {
                dl_ai::VisionResponse::Complete(text) => Some(text),
                dl_ai::VisionResponse::Partial {
                    text,
                    unanalysed_count: missed,
                } => {
                    unanalysed_count += missed;
                    Some(text)
                }
                dl_ai::VisionResponse::UnanalysableInput {
                    unanalysed_count: missed,
                } => {
                    unanalysed_count += missed.max(1);
                    continue;
                }
                dl_ai::VisionResponse::ProviderUnavailable => None,
            };
            let analysis = parse_content_analysis(raw.as_deref());
            if analysis.is_unavailable() || analysis.category.is_high_damage() {
                return analysis;
            }
            let batch = ModalAnalysis {
                analysis,
                modality: AnalysisModality::Image,
            };
            judged = Some(match judged {
                Some(current) => choose_more_severe(current, batch),
                None => batch,
            });
        }
        if unanalysed_count > 0 {
            return ContentAnalysis::unanalysable_image_input(unanalysed_count);
        }
        judged.map_or_else(|| parse_content_analysis(None), |judged| judged.analysis)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnalysisModality {
    Text,
    Image,
}

#[derive(Debug, Clone)]
struct ModalAnalysis {
    analysis: ContentAnalysis,
    modality: AnalysisModality,
}

#[derive(Debug, Clone)]
pub(crate) struct ContentModerationEvaluation {
    pub analysis: ContentAnalysis,
    pub verdict: Option<ModerationVerdict>,
    pub image_modality_high_damage: bool,
}

fn log_provider_failure(input: &ModerationInput, modality: &str, model: &str) {
    let input = input.trigger_preview();
    let verdict = "error";
    let reason = "provider_timeout_or_error";
    tracing::error!(
        input = %input,
        verdict = %verdict,
        reason = %reason,
        modality,
        model,
        "Moderation: Analyzer ohne Provider-Antwort"
    );
}

fn analyzer_prompt(modality: &str, message: &str, image_count: usize) -> String {
    serde_json::json!({
        "modality": modality,
        "message": message,
        "image_count": image_count,
    })
    .to_string()
}

fn choose_more_severe(left: ModalAnalysis, right: ModalAnalysis) -> ModalAnalysis {
    if is_more_severe(&right, &left) {
        right
    } else {
        left
    }
}

fn is_more_severe(candidate: &ModalAnalysis, current: &ModalAnalysis) -> bool {
    let candidate_unavailable = candidate.analysis.is_unavailable();
    let current_unavailable = current.analysis.is_unavailable();
    if candidate_unavailable != current_unavailable {
        let other = if candidate_unavailable {
            current
        } else {
            candidate
        };
        if other.analysis.is_unanalysable_input() {
            return candidate_unavailable;
        }
        return !candidate_unavailable == answer_outweighs_failure(other);
    }

    let candidate_unanalysable = candidate.analysis.is_unanalysable_input();
    let current_unanalysable = current.analysis.is_unanalysable_input();
    if candidate_unanalysable != current_unanalysable {
        let answered = if candidate_unanalysable {
            current
        } else {
            candidate
        };
        return !candidate_unanalysable == answered.analysis.category.is_high_damage();
    }

    let candidate_tier = category_tier(&candidate.analysis.category);
    let current_tier = category_tier(&current.analysis.category);
    if candidate_tier != current_tier {
        return candidate_tier > current_tier;
    }
    if candidate.analysis.confidence != current.analysis.confidence {
        return candidate.analysis.confidence > current.analysis.confidence;
    }
    matches!(candidate.modality, AnalysisModality::Text)
        && matches!(current.modality, AnalysisModality::Image)
}

fn answer_outweighs_failure(answered: &ModalAnalysis) -> bool {
    matches!(answered.modality, AnalysisModality::Image)
        || answered.analysis.category.is_high_damage()
}

fn category_tier(category: &ModerationCategory) -> u8 {
    if category.is_high_damage() {
        3
    } else if matches!(
        category,
        ModerationCategory::Harassment | ModerationCategory::HateSpeech
    ) {
        2
    } else if category.is_harmless() {
        0
    } else {
        1
    }
}

#[derive(Clone)]
pub struct ContentModerationPipeline {
    analyzer: ContentAnalyzer,
    verifier: ContentVerifier,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SingleImageConfirmOutcome {
    Confirmed(ModerationCategory),
    NotHighDamage,
    ProviderUnavailable,
}

impl ContentModerationPipeline {
    pub fn new(analyzer: ContentAnalyzer, verifier: ContentVerifier) -> Self {
        Self { analyzer, verifier }
    }

    pub(crate) async fn evaluate_behavior_trigger(
        &self,
        input: &ModerationInput,
        behavior_trigger: &str,
    ) -> ContentModerationEvaluation {
        let (modal, image_modality_high_damage) = self.analyzer.analyze_modal(input).await;
        let analysis = modal.analysis;
        let verification = if analysis.is_unavailable() {
            VerificationDecision::skipped_because_analysis_unavailable(&analysis)
        } else if analysis.is_unanalysable_input() {
            VerificationDecision::skipped_because_input_unanalysable(&analysis)
        } else {
            self.verifier
                .verify_behavior_trigger(input, &analysis, behavior_trigger)
                .await
        };
        ContentModerationEvaluation {
            analysis: analysis.clone(),
            verdict: Some(ModerationVerdict {
                analysis,
                verification,
                trigger: input.trigger_preview(),
            }),
            image_modality_high_damage,
        }
    }

    pub(crate) async fn confirm_single_image_high_damage(
        &self,
        image_source: &str,
        min_confidence: f64,
    ) -> SingleImageConfirmOutcome {
        let input = ModerationInput::new(String::new(), vec![image_source.to_string()]);
        let analysis = self.analyzer.analyze(&input).await;
        if analysis.is_unavailable() {
            return SingleImageConfirmOutcome::ProviderUnavailable;
        }
        if analysis.is_unanalysable_input()
            || !analysis.category.is_high_damage()
            || analysis.confidence < min_confidence
        {
            return SingleImageConfirmOutcome::NotHighDamage;
        }
        let verification = self
            .verifier
            .verify_behavior_trigger(&input, &analysis, "image_hash_confirm")
            .await;
        if verification.is_unavailable() {
            return SingleImageConfirmOutcome::ProviderUnavailable;
        }
        if verification.confirmed
            && verification.category.is_high_damage()
            && verification.category == analysis.category
            && verification.confidence >= min_confidence
        {
            SingleImageConfirmOutcome::Confirmed(verification.category)
        } else {
            SingleImageConfirmOutcome::NotHighDamage
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content_analyzer::test_support::LogCapture;
    use crate::content_verifier::{ContentVerifier, ContentVerifierConfig};
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[derive(Default)]
    struct RecordingText {
        responses: Mutex<Vec<String>>,
        models: Mutex<Vec<Option<String>>>,
    }

    #[async_trait::async_trait]
    impl dl_ai::TextGenerator for RecordingText {
        async fn generate_text(&self, request: dl_ai::GenerateRequest) -> Option<String> {
            self.models.lock().await.push(request.model);
            self.responses.lock().await.pop()
        }
    }

    #[derive(Default)]
    struct RecordingVision {
        responses: Mutex<Vec<String>>,
        models: Mutex<Vec<Option<String>>>,
        image_counts: Mutex<Vec<usize>>,
    }

    #[async_trait::async_trait]
    impl dl_ai::VisionGenerator for RecordingVision {
        async fn generate_multimodal(
            &self,
            request: dl_ai::GenerateMultimodalRequest,
        ) -> Option<String> {
            self.image_counts
                .lock()
                .await
                .push(request.image_urls.len());
            self.models.lock().await.push(request.model);
            self.responses.lock().await.pop()
        }
    }

    #[tokio::test]
    async fn analyzer_routes_text_to_fireworks_text_model() {
        let text = Arc::new(RecordingText::default());
        let vision = Arc::new(RecordingVision::default());
        text.responses
            .lock()
            .await
            .push(r#"{"category":"scam","confidence":0.7,"reason":"Verdacht"}"#.to_string());
        let analyzer = ContentAnalyzer::new(
            text.clone(),
            Some(vision.clone()),
            ContentAnalyzerConfig {
                text_model: dl_ai::DEFAULT_FIREWORKS_MODEL.to_string(),
                image_model: "gpt-5.4-nano".to_string(),
            },
        );

        let result = analyzer.analyze(&ModerationInput::text("hi")).await;

        assert_eq!(result.category.as_label(), "scam");
        assert_eq!(
            text.models.lock().await.as_slice(),
            &[Some(dl_ai::DEFAULT_FIREWORKS_MODEL.to_string())]
        );
        assert!(vision.models.lock().await.is_empty());
    }

    #[tokio::test]
    async fn analyzer_logs_missing_provider_response_as_error() {
        let capture = LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_ansi(false)
            .without_time()
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);
        let analyzer = ContentAnalyzer::new(
            Arc::new(RecordingText::default()),
            None,
            ContentAnalyzerConfig::default(),
        );

        let result = analyzer
            .analyze(&ModerationInput::text("free crypto"))
            .await;
        drop(guard);

        assert_eq!(result.category, ModerationCategory::Other);
        assert_eq!(result.reason, "parse_error");
        let logs = capture.text();
        assert!(logs.contains("ERROR"), "{logs}");
        assert!(logs.contains("input=free crypto"), "{logs}");
        assert!(logs.contains("verdict=error"), "{logs}");
        assert!(logs.contains("reason=provider_timeout_or_error"), "{logs}");
    }

    #[tokio::test]
    async fn answered_modality_wins_over_a_failed_one() {
        let text = Arc::new(RecordingText::default());
        let vision = Arc::new(RecordingVision::default());
        vision.responses.lock().await.push(
            r#"{"category":"game_related_ok","confidence":0.9,"reason":"Spielszene"}"#.to_string(),
        );
        let analyzer = ContentAnalyzer::new(
            text.clone(),
            Some(vision.clone()),
            ContentAnalyzerConfig::default(),
        );
        let input = ModerationInput::new("schaut mal", vec!["https://example.test/i.png".into()]);

        let only_image = analyzer.analyze(&input).await;
        assert_eq!(only_image.category, ModerationCategory::GameRelatedOk);

        text.responses
            .lock()
            .await
            .push(r#"{"category":"scam","confidence":0.8,"reason":"Bonus"}"#.to_string());
        let only_text = analyzer.analyze(&input).await;
        assert_eq!(only_text.category, ModerationCategory::Scam);

        text.responses.lock().await.push(
            r#"{"category":"game_related_ok","confidence":0.9,"reason":"Text harmlos"}"#
                .to_string(),
        );
        let images_unjudged = analyzer.analyze(&input).await;
        assert!(images_unjudged.is_unavailable());

        let none = analyzer.analyze(&input).await;
        assert!(none.is_unavailable());
    }

    #[tokio::test]
    async fn analyzer_routes_images_to_openai_vision_model() {
        let text = Arc::new(RecordingText::default());
        let vision = Arc::new(RecordingVision::default());
        vision
            .responses
            .lock()
            .await
            .push(r#"{"category":"nsfw_explicit","confidence":0.8,"reason":"Bild"}"#.to_string());
        let analyzer = ContentAnalyzer::new(
            text.clone(),
            Some(vision.clone()),
            ContentAnalyzerConfig {
                text_model: dl_ai::DEFAULT_FIREWORKS_MODEL.to_string(),
                image_model: "gpt-5.4-nano".to_string(),
            },
        );

        let result = analyzer
            .analyze(&ModerationInput::new(
                "",
                vec!["https://example.test/i.png".to_string()],
            ))
            .await;

        assert_eq!(result.category.as_label(), "nsfw_explicit");
        assert!(text.models.lock().await.is_empty());
        assert_eq!(
            vision.models.lock().await.as_slice(),
            &[Some("gpt-5.4-nano".to_string())]
        );
    }

    #[tokio::test]
    async fn analyzer_routes_mixed_text_and_images_through_both_modalities() {
        let text = Arc::new(RecordingText::default());
        let vision = Arc::new(RecordingVision::default());
        text.responses
            .lock()
            .await
            .push(r#"{"category":"scam","confidence":0.91,"reason":"Text"}"#.to_string());
        vision
            .responses
            .lock()
            .await
            .push(r#"{"category":"harassment","confidence":0.99,"reason":"Bild"}"#.to_string());
        let analyzer = ContentAnalyzer::new(
            text.clone(),
            Some(vision.clone()),
            ContentAnalyzerConfig {
                text_model: dl_ai::DEFAULT_FIREWORKS_MODEL.to_string(),
                image_model: "gpt-5.4-nano".to_string(),
            },
        );

        let result = analyzer
            .analyze(&ModerationInput::new(
                "free crypto",
                vec!["https://example.test/i.png".to_string()],
            ))
            .await;

        assert_eq!(result.category.as_label(), "scam");
        assert_eq!(
            text.models.lock().await.as_slice(),
            &[Some(dl_ai::DEFAULT_FIREWORKS_MODEL.to_string())]
        );
        assert_eq!(
            vision.models.lock().await.as_slice(),
            &[Some("gpt-5.4-nano".to_string())]
        );
    }

    #[tokio::test]
    async fn behavior_trigger_always_runs_image_verifier_even_after_harmless_analysis() {
        let text = Arc::new(RecordingText::default());
        let vision = Arc::new(RecordingVision::default());
        vision.responses.lock().await.push(
            r#"{"category":"game_related_ok","confidence":0.99,"reason":"Normaler Ranked-Screenshot"}"#
                .to_string(),
        );
        let verifier_text = Arc::new(RecordingText::default());
        let verifier_vision = Arc::new(RecordingVision::default());
        verifier_vision.responses.lock().await.push(
            r#"{"confirmed":false,"category":"other","confidence":0.99,"reason":"Kein Scam sichtbar"}"#
                .to_string(),
        );
        let pipeline = ContentModerationPipeline::new(
            ContentAnalyzer::new(
                text,
                Some(vision.clone()),
                ContentAnalyzerConfig {
                    text_model: dl_ai::DEFAULT_FIREWORKS_MODEL.to_string(),
                    image_model: "gpt-5.4-nano".to_string(),
                },
            ),
            ContentVerifier::new(
                verifier_text.clone(),
                Some(verifier_vision.clone()),
                ContentVerifierConfig {
                    model: "gpt-5.4-nano".to_string(),
                },
            ),
        );

        let result = pipeline
            .evaluate_behavior_trigger(
                &ModerationInput::new(
                    "",
                    vec![
                        "https://example.test/ranked-1.png".to_string(),
                        "https://example.test/ranked-2.png".to_string(),
                    ],
                ),
                "account_takeover",
            )
            .await;

        let verdict = result
            .verdict
            .expect("behavior trigger needs verifier verdict");
        assert_eq!(verdict.analysis.category.as_label(), "game_related_ok");
        assert!(!verdict.verification.confirmed);
        assert_eq!(verdict.verification.category.as_label(), "other");
        assert_eq!(vision.image_counts.lock().await.as_slice(), &[2]);
        assert_eq!(
            verifier_vision.models.lock().await.as_slice(),
            &[Some("gpt-5.4-nano".to_string())]
        );
        assert_eq!(verifier_vision.image_counts.lock().await.as_slice(), &[2]);
        assert!(verifier_text.models.lock().await.is_empty());
    }

    #[tokio::test]
    async fn behavior_trigger_keeps_structured_verdict_without_consistency_retry() {
        let text = Arc::new(RecordingText::default());
        let vision = Arc::new(RecordingVision::default());
        vision.responses.lock().await.push(
            r#"{"category":"other","confidence":0.92,"reason":"Kein Phishing und kein Scam-Muster, normaler Gameplay-Screenshot"}"#
                .to_string(),
        );
        let verifier_text = Arc::new(RecordingText::default());
        let verifier_vision = Arc::new(RecordingVision::default());
        verifier_vision.responses.lock().await.push(
            r#"{"confirmed":false,"category":"other","confidence":0.90,"reason":"Kein sichtbarer Scam, kein Phishing, nur Gameplay"}"#
                .to_string(),
        );
        let pipeline = ContentModerationPipeline::new(
            ContentAnalyzer::new(
                text.clone(),
                Some(vision.clone()),
                ContentAnalyzerConfig {
                    text_model: dl_ai::DEFAULT_FIREWORKS_MODEL.to_string(),
                    image_model: "gpt-5.4-nano".to_string(),
                },
            ),
            ContentVerifier::new(
                verifier_text.clone(),
                Some(verifier_vision.clone()),
                ContentVerifierConfig {
                    model: "gpt-5.4-nano".to_string(),
                },
            ),
        );

        let result = pipeline
            .evaluate_behavior_trigger(
                &ModerationInput::new("", vec!["https://example.test/gameplay.png".to_string()]),
                "account_takeover",
            )
            .await;

        let verdict = result.verdict.expect("behavior verifier verdict");
        assert_eq!(verdict.analysis.category.as_label(), "other");
        assert!(!verdict.verification.confirmed);
        assert_eq!(verdict.verification.category.as_label(), "other");
        assert_eq!(vision.image_counts.lock().await.as_slice(), &[1]);
        assert_eq!(verifier_vision.image_counts.lock().await.as_slice(), &[1]);
        assert!(text.models.lock().await.is_empty());
        assert!(verifier_text.models.lock().await.is_empty());
    }

    struct DetailedVision {
        responses: Mutex<Vec<dl_ai::VisionResponse>>,
    }

    #[async_trait::async_trait]
    impl dl_ai::VisionGenerator for DetailedVision {
        async fn generate_multimodal(
            &self,
            _request: dl_ai::GenerateMultimodalRequest,
        ) -> Option<String> {
            None
        }

        async fn generate_multimodal_detailed(
            &self,
            _request: dl_ai::GenerateMultimodalRequest,
        ) -> dl_ai::VisionResponse {
            self.responses
                .lock()
                .await
                .pop()
                .unwrap_or(dl_ai::VisionResponse::ProviderUnavailable)
        }
    }

    #[tokio::test]
    async fn unanalysable_images_do_not_become_ai_unavailable_but_high_damage_text_and_outages_still_win(
    ) {
        let harmless_text = Arc::new(RecordingText::default());
        harmless_text.responses.lock().await.push(
            r#"{"category":"game_related_ok","confidence":0.95,"reason":"normal"}"#.to_string(),
        );
        let unanalysable = Arc::new(DetailedVision {
            responses: Mutex::new(vec![dl_ai::VisionResponse::UnanalysableInput {
                unanalysed_count: 1,
            }]),
        });
        let analyzer = ContentAnalyzer::new(
            harmless_text,
            Some(unanalysable),
            ContentAnalyzerConfig::default(),
        );
        let result = analyzer
            .analyze(&ModerationInput::new(
                "mein iPhone-Foto",
                vec!["https://cdn.discordapp.com/attachments/1/2/photo.heic".to_string()],
            ))
            .await;
        assert!(result.is_unanalysable_input());
        assert!(!result.is_unavailable());

        // High-damage text still beats unanalysable images and is verified via text.
        let scam_text = Arc::new(RecordingText::default());
        scam_text
            .responses
            .lock()
            .await
            .push(r#"{"category":"scam","confidence":0.96,"reason":"Fake-Giveaway"}"#.to_string());
        let verifier_text = Arc::new(RecordingText::default());
        verifier_text.responses.lock().await.push(
            r#"{"confirmed":true,"category":"scam","confidence":0.97,"reason":"Bestätigter Scam"}"#
                .to_string(),
        );
        let pipeline = ContentModerationPipeline::new(
            ContentAnalyzer::new(
                scam_text,
                Some(Arc::new(DetailedVision {
                    responses: Mutex::new(vec![dl_ai::VisionResponse::UnanalysableInput {
                        unanalysed_count: 1,
                    }]),
                })),
                ContentAnalyzerConfig::default(),
            ),
            ContentVerifier::new(
                verifier_text,
                Some(Arc::new(DetailedVision {
                    responses: Mutex::new(vec![dl_ai::VisionResponse::UnanalysableInput {
                        unanalysed_count: 1,
                    }]),
                })),
                ContentVerifierConfig::default(),
            ),
        );
        let eval = pipeline
            .evaluate_behavior_trigger(
                &ModerationInput::new(
                    "Free crypto claim now",
                    vec!["https://cdn.discordapp.com/attachments/1/2/photo.heic".to_string()],
                ),
                "account_takeover",
            )
            .await;
        let verdict = eval.verdict.expect("verdict");
        assert_eq!(verdict.analysis.category, ModerationCategory::Scam);
        assert!(verdict.verification.confirmed);
        assert!(!verdict.ai_unavailable());
        assert!(!verdict.input_unanalysable());

        // Genuine text AI outage still beats unanalysable image input.
        let failing_text = Arc::new(RecordingText::default());
        let outage_analyzer = ContentAnalyzer::new(
            failing_text,
            Some(Arc::new(DetailedVision {
                responses: Mutex::new(vec![dl_ai::VisionResponse::UnanalysableInput {
                    unanalysed_count: 1,
                }]),
            })),
            ContentAnalyzerConfig::default(),
        );
        let outage = outage_analyzer
            .analyze(&ModerationInput::new(
                "text",
                vec!["https://cdn.discordapp.com/attachments/1/2/photo.heic".to_string()],
            ))
            .await;
        assert!(outage.is_unavailable());
        assert!(!outage.is_unanalysable_input());
    }
}
