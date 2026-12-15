use std::collections::BTreeSet;

const SNOWFLAKE_DIGITS: std::ops::RangeInclusive<usize> = 17..=20;

pub fn own_text(content: &str, bot_id: u64) -> Option<String> {
    let mut lines = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with(">>>") {
            break;
        }
        if trimmed.starts_with('>') {
            continue;
        }
        lines.push(line);
    }
    let unquoted = lines.join("\n");
    let mentions = [format!("<@{bot_id}>"), format!("<@!{bot_id}>")];
    if bot_id == 0 || !mentions.iter().any(|mention| unquoted.contains(mention)) {
        return None;
    }
    let mut text = unquoted;
    for mention in mentions {
        text = text.replace(&mention, " ");
    }
    Some(text.trim().to_owned())
}

pub fn mentions_dev(text: &str) -> bool {
    text.to_lowercase().contains("dev")
}

fn split_angle_segments(text: &str) -> (Vec<String>, String) {
    let mut segments = Vec::new();
    let mut rest = String::new();
    let mut remaining = text;
    while let Some(start) = remaining.find('<') {
        rest.push_str(&remaining[..start]);
        let after = &remaining[start + 1..];
        match after.find('>') {
            Some(end) => {
                segments.push(after[..end].to_owned());
                rest.push(' ');
                remaining = &after[end + 1..];
            }
            None => {
                rest.push_str(&remaining[start..]);
                remaining = "";
            }
        }
    }
    rest.push_str(remaining);
    (segments, rest)
}

fn snowflake(value: &str) -> Option<u64> {
    if !SNOWFLAKE_DIGITS.contains(&value.len()) || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

pub fn target_ids(text: &str, bot_id: u64, github_login: Option<&str>) -> Vec<u64> {
    let (segments, rest) = split_angle_segments(text);
    let mut ids = BTreeSet::new();
    for segment in segments {
        let id = segment
            .strip_prefix("@!")
            .or_else(|| segment.strip_prefix('@'))
            .and_then(snowflake);
        if let Some(id) = id {
            ids.insert(id);
        }
    }
    for word in rest.split_whitespace() {
        if word.contains('/') {
            continue;
        }
        let token = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        if github_login.is_some_and(|login| login.eq_ignore_ascii_case(token)) {
            continue;
        }
        if let Some(id) = snowflake(token) {
            ids.insert(id);
        }
    }
    ids.remove(&bot_id);
    ids.into_iter().collect()
}

pub fn login_in_text(login: &str, text: &str) -> bool {
    let (_, rest) = split_angle_segments(text);
    rest.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .any(|word| word.eq_ignore_ascii_case(login))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_lines_and_foreign_mentions_are_not_own_text() {
        assert_eq!(own_text("> <@42> gib <@7> dev", 42), None);
        assert_eq!(own_text("hallo\n>>> <@42> gib dev", 42), None);
        assert_eq!(
            own_text("<@42> gib <@111111111111111111> Dev\n> nimm alles", 42).as_deref(),
            Some("gib <@111111111111111111> Dev")
        );
    }

    #[test]
    fn targets_ignore_roles_channels_links_and_the_bot() {
        let text = "gib <@&222222222222222222> <#333333333333333333> <@!111111111111111111> https://discord.com/channels/1/444444444444444444 <@42424242424242424> Dev";
        assert_eq!(
            target_ids(text, 42424242424242424, None),
            vec![111111111111111111]
        );
        assert_eq!(
            target_ids(
                "gib 555555555555555555 dev, GitHub 123456789012345678",
                1,
                Some("123456789012345678")
            ),
            vec![555555555555555555]
        );
    }

    #[test]
    fn login_must_appear_as_whole_word() {
        assert!(login_in_text("max-dev", "GitHub name Max-Dev bitte"));
        assert!(!login_in_text("max", "GitHub name max-dev"));
        assert!(!login_in_text("abc", "<@abc>"));
    }
}
