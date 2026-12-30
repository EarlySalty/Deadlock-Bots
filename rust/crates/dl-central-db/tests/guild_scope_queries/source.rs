use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq)]
enum Token<'a> {
    Word(&'a str),
    Punct(u8),
    Literal(&'a str),
}

use Token::{Literal as Text, Punct, Word};

pub struct Literal {
    pub text: String,
    pub test_only: bool,
}

pub enum Target {
    Module(String),
    Path(String),
    Include(String),
}

pub struct FileRef {
    pub target: Target,
    pub inline: Vec<String>,
    pub test_only: bool,
}

pub struct Parsed {
    pub literals: Vec<Literal>,
    pub refs: Vec<FileRef>,
    pub test_only: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Item,
    Statement,
    Block,
    Other,
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn raw_string(source: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = source.as_bytes();
    if bytes.get(start) != Some(&b'r')
        || (start > 0 && is_word(bytes[start - 1]) && bytes[start - 1] != b'b')
    {
        return None;
    }
    let hashes = bytes[start + 1..]
        .iter()
        .take_while(|b| **b == b'#')
        .count();
    let open = start + 1 + hashes;
    if bytes.get(open) != Some(&b'"') {
        return None;
    }
    let terminator = format!("\"{}", "#".repeat(hashes));
    let length = source[open + 1..].find(&terminator)?;
    Some((
        &source[open + 1..open + 1 + length],
        open + 1 + length + terminator.len(),
    ))
}

fn quoted_end(bytes: &[u8], mut index: usize, quote: u8) -> usize {
    while index < bytes.len() && bytes[index] != quote {
        index += if bytes[index] == b'\\' { 2 } else { 1 };
    }
    index.min(bytes.len())
}

fn char_end(source: &str, start: usize) -> usize {
    let bytes = source.as_bytes();
    if bytes.get(start + 1) == Some(&b'\\') {
        return quoted_end(bytes, start + 1, b'\'') + 1;
    }
    match source[start + 1..].chars().next() {
        Some(c) if bytes.get(start + 1 + c.len_utf8()) == Some(&b'\'') => start + 2 + c.len_utf8(),
        _ => start + 1,
    }
}

fn skip_line(rest: &[u8]) -> usize {
    rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len())
}

fn skip_block_comment(rest: &[u8]) -> usize {
    let mut depth = 0_usize;
    let mut index = 0;
    while index < rest.len() {
        if rest[index..].starts_with(b"/*") {
            depth += 1;
            index += 2;
        } else if rest[index..].starts_with(b"*/") {
            depth -= 1;
            index += 2;
            if depth == 0 {
                return index;
            }
        } else {
            index += 1;
        }
    }
    rest.len()
}

fn next_token(source: &str, i: usize) -> (Option<Token<'_>>, usize) {
    let bytes = source.as_bytes();
    let rest = &bytes[i..];
    if rest.starts_with(b"//") {
        return (None, i + skip_line(rest));
    }
    if rest.starts_with(b"/*") {
        return (None, i + skip_block_comment(rest));
    }
    if let Some((text, next)) = raw_string(source, i) {
        return (Some(Text(text)), next);
    }
    match bytes[i] {
        b'"' => {
            let end = quoted_end(bytes, i + 1, b'"');
            (Some(Text(&source[i + 1..end])), end + 1)
        }
        b'\'' => (None, char_end(source, i)),
        b'b' if raw_string(source, i + 1).is_some() => (None, i + 1),
        byte if is_word(byte) => {
            let length = rest.iter().take_while(|b| is_word(**b)).count();
            (Some(Word(&source[i..i + length])), i + length)
        }
        byte if byte.is_ascii_whitespace() => (None, i + 1),
        byte => (Some(Punct(byte)), i + 1),
    }
}

fn tokens(source: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < source.len() {
        let (token, next) = next_token(source, i);
        tokens.extend(token);
        i = next;
    }
    tokens
}

fn matching(tokens: &[Token], open: usize) -> usize {
    let mut depth = 0_usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        match token {
            Punct(b'(' | b'[' | b'{') => depth += 1,
            Punct(b')' | b']' | b'}') => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return index;
                }
            }
            _ => {}
        }
    }
    tokens.len()
}

fn enclosing_end(tokens: &[Token], mut index: usize) -> usize {
    while index < tokens.len() {
        match tokens[index] {
            Punct(b'(' | b'[' | b'{') => index = matching(tokens, index) + 1,
            Punct(b')' | b']' | b'}') => return index,
            _ => index += 1,
        }
    }
    tokens.len()
}

struct Attribute<'t, 'a> {
    body: &'t [Token<'a>],
    inner: bool,
    end: usize,
}

