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

const DEV_WORDS: [&str; 3] = ["developer", "entwickler", "dev"];
const RIGHT_WORDS: [&str; 8] = [
    "recht",
    "rolle",
    "zugang",
    "zugriff",
    "berechtigung",
    "right",
    "role",
    "access",
];
const CHANGE_WORDS: [&str; 2] = ["gib", "add"];
const CHANGE_VERBS: [&str; 20] = [
    "gebe",
    "vergib",
    "vergeb",
    "erteil",
    "nimm",
    "nehm",
    "wegnehm",
    "entzieh",
    "entzog",
    "entfern",
    "streich",
    "freischalt",
    "schalt",
    "hinzufüg",
    "füg",
    "grant",
    "revoke",
    "remove",
    "give",
    "take",
];

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn starts_with_any(word: &str, stems: &[&str]) -> bool {
    stems.iter().any(|stem| word.starts_with(stem))
}

fn names_dev_rights(words: &[String]) -> bool {
    words.iter().enumerate().any(|(index, word)| {
        DEV_WORDS.iter().any(|dev| {
            word.strip_prefix(dev).is_some_and(|rest| {
                if rest.is_empty() || rest == "s" {
                    words
                        .get(index + 1)
                        .is_some_and(|next| starts_with_any(next, &RIGHT_WORDS))
                } else {
                    starts_with_any(rest, &RIGHT_WORDS)
                }
            })
        })
    })
}

pub fn is_dev_access_candidate(text: &str, bot_id: u64) -> bool {
    let words = words(text);
    names_dev_rights(&words)
        && (!target_ids(text, bot_id, None).is_empty()
            || words.iter().any(|word| {
                CHANGE_WORDS.contains(&word.as_str()) || starts_with_any(word, &CHANGE_VERBS)
            }))
}

fn is_tag(inner: &str) -> bool {
    !inner.contains(|c: char| c == '<' || c.is_whitespace())
}

fn split_angle_segments(text: &str) -> (Vec<String>, String) {
    let mut segments = Vec::new();
    let mut rest = String::new();
    let mut remaining = text;
    while let Some(start) = remaining.find('<') {
        rest.push_str(&remaining[..start]);
        let after = &remaining[start + 1..];
        match after.find('>').filter(|end| is_tag(&after[..*end])) {
            Some(end) => {
                segments.push(after[..end].to_owned());
                rest.push(' ');
                remaining = &after[end + 1..];
            }
            None => {
                rest.push('<');
                remaining = after;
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
    fn a_stray_angle_bracket_hides_no_mention() {
        let a = 111111111111111111;
        let b = 222222222222222222;
        for text in [
            format!("danke <3 gib <@{a}> Dev-Rechte"),
            format!("<3<@{a}> Dev"),
            format!("a <3 {a} -> Dev"),
        ] {
            assert_eq!(target_ids(&text, 1, None), vec![a], "{text}");
        }
        assert_eq!(
            target_ids(&format!("<3 <@{a}> und <@{b}>"), 1, None),
            vec![a, b]
        );
    }

    #[test]
    fn login_must_appear_as_whole_word() {
        assert!(login_in_text("max-dev", "GitHub name Max-Dev bitte"));
        assert!(!login_in_text("max", "GitHub name max-dev"));
        assert!(!login_in_text("abc", "<@abc>"));
    }
}
