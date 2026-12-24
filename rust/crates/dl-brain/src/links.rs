use std::borrow::Cow;

const FORUM_HOST: &str = "forums.playdeadlock.com";
const FORUM_THREADS: &str = "https://forums.playdeadlock.com/threads/";
const SENTENCE_MARKS: [char; 6] = ['.', ',', ';', ':', '!', '?'];
const STYLE_MARKS: [char; 4] = ['*', '_', '~', '|'];

#[derive(Clone, Copy, PartialEq, Eq)]
enum OtherLinks {
    Remove,
    Leave,
}

enum Piece<'a> {
    Text(&'a str),
    Forum(&'a str),
}

pub(crate) fn only_forum_links(text: &str) -> (String, bool) {
    settle(text, OtherLinks::Remove)
}

pub(crate) fn wrap_forum_links(text: &str) -> String {
    settle(text, OtherLinks::Leave).0
}

fn settle(text: &str, others: OtherLinks) -> (String, bool) {
    let (mut result, mut removed) = forum_pass(text, others);
    loop {
        let (next, removed_again) = forum_pass(&result, others);
        removed |= removed_again;
        if next == result {
            return (result, removed);
        }
        result = next;
    }
}

fn forum_pass(text: &str, others: OtherLinks) -> (String, bool) {
    let mut out = String::with_capacity(text.len());
    let mut removed = false;
    let mut previous = None;
    let mut unmasked = false;
    for piece in pieces(text) {
        match piece {
            Piece::Text(text) => {
                let (clean, had_links) = match others {
                    OtherLinks::Remove => without_links(text),
                    OtherLinks::Leave => (text.to_owned(), false),
                };
                removed |= had_links;
                out.push_str(if unmasked {
                    after_target(&clean)
                } else {
                    &clean
                });
                unmasked = false;
            }
            Piece::Forum(url) => {
                unmasked = unmask(&mut out);
                let link = format!("<{url}>");
                let repeated = unmasked && previous == Some(url) && out.ends_with(&link);
                if unmasked && !repeated && out.ends_with(|last: char| !last.is_whitespace()) {
                    out.push(' ');
                }
                if !repeated {
                    out.push_str(&link);
                }
                previous = Some(url);
            }
        }
    }
    (out, removed)
}

fn after_target(text: &str) -> &str {
    let rest = text.trim_start_matches(|c: char| c == '>' || c.is_whitespace());
    rest.strip_prefix(')').unwrap_or(text)
}

fn unmask(out: &mut String) -> bool {
    let before = out.trim_end_matches(|c: char| c == '<' || c.is_whitespace());
    let Some(label_end) = before.strip_suffix("](").map(str::len) else {
        return false;
    };
    out.truncate(label_end);
    if let Some(open) = out.rfind('[') {
        out.remove(open);
    }
    true
}

fn pieces(text: &str) -> Vec<Piece<'_>> {
    let mut pieces = Vec::new();
    let mut pending = 0;
    let mut offset = 0;
    while let Some(found) = next_link(&text[offset..]) {
        let start = offset + found;
        let end = start + link_end(&text[start..]);
        offset = end;
        let Some(url) = forum_url(&text[start..end]) else {
            continue;
        };
        let after = start + url.len();
        let wrapped = text[pending..start].ends_with('<') && text[after..].starts_with('>');
        pieces.push(Piece::Text(&text[pending..start - usize::from(wrapped)]));
        pieces.push(Piece::Forum(url));
        pending = after + usize::from(wrapped);
    }
    pieces.push(Piece::Text(&text[pending..]));
    pieces
}

fn forum_url(link: &str) -> Option<&str> {
    let path = link.strip_prefix(FORUM_THREADS)?;
    if !path.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '%') || path.contains("://") {
        return None;
    }
    let length = path
        .find(|c: char| !(c.is_ascii_alphanumeric() || "-._~/?#=&%+".contains(c)))
        .unwrap_or(path.len());
    let tail_is_prose = path[length..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_ascii() || SENTENCE_MARKS.contains(&c) || STYLE_MARKS.contains(&c));
    let url = link[..FORUM_THREADS.len() + length]
        .trim_end_matches(|c| SENTENCE_MARKS.contains(&c) || STYLE_MARKS.contains(&c));
    let parsed = reqwest::Url::parse(url).ok()?;
    let exact = parsed.as_str() == url
        && parsed.scheme() == "https"
        && parsed.host_str() == Some(FORUM_HOST)
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.port().is_none()
        && parsed.path().starts_with("/threads/");
    (tail_is_prose && exact).then_some(url)
}

