const MAX_PERCENT_DECODE_PASSES: usize = 5;

pub fn safe_local_redirect(value: &str) -> Option<String> {
    if contains_control_bytes(value.as_bytes()) || value.chars().any(char::is_control) {
        return None;
    }
    let trimmed = value.trim_matches(' ');
    if !is_valid_local_path_bytes(trimmed.as_bytes()) {
        return None;
    }
    let mut current = trimmed.as_bytes().to_vec();
    for _ in 0..MAX_PERCENT_DECODE_PASSES {
        let next = percent_decode_once(&current);
        if !is_valid_local_path_bytes(&next) {
            return None;
        }
        if next == current {
            return Some(trimmed.to_string());
        }
        current = next;
    }
    None
}

pub fn sanitize_local_redirect(value: Option<&str>, fallback: &str) -> String {
    value
        .and_then(safe_local_redirect)
        .unwrap_or_else(|| fallback.to_string())
}

fn contains_control_bytes(bytes: &[u8]) -> bool {
    bytes.iter().any(|&byte| byte < 0x20 || byte == 0x7f)
}

fn is_valid_local_path_bytes(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes[0] != b'/' {
        return false;
    }
    if bytes.get(1).is_some_and(|&b| b == b'/' || b == b'\\') {
        return false;
    }
    if bytes
        .iter()
        .any(|&byte| byte == b'\\' || byte < 0x20 || byte == 0x7f)
    {
        return false;
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        if text.chars().any(char::is_control) {
            return false;
        }
    }
    true
}

fn percent_decode_once(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'%' && i + 2 < input.len() {
            if let (Some(hi), Some(lo)) = (hex_value(input[i + 1]), hex_value(input[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_list_accepts_valid_local_paths_and_rejects_open_redirects() {
        let fallback = "/aktivitaet/";
        for valid in [
            "/",
            "/stats",
            "/aktivitaet/rang/verlauf?season=2&tab=voice#top",
            "/auth/discord/login?next=%2Fadmin",
            "/coaching/?q=100%25&filter=a%20b",
        ] {
            assert_eq!(
                sanitize_local_redirect(Some(valid), fallback),
                valid,
                "{valid}"
            );
        }

        for rejected in [
            "",
            "   ",
            "relativ",
            "https://evil.example",
            "javascript:alert(1)",
            "//evil.example",
            "/\\evil.example",
            "/%5Cevil.example",
            "/%5cevil.example",
            "/\t/evil.example",
            "/%09/evil.example",
            "/%2Fevil.example",
            "/%2fevil.example",
            "/%255Cevil.example",
            "/%252Fevil.example",
            "/%2509/evil.example",
            "/%2525252525255Cevil.example",
            "/foo\\bar",
            "/foo/%5Cbar",
            "/x\r\nSet-Cookie: a=b",
            "/x%0d%0aSet-Cookie: a=b",
            "/stats\0",
            "/stats%00",
            "/stats\x7f",
            "/stats%7f",
            "\t/stats",
            "/stats\n",
        ] {
            assert_eq!(
                sanitize_local_redirect(Some(rejected), fallback),
                fallback,
                "{rejected:?}"
            );
        }
        assert_eq!(sanitize_local_redirect(None, fallback), fallback);
    }
}