fn attribute<'t, 'a>(tokens: &'t [Token<'a>], start: usize) -> Option<Attribute<'t, 'a>> {
    if tokens.get(start) != Some(&Punct(b'#')) {
        return None;
    }
    let inner = tokens.get(start + 1) == Some(&Punct(b'!'));
    let open = start + 1 + usize::from(inner);
    if tokens.get(open) != Some(&Punct(b'[')) {
        return None;
    }
    let close = matching(tokens, open);
    Some(Attribute {
        body: &tokens[open + 1..close],
        inner,
        end: close + 1,
    })
}

fn predicate(tokens: &[Token]) -> Option<bool> {
    let Some(Word(name)) = tokens.first() else {
        return None;
    };
    if tokens.get(1) != Some(&Punct(b'(')) {
        return (tokens.len() == 1 && *name == "test").then_some(false);
    }
    let values: Vec<Option<bool>> = arguments(&tokens[2..matching(tokens, 1)])
        .into_iter()
        .map(predicate)
        .collect();
    match *name {
        "all" if values.contains(&Some(false)) => Some(false),
        "all" => values.iter().all(|v| *v == Some(true)).then_some(true),
        "any" if values.contains(&Some(true)) => Some(true),
        "any" => values.iter().all(|v| *v == Some(false)).then_some(false),
        "not" => values.first().copied().flatten().map(|value| !value),
        _ => None,
    }
}