fn next_link(text: &str) -> Option<usize> {
    text.char_indices().map(|(index, _)| index).find(|index| {
        ["http://", "https://"].iter().any(|scheme| {
            text.as_bytes()[*index..]
                .get(..scheme.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(scheme.as_bytes()))
        })
    })
}

fn link_end(link: &str) -> usize {
    let mut parentheses = 0usize;
    link.char_indices()
        .find_map(|(index, character)| match character {
            '(' => {
                parentheses += 1;
                None
            }
            ')' if parentheses > 0 => {
                parentheses -= 1;
                None
            }
            ')' | '<' | '>' | '[' | ']' | '"' | '\'' | '`' => Some(index),
            _ if character.is_whitespace() => Some(index),
            _ => None,
        })
        .unwrap_or(link.len())
}

pub(crate) fn without_links(text: &str) -> (String, bool) {
    let (mut result, had_links) = without_links_pass(text);
    if had_links {
        loop {
            let (clean, removed) = without_links_pass(&result);
            if !removed {
                break;
            }
            result = clean;
        }
    }
    (result, had_links)
}

fn without_links_pass(text: &str) -> (String, bool) {
    let mut rest = text;
    let mut result = String::with_capacity(text.len());
    let mut had_links = false;
    while let Some(start) = next_link(rest) {
        had_links = true;
        let (prefix, link) = rest.split_at(start);
        let label = prefix
            .strip_suffix("](")
            .and_then(|label| label.rsplit_once('['));
        if let Some((before, label)) = label {
            result.push_str(before);
            result.push_str(label);
        } else {
            result.push_str(prefix.strip_suffix(['<', '[', '(']).unwrap_or(prefix));
        }
        let end = link_end(link);
        let url_end = link[..end].trim_end_matches(SENTENCE_MARKS).len();
        let closed = [('<', '>'), ('[', ']'), ('(', ')')]
            .iter()
            .any(|(open, close)| prefix.ends_with(*open) && link[end..].starts_with(*close));
        result.push_str(&link[url_end..end]);
        rest = &link[end + usize::from(closed)..];
    }
    result.push_str(rest);
    (result, had_links)
}

fn wrapped_link(text: &str) -> Option<(usize, usize)> {
    let mut offset = 0;
    while let Some(found) = text[offset..].find("<https://") {
        let start = offset + found;
        let inner = start + 1;
        let end =
            inner + text[inner..].find(|c: char| c == '>' || c == '<' || c.is_whitespace())?;
        if text[end..].starts_with('>') {
            return Some((start, end + 1));
        }
        offset = end;
    }
    None
}

pub fn truncate_utf16(text: &str, max_units: usize) -> &str {
    let mut units = 0;
    let Some(cut) = text.char_indices().find_map(|(index, character)| {
        units += character.len_utf16();
        (units > max_units).then_some(index)
    }) else {
        return text;
    };
    let mut offset = 0;
    while let Some((start, end)) = wrapped_link(&text[offset..]) {
        if offset + start >= cut {
            break;
        }
        if offset + end > cut {
            return &text[..offset + start];
        }
        offset += end;
    }
    &text[..cut]
}

pub(crate) fn leading_units(text: &str) -> usize {
    match wrapped_link(text) {
        Some((0, end)) => text[..end].encode_utf16().count(),
        _ => text.chars().next().map_or(0, char::len_utf16),
    }
}

