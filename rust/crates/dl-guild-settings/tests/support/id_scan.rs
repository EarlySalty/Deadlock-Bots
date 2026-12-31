use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Ident(String),
    Number(String),
    Text(String),
    Punct(char),
}

fn lex(source: &str) -> Vec<Token> {
    let chars: Vec<char> = source.chars().collect();
    let at = |index: usize| chars.get(index).copied().unwrap_or('\0');
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '/' && at(i + 1) == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && at(i + 1) == '*' {
            i = skip_block_comment(&chars, i);
        } else if let Some((text, next)) = raw_text(&chars, i) {
            tokens.push(Token::Text(text));
            i = next;
        } else if c == '"' {
            let (text, next) = quoted(&chars, i + 1, '"');
            tokens.push(Token::Text(text));
            i = next;
        } else if c == '\'' {
            if at(i + 1) == '\\' || at(i + 2) == '\'' {
                i = quoted(&chars, i + 1, '\'').1;
            } else {
                i += 1;
            }
        } else if c.is_alphanumeric() || c == '_' {
            let start = i;
            while at(i).is_alphanumeric() || at(i) == '_' {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            tokens.push(if c.is_ascii_digit() {
                Token::Number(word)
            } else {
                Token::Ident(word)
            });
        } else {
            if !c.is_whitespace() {
                tokens.push(Token::Punct(c));
            }
            i += 1;
        }
    }
    tokens
}

fn skip_block_comment(chars: &[char], start: usize) -> usize {
    let mut depth = 0;
    let mut i = start;
    while i < chars.len() {
        match (chars[i], chars.get(i + 1)) {
            ('/', Some('*')) => {
                depth += 1;
                i += 2;
            }
            ('*', Some('/')) => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    break;
                }
            }
            _ => i += 1,
        }
    }
    i
}

fn raw_text(chars: &[char], start: usize) -> Option<(String, usize)> {
    let mut i = start;
    if chars.get(i) == Some(&'b') {
        i += 1;
    }
    if chars.get(i) != Some(&'r') {
        return None;
    }
    i += 1;
    let hashes = chars[i..].iter().take_while(|c| **c == '#').count();
    i += hashes;
    if chars.get(i) != Some(&'"') {
        return None;
    }
    i += 1;
    let from = i;
    while i < chars.len() {
        if chars[i] == '"' && chars[i + 1..].iter().take_while(|c| **c == '#').count() >= hashes {
            return Some((chars[from..i].iter().collect(), i + 1 + hashes));
        }
        i += 1;
    }
    Some((chars[from..].iter().collect(), chars.len()))
}

fn quoted(chars: &[char], start: usize, end: char) -> (String, usize) {
    let mut i = start;
    while i < chars.len() && chars[i] != end {
        i += if chars[i] == '\\' { 2 } else { 1 };
    }
    let text = chars[start..i.min(chars.len())].iter().collect();
    (text, i + 1)
}

fn is_id(digits: &str) -> bool {
    let count = digits.chars().filter(char::is_ascii_digit).count();
    (17..=20).contains(&count)
}

fn ids_in(token: &Token) -> usize {
    match token {
        Token::Number(word) => {
            let digits: String = word
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '_')
                .collect();
            usize::from(!word.starts_with("0x") && is_id(&digits))
        }
        Token::Text(text) => text
            .split(|c: char| !(c.is_ascii_digit() || c == '_'))
            .filter(|run| is_id(run))
            .count(),
        _ => 0,
    }
}

fn open(token: &Token) -> bool {
    matches!(token, Token::Punct('(' | '[' | '{'))
}

fn close(token: &Token) -> bool {
    matches!(token, Token::Punct(')' | ']' | '}'))
}

fn matching(tokens: &[Token], start: usize) -> usize {
    let mut depth = 0_i32;
    for (index, token) in tokens.iter().enumerate().skip(start) {
        if open(token) {
            depth += 1;
        } else if close(token) {
            depth -= 1;
            if depth == 0 {
                return index;
            }
        }
    }
    tokens.len()
}

fn item_end(tokens: &[Token], start: usize, comma_ends: bool) -> usize {
    let mut i = start;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Punct('{') => return matching(tokens, i),
            Token::Punct(';') => return i,
            Token::Punct(',') if comma_ends => return i,
            token if open(token) => i = matching(tokens, i),
            token if close(token) => return i.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    tokens.len()
}

fn value_end(tokens: &[Token], start: usize) -> usize {
    let mut i = start;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Punct(';') => return i,
            token if open(token) => i = matching(tokens, i),
            token if close(token) => return i.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    tokens.len()
}

fn starts_item(token: Option<&Token>) -> bool {
    const WORDS: [&str; 13] = [
        "fn", "mod", "const", "static", "struct", "enum", "impl", "trait", "use", "async", "pub",
        "unsafe", "type",
    ];
    matches!(token, Some(Token::Ident(word)) if WORDS.contains(&word.as_str()))
}