fn arguments<'t, 'a>(tokens: &'t [Token<'a>]) -> Vec<&'t [Token<'a>]> {
    let mut parts = Vec::new();
    let (mut start, mut index) = (0, 0);
    while index < tokens.len() {
        match tokens[index] {
            Punct(b'(') => index = matching(tokens, index),
            Punct(b',') => {
                parts.push(&tokens[start..index]);
                start = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    if start < tokens.len() {
        parts.push(&tokens[start..]);
    }
    parts
}

fn gates_test(body: &[Token]) -> bool {
    let path_end = body
        .iter()
        .position(|token| matches!(token, Punct(b'(' | b'=')))
        .unwrap_or(body.len());
    match body[..path_end].last() {
        Some(Word("test")) => true,
        Some(Word("cfg")) if path_end == 1 && body.get(1) == Some(&Punct(b'(')) => {
            predicate(&body[2..matching(body, 1)]) == Some(false)
        }
        _ => false,
    }
}

fn shape(tokens: &[Token], mut index: usize) -> Shape {
    loop {
        let next = tokens.get(index + 1).copied();
        match tokens.get(index) {
            Some(Word("pub")) if next == Some(Punct(b'(')) => {
                index = matching(tokens, index + 1) + 1;
            }
            Some(Word("pub" | "default" | "auto")) if matches!(next, Some(Word(_))) => index += 1,
            Some(Word("unsafe" | "async" | "const"))
                if matches!(
                    next,
                    Some(Word("fn" | "impl" | "trait" | "unsafe" | "extern"))
                ) =>
            {
                index += 1;
            }
            Some(Word("extern")) if matches!(next, Some(Text(_))) => index += 2,
            Some(Word("fn" | "mod" | "impl" | "struct" | "enum" | "trait" | "macro_rules")) => {
                return Shape::Item
            }
            Some(Word("union")) if matches!(next, Some(Word(_))) => return Shape::Item,
            Some(Word("extern")) if next == Some(Punct(b'{')) => return Shape::Item,
            Some(Word("if" | "match" | "while" | "for" | "loop" | "unsafe" | "async"))
            | Some(Punct(b'{')) => return Shape::Block,
            Some(Word("const")) if next == Some(Punct(b'{')) => return Shape::Block,
            Some(Word("use" | "let" | "const" | "static" | "type" | "extern")) => {
                return Shape::Statement
            }
            _ => return Shape::Other,
        }
    }
}

fn block_continues(shape: Shape, pattern_done: bool, next: Option<Token>) -> bool {
    match next {
        Some(Punct(b'.' | b'?' | b'=') | Word("else")) => true,
        Some(Punct(b'|') | Word("if")) => shape == Shape::Other && !pattern_done,
        _ => false,
    }
}

fn gated_end(tokens: &[Token], mut index: usize) -> usize {
    while let Some(next) = attribute(tokens, index) {
        index = next.end;
    }
    let shape = shape(tokens, index);
    let mut after_arrow = false;
    let mut macro_body = false;
    while index < tokens.len() {
        match tokens[index] {
            Punct(b'(' | b'[') => index = matching(tokens, index),
            Punct(b'{') => {
                let close = matching(tokens, index);
                let next = tokens.get(close + 1).copied();
                match shape {
                    Shape::Item => return close + 1,
                    Shape::Statement => {}
                    _ if block_continues(shape, after_arrow || macro_body, next) => {}
                    _ => return close + 1 + usize::from(matches!(next, Some(Punct(b',' | b';')))),
                }
                index = close;
            }
            Punct(b';') => return index + 1,
            Punct(b',') if matches!(shape, Shape::Other | Shape::Block) => return index + 1,
            Punct(b')' | b']' | b'}') => return index,
            Punct(b'=') if tokens.get(index + 1) == Some(&Punct(b'>')) => after_arrow = true,
            Punct(b'!') => macro_body = tokens.get(index + 1) == Some(&Punct(b'{')),
            _ => {}
        }
        index += 1;
    }
    tokens.len()
}

fn test_tokens(tokens: &[Token]) -> (Vec<bool>, bool) {
    let mut test = vec![false; tokens.len()];
    let mut whole_file = false;
    let mut depth = 0_usize;
    for index in 0..tokens.len() {
        match tokens[index] {
            Punct(b'{') => depth += 1,
            Punct(b'}') => depth = depth.saturating_sub(1),
            _ => {}
        }
        let Some(found) = attribute(tokens, index).filter(|found| gates_test(found.body)) else {
            continue;
        };
        let end = match found.inner {
            true => enclosing_end(tokens, found.end),
            false => gated_end(tokens, found.end),
        };
        whole_file |= found.inner && depth == 0;
        let end = end.min(tokens.len());
        test[index..end].fill(true);
    }
    (test, whole_file)
}

fn file_refs(tokens: &[Token], test: &[bool]) -> Vec<FileRef> {
    let mut refs = Vec::new();
    let mut inline: Vec<(usize, String)> = Vec::new();
    let mut path = None;
    let mut index = 0;
    while index < tokens.len() {
        inline.retain(|(end, _)| *end > index);
        if let Some(found) = attribute(tokens, index) {
            if let [Word("path"), Punct(b'='), Text(value)] = found.body {
                path = Some(value.to_string());
            }
            index = found.end;
            continue;
        }
        let target = match tokens[index..] {
            [Word("mod"), Word(name), Punct(b';'), ..] => Some(match path.take() {
                Some(path) => Target::Path(path),
                None => Target::Module(name.to_string()),
            }),
            [Word("include"), Punct(b'!'), Punct(b'('), Text(file), Punct(b')'), ..] => {
                Some(Target::Include(file.to_string()))
            }
            _ => None,
        };
        if let Some(target) = target {
            refs.push(FileRef {
                target,
                inline: inline.iter().map(|(_, name)| name.clone()).collect(),
                test_only: test[index],
            });
        }
        if let [Word("mod"), Word(name), Punct(b'{'), ..] = tokens[index..] {
            inline.push((matching(tokens, index + 2), name.to_string()));
        }
        if matches!(tokens[index], Punct(b';' | b'{' | b'}')) {
            path = None;
        }
        index += 1;
    }
    refs
}

pub fn parse(source: &str) -> Parsed {
    let tokens = tokens(source);
    let (test, test_only) = test_tokens(&tokens);
    let literals = tokens
        .iter()
        .zip(&test)
        .filter_map(|(token, test_only)| match token {
            Text(text) => Some(Literal {
                text: text.to_string(),
                test_only: *test_only,
            }),
            _ => None,
        })
        .collect();
    Parsed {
        literals,
        refs: file_refs(&tokens, &test),
        test_only,
    }
}

fn module_dir(file: &Path) -> PathBuf {
    let parent = file.parent().unwrap_or(file);
    match file.file_stem().and_then(|stem| stem.to_str()) {
        Some("lib" | "main" | "mod") | None => parent.to_path_buf(),
        Some(stem) => parent.join(stem),
    }
}

fn resolved(file: &Path, reference: &FileRef) -> Vec<PathBuf> {
    let parent = file.parent().unwrap_or(file);
    let nested = reference
        .inline
        .iter()
        .fold(module_dir(file), |dir, name| dir.join(name));
    match &reference.target {
        Target::Module(name) => vec![
            nested.join(format!("{name}.rs")),
            nested.join(name).join("mod.rs"),
        ],
        Target::Path(path) if reference.inline.is_empty() => vec![parent.join(path)],
        Target::Path(path) => vec![nested.join(path)],
        Target::Include(path) => vec![parent.join(path)],
    }
}

pub fn test_only_files(files: &BTreeMap<PathBuf, Parsed>) -> BTreeSet<PathBuf> {
    let mut referrers: BTreeMap<PathBuf, Vec<(&PathBuf, bool)>> = BTreeMap::new();
    for (file, parsed) in files {
        for reference in &parsed.refs {
            for target in resolved(file, reference) {
                referrers
                    .entry(target)
                    .or_default()
                    .push((file, reference.test_only));
            }
        }
    }
    let mut test_only: BTreeSet<PathBuf> = files
        .iter()
        .filter(|(_, parsed)| parsed.test_only)
        .map(|(file, _)| file.clone())
        .collect();
    loop {
        let more: Vec<PathBuf> = referrers
            .iter()
            .filter(|(target, _)| !test_only.contains(*target))
            .filter(|(_, from)| {
                from.iter()
                    .all(|(file, gated)| *gated || test_only.contains(*file))
            })
            .map(|(target, _)| target.clone())
            .collect();
        if more.is_empty() {
            return test_only;
        }
        test_only.extend(more);
    }
}
