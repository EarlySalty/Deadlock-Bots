use crate::brain_names::BrainEmojiIndex;
use crate::wiring::brain_v2_body;
use crate::wiring::truncate_brain_chars;
use crate::wiring::BRAIN_V2_FLAG;
use crate::wiring::BRAIN_V2_TEXT_LIMIT;
use dl_discord::BridgeReply;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;

pub(super) const BRAIN_EMBED_FOOTER: &str = "Deadlock Brain";

pub(super) const BRAIN_EMBED_TITLE_QUESTION_LIMIT: usize = 250;

pub(super) const BRAIN_EPHEMERAL_FLAG: u64 = 1 << 6;

pub(super) fn brain_failure_notice(outcome: &dl_brain::BrainOutcome) -> dl_brain::BrainNotice {
    match outcome {
        dl_brain::BrainOutcome::BackendError => dl_brain::BrainNotice::Unavailable,
        _ => dl_brain::BrainNotice::NoAnswer,
    }
}

fn direct_brain_message_reference(event: &dl_discord::MessageEvent) -> Value {
    json!({
        "message_id": event.message_id.to_string(),
        "channel_id": event.channel_id.to_string(),
        "fail_if_not_exists": true,
    })
}

pub(super) fn direct_brain_reply_body(
    event: &dl_discord::MessageEvent,
    text: &str,
) -> Map<String, Value> {
    let mut body = brain_public_message_body(text);
    body.insert(
        "message_reference".into(),
        direct_brain_message_reference(event),
    );
    body
}

pub(super) fn direct_brain_text(
    answer: &str,
    receipt: &str,
    emoji_index: &BrainEmojiIndex,
) -> String {
    let gap = if receipt.is_empty() { 0 } else { 2 };
    let limit = BRAIN_V2_TEXT_LIMIT.saturating_sub(gap);
    let [receipt, answer] = emoji_index.annotate_reply(receipt, answer, limit);
    let answer = truncate_above_graphics(
        &answer,
        limit.saturating_sub(receipt.encode_utf16().count()),
    );
    if receipt.is_empty() {
        answer
    } else {
        dl_brain::with_receipt(&answer, &receipt)
    }
}

pub(super) fn brain_bridge_reply_from_body(
    body: Map<String, Value>,
    ephemeral: bool,
) -> BridgeReply {
    let flags = if ephemeral {
        BRAIN_V2_FLAG | BRAIN_EPHEMERAL_FLAG
    } else {
        BRAIN_V2_FLAG
    };
    BridgeReply {
        components: body.get("components").cloned(),
        ephemeral,
        message_flags: Some(flags),
        allowed_mentions: body.get("allowed_mentions").cloned(),
        ..BridgeReply::default()
    }
}

pub(super) fn brain_ephemeral_reply(text: &str) -> BridgeReply {
    brain_bridge_reply_from_body(brain_public_message_body(text), true)
}

pub(super) fn brain_public_message_body(message: &str) -> Map<String, Value> {
    brain_v2_body(&[message.to_owned()], Vec::new())
}

pub(super) fn brain_answer_embed_body(
    question: &str,
    raw_answer: &str,
    emoji_index: &BrainEmojiIndex,
) -> Option<Map<String, Value>> {
    let answer = clean_brain_markdown(raw_answer);
    let heading = brain_answer_heading(question);
    let footer = format!("-# {BRAIN_EMBED_FOOTER}");
    let reserved: usize = [heading.as_str(), footer.as_str()]
        .iter()
        .map(|block| block.encode_utf16().count())
        .sum();
    let budget = BRAIN_V2_TEXT_LIMIT.checked_sub(reserved)?;
    if budget <= " …".encode_utf16().count() {
        return None;
    }
    let answer = truncate_above_graphics(emoji_index.annotate(&answer, budget).trim(), budget);
    if answer.trim().is_empty() {
        return None;
    }
    Some(brain_v2_body(&[heading, answer, footer], Vec::new()))
}

pub(super) fn brain_action_embed_body(
    question: &str,
    raw_answer: &str,
    receipt: &str,
    emoji_index: &BrainEmojiIndex,
) -> Map<String, Value> {
    let heading = brain_answer_heading(question);
    let footer = format!("-# {BRAIN_EMBED_FOOTER}");
    let framing: usize = [heading.as_str(), footer.as_str()]
        .iter()
        .map(|block| block.encode_utf16().count())
        .sum();
    let [receipt, answer] = emoji_index.annotate_reply(
        receipt,
        &clean_brain_markdown(raw_answer),
        BRAIN_V2_TEXT_LIMIT.saturating_sub(framing),
    );
    let budget = BRAIN_V2_TEXT_LIMIT.saturating_sub(framing + receipt.encode_utf16().count());
    let answer = if budget > " …".encode_utf16().count() {
        truncate_above_graphics(answer.trim(), budget)
    } else {
        String::new()
    };
    brain_v2_body(&[heading, answer, receipt, footer], Vec::new())
}

fn truncate_above_graphics(answer: &str, budget: usize) -> String {
    let (text, graphics) = dl_brain::split_graphics(answer);
    let above = budget.saturating_sub(graphics.encode_utf16().count());
    if above <= " …".encode_utf16().count() {
        return truncate_brain_chars(answer, budget, " …");
    }
    format!("{}{graphics}", truncate_brain_chars(text, above, " …"))
}

pub(super) fn brain_answer_heading(question: &str) -> String {
    let question = question.trim();
    if question.is_empty() {
        return String::new();
    }
    format!(
        "### {}",
        truncate_brain_chars(question, BRAIN_EMBED_TITLE_QUESTION_LIMIT, "…")
    )
}

pub(super) fn clean_brain_markdown(input: &str) -> String {
    let mut lines = Vec::new();
    let mut blank_count = 0usize;

    for raw_line in input.lines() {
        let line = raw_line.trim_end();
        let line = brain_heading_as_bold(line).unwrap_or_else(|| line.to_string());
        if line.trim().is_empty() {
            blank_count += 1;
            if blank_count <= 2 {
                lines.push(String::new());
            }
        } else {
            blank_count = 0;
            lines.push(line);
        }
    }

    lines.join("\n").trim().to_string()
}

fn brain_heading_as_bold(line: &str) -> Option<String> {
    let line = line.trim_start();
    let heading = line.strip_prefix("### ")?.trim();
    if heading.is_empty() {
        Some(String::new())
    } else {
        Some(format!("**{heading}**"))
    }
}