fn attribute(tokens: &[Token], start: usize) -> Option<(usize, bool, bool)> {
    if tokens.get(start) != Some(&Token::Punct('#')) {
        return None;
    }
    let inner = tokens.get(start + 1) == Some(&Token::Punct('!'));
    let bracket = start + 1 + usize::from(inner);
    if tokens.get(bracket) != Some(&Token::Punct('[')) {
        return None;
    }
    let end = matching(tokens, bracket);
    let has = |name: &str| {
        tokens[bracket..end.min(tokens.len())]
            .iter()
            .any(|token| matches!(token, Token::Ident(word) if word == name))
    };
    Some((end, has("test") && !has("not"), inner))
}

pub struct Scanned {
    pub ids: BTreeMap<String, usize>,
    pub test_modules: Vec<String>,
}

pub fn scan_source(source: &str) -> Scanned {
    let tokens = lex(source);
    let mut scanned = Scanned {
        ids: BTreeMap::new(),
        test_modules: Vec::new(),
    };
    let mut items: Vec<(usize, String)> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if let Some((end, test, inner)) = attribute(&tokens, i) {
            if test && inner {
                scanned.ids.clear();
                return scanned;
            }
            i = end + 1;
            if test {
                while let Some((end, _, _)) = attribute(&tokens, i) {
                    i = end + 1;
                }
                scanned.test_modules.extend(module_name(&tokens, i));
                i = item_end(&tokens, i, !starts_item(tokens.get(i))) + 1;
            }
            continue;
        }
        items.retain(|(end, _)| *end >= i);
        if let Some(item) = named_item(&tokens, i) {
            items.push(item);
        }
        let found = ids_in(&tokens[i]);
        if found > 0 {
            let name = items.last().map_or("-", |(_, name)| name.as_str());
            *scanned.ids.entry(name.to_owned()).or_default() += found;
        }
        i += 1;
    }
    scanned
}

fn named_item(tokens: &[Token], start: usize) -> Option<(usize, String)> {
    let ident = |index: usize| match tokens.get(index) {
        Some(Token::Ident(word)) => Some(word.as_str()),
        _ => None,
    };
    match ident(start)? {
        "fn" => Some((item_end(tokens, start, false), ident(start + 1)?.to_owned())),
        "const" | "static" => {
            let name = start + 1 + usize::from(ident(start + 1) == Some("mut"));
            (tokens.get(name + 1) == Some(&Token::Punct(':')))
                .then(|| ident(name))
                .flatten()
                .map(|word| (value_end(tokens, start), word.to_owned()))
        }
        _ => None,
    }
}

fn module_name(tokens: &[Token], start: usize) -> Option<String> {
    let head = &tokens[start.min(tokens.len())..];
    let keyword = head
        .iter()
        .take(6)
        .position(|token| matches!(token, Token::Ident(word) if word == "mod"))?;
    match (head.get(keyword + 1), head.get(keyword + 2)) {
        (Some(Token::Ident(name)), Some(Token::Punct(';'))) => Some(name.clone()),
        _ => None,
    }
}

fn rust_files(root: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if !["tests", "examples", "benches", "target"].contains(&name.as_str()) {
                rust_files(&path, found);
            }
        } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
            found.push(path);
        }
    }
}

fn module_paths(parent: &Path, module: &str) -> [PathBuf; 2] {
    let stem = parent.file_stem().and_then(|stem| stem.to_str());
    let mut dir = parent.parent().map(Path::to_path_buf).unwrap_or_default();
    if let Some(stem) = stem.filter(|stem| !["lib", "main", "mod"].contains(stem)) {
        dir.push(stem);
    }
    [
        dir.join(format!("{module}.rs")),
        dir.join(module).join("mod.rs"),
    ]
}

pub fn scan_workspace(rust_dir: &Path) -> BTreeMap<(String, String), usize> {
    let mut files = Vec::new();
    for base in ["crates", "bin"] {
        rust_files(&rust_dir.join(base), &mut files);
    }
    let mut excluded = BTreeSet::new();
    let mut scanned = Vec::new();
    for path in files {
        let source = std::fs::read_to_string(&path).expect("read source");
        let result = scan_source(&source);
        for module in &result.test_modules {
            excluded.extend(module_paths(&path, module));
        }
        scanned.push((path, result.ids));
    }
    let mut found = BTreeMap::new();
    for (path, ids) in scanned {
        if excluded.contains(&path) {
            continue;
        }
        let file = path
            .strip_prefix(rust_dir)
            .expect("workspace path")
            .to_string_lossy()
            .into_owned();
        for (item, count) in ids {
            found.insert((file.clone(), item), count);
        }
    }
    found
}
