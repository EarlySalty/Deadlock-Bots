use crate::links::truncate_utf16;
use brain_contracts::{public_api::PublicCitation, static_facts::ACTION_STATUS_EVIDENCE_ID};
use sha2::{Digest, Sha256};

pub(crate) const PARAGRAPH: &str = "\n\n";
pub(crate) const GRAPHIC: &str = "\n\nGrafik: ";
const RECEIPT_TAIL_UNITS: usize = 1900;

pub fn with_receipt(answer: &str, receipt: &str) -> String {
    if answer.is_empty() {
        receipt.to_owned()
    } else {
        format!("{answer}{PARAGRAPH}{receipt}")
    }
}

pub fn split_graphics(answer: &str) -> (&str, &str) {
    let mut start = answer.len();
    while let Some(index) = answer[..start].rfind(GRAPHIC) {
        let link = &answer[index + GRAPHIC.len()..start];
        if !link.ends_with('>') || link.matches('\n').count() != 1 {
            break;
        }
        start = index;
    }
    answer.split_at(start)
}

pub(crate) fn split_receipt<'a>(
    text: &'a str,
    citations: &[PublicCitation],
    model_filter_keeps: impl Fn(&str) -> bool,
) -> Option<(&'a str, &'a str)> {
    let status = format!(
        "cite-{:x}",
        Sha256::digest(ACTION_STATUS_EVIDENCE_ID.as_bytes())
    );
    if !citations
        .iter()
        .any(|citation| citation.citation_id == status)
    {
        return None;
    }
    let text = text.trim();
    let Some((above, last)) = text.rsplit_once(PARAGRAPH) else {
        return Some(("", text));
    };
    let start = above
        .rfind(PARAGRAPH)
        .map_or(0, |index| index + PARAGRAPH.len());
    let tail = &text[start..];
    let receipts =
        tail.encode_utf16().count() <= RECEIPT_TAIL_UNITS && model_filter_keeps(&above[start..]);
    Some(if receipts {
        (text[..start].trim_end(), tail)
    } else {
        (above.trim_end(), last)
    })
}

pub(crate) fn units_above(receipt: &str, max_units: usize) -> usize {
    max_units.saturating_sub(receipt.encode_utf16().count() + PARAGRAPH.len())
}

pub(crate) fn shortened_above(answer: &str, receipt: &str, max_units: usize) -> String {
    let answer = truncate_utf16(answer.trim(), units_above(receipt, max_units)).trim_end();
    with_receipt(answer, receipt)
}