pub fn replace_outside_links<'a>(text: &'a str, from: &str, to: &str) -> Cow<'a, str> {
    if !text.contains(from) {
        return Cow::Borrowed(text);
    }
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((start, end)) = wrapped_link(rest) {
        result.push_str(&rest[..start].replace(from, to));
        result.push_str(&rest[start..end]);
        rest = &rest[end..];
    }
    result.push_str(&rest.replace(from, to));
    Cow::Owned(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "https://forums.playdeadlock.com/threads/haze.100/post-1001";

    #[test]
    fn forum_threads_survive_as_embedless_links() {
        for (text, expected) in [
            (format!("Siehe {LINK}."), format!("Siehe <{LINK}>.")),
            (format!("Siehe **{LINK}**!"), format!("Siehe **<{LINK}>**!")),
            (format!("Siehe ({LINK})"), format!("Siehe (<{LINK}>)")),
            (format!("„{LINK}“"), format!("„<{LINK}>“")),
            (
                format!("[Haze]({LINK}) sagt"),
                format!("Haze <{LINK}> sagt"),
            ),
            (format!("[Haze](<{LINK}>)"), format!("Haze <{LINK}>")),
            (format!("[{LINK}]({LINK})"), format!("<{LINK}>")),
            (
                format!("[forums.example]({LINK})"),
                format!("forums.example <{LINK}>"),
            ),
            (
                "https://forums.playdeadlock.com/threads/haze.100/#post-123".into(),
                "<https://forums.playdeadlock.com/threads/haze.100/#post-123>".into(),
            ),
            (
                "https://forums.playdeadlock.com/threads/%E2%80%98haze.100/#post-123".into(),
                "<https://forums.playdeadlock.com/threads/%E2%80%98haze.100/#post-123>".into(),
            ),
        ] {
            assert_eq!(only_forum_links(&text), (expected.clone(), false), "{text}");
            assert_eq!(wrap_forum_links(&text), expected, "{text}");
            assert_eq!(only_forum_links(&expected), (expected.clone(), false));
        }
    }

    #[test]
    fn lookalikes_are_removed() {
        for link in [
            "http://forums.playdeadlock.com/threads/a.1",
            "HTTPS://forums.playdeadlock.com/threads/a.1",
            "https://FORUMS.playdeadlock.com/threads/a.1",
            "https://forums.playdeadlock.com.evil.tld/threads/a.1",
            "https://forums.playdeadlock.com@evil.tld/threads/a.1",
            "https://user@forums.playdeadlock.com/threads/a.1",
            "https://forums.playdeadlock.com:443/threads/a.1",
            "https://forums.playdeadlock.com:8443/threads/a.1",
            "https://forums%2Eplaydeadlock.com/threads/a.1",
            "https://forums.pl\u{0430}ydeadlock.com/threads/a.1",
            "https://forums.playdeadlock.com\\threads/a.1",
            "https://forums.playdeadlock.com/threads/a/../../members/a.1",
            "https://forums.playdeadlock.com/threads/a/%2e%2e/%2e%2e/members/a.1",
            "https://forums.playdeadlock.com/threads/%2e%2e/members/a.1",
            "https://forums.playdeadlock.com/threads/a.1\\b",
            "https://forums.playdeadlock.com/threads/",
            "https://forums.playdeadlock.com/members/a.1",
            "https://evil.tld/?u=https://forums.playdeadlock.com/threads/a.1",
            "https://forums.playdeadlock.com/threads/a.1?u=https://evil.tld",
        ] {
            let text = format!("Siehe {link} hier");
            assert_eq!(
                only_forum_links(&text),
                ("Siehe  hier".into(), true),
                "{link}"
            );
            assert_eq!(wrap_forum_links(&text), text, "{link}");
        }
    }

    #[test]
    fn addresses_formed_after_a_removal_never_stay_raw_or_masked() {
        for (text, expected) in [
            (
                "htt[ps://forums.playdeadlock.com/threads/a.1](http://evil.tld)".to_owned(),
                String::new(),
            ),
            (
                format!("htt[ps://evil.tld/x]({LINK})"),
                format!(" <{LINK}>"),
            ),
            (
                format!("[a]<https://evil.tld>({LINK})"),
                format!("a <{LINK}>"),
            ),
            (format!("[{LINK}](https://evil.tld)"), format!("[<{LINK}>]")),
            (format!("[https://evil.tld]({LINK})"), format!("(<{LINK}>)")),
        ] {
            let (clean, _) = only_forum_links(&text);
            assert_eq!(clean, expected, "{text}");
            assert_eq!(only_forum_links(&clean), (clean, false));
        }
    }

    #[test]
    fn a_link_at_the_limit_is_kept_or_dropped_whole() {
        let text = format!("ä <{LINK}> Ende");
        let complete = 2 + LINK.len() + 2;
        assert_eq!(truncate_utf16(&text, complete), format!("ä <{LINK}>"));
        for limit in 2..complete {
            assert_eq!(truncate_utf16(&text, limit), "ä ", "{limit}");
        }
    }

    #[test]
    fn replacements_skip_links() {
        let text = format!("haze <{LINK}> haze");
        assert_eq!(
            replace_outside_links(&text, "haze", "X haze"),
            format!("X haze <{LINK}> X haze")
        );
    }
}
