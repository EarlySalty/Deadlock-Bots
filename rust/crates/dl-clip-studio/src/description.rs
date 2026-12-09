use crate::model::Settings;
use std::fmt::Write;

pub const MAX_BYTES: usize = 5000;
pub const VOTE_BASE_URL: &str = "https://deutsche-deadlock-community.de/community-clips/abstimmung";

pub struct Credit<'a> {
    pub name: &'a str,
    pub url: Option<&'a str>,
}

pub fn vote_url(publication_id: i64) -> String {
    format!("{VOTE_BASE_URL}/{publication_id}")
}

fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| *c != '<' && *c != '>')
        .collect::<String>()
        .trim()
        .to_string()
}

fn credit_lines(credits: &[Credit<'_>]) -> String {
    let mut out = String::new();
    let named = credits
        .iter()
        .filter(|credit| !credit.name.trim().is_empty());
    for (index, credit) in named.enumerate() {
        let _ = match credit.url.map(clean).filter(|url| !url.is_empty()) {
            Some(url) => writeln!(out, "{}. {}: {url}", index + 1, clean(credit.name)),
            None => writeln!(out, "{}. {}", index + 1, clean(credit.name)),
        };
    }
    out
}

pub fn render(
    intro: Option<&str>,
    settings: &Settings,
    credits: &[Credit<'_>],
    publication_id: Option<i64>,
) -> String {
    let mut parts = Vec::new();
    if let Some(intro) = intro.map(clean).filter(|text| !text.is_empty()) {
        parts.push(intro);
    }
    let lines = credit_lines(credits);
    if !lines.is_empty() {
        parts.push(format!("Clips in diesem Video:\n{}", lines.trim_end()));
    }
    match publication_id {
        Some(id) => parts.push(format!(
            "Stimm für deinen Lieblingsclip ab (7 Tage offen):\n{}",
            vote_url(id)
        )),
        None => parts.push(
            "Stimm für deinen Lieblingsclip ab (7 Tage offen). Der Link folgt nach dem Upload."
                .to_string(),
        ),
    }
    let community = settings
        .community_name
        .as_deref()
        .map(clean)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Deutsche Deadlock Community".to_string());
    match settings
        .invite_url
        .as_deref()
        .map(clean)
        .filter(|url| !url.is_empty())
    {
        Some(url) => parts.push(format!("Komm in die {community}: {url}")),
        None => parts.push(format!("Ein Video der {community}.")),
    }
    let tags: Vec<String> = settings
        .hashtags
        .iter()
        .map(|tag| clean(tag).replace(' ', ""))
        .filter(|tag| !tag.trim_start_matches('#').is_empty())
        .map(|tag| format!("#{}", tag.trim_start_matches('#')))
        .collect();
    if !tags.is_empty() {
        parts.push(tags.join(" "));
    }
    truncate_bytes(parts.join("\n\n"), MAX_BYTES)
}

fn truncate_bytes(mut text: String, max: usize) -> String {
    if text.len() > max {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}
