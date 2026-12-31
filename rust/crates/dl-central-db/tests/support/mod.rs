use std::{collections::BTreeMap, path::Path};

const OPERATORS: [&str; 10] = ["->>", "<>", "!=", "<=", ">=", "::", "=>", ":=", "||", "->"];

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '"')
}

fn string_end(rest: &str) -> usize {
    let mut chars = rest.char_indices().skip(1).peekable();
    while let Some((index, c)) = chars.next() {
        if c == '\'' && chars.next_if(|(_, next)| *next == '\'').is_none() {
            return index + 1;
        }
    }
    rest.len()
}

fn dollar_end(rest: &str) -> usize {
    let name = rest[1..]
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(rest.len() - 1);
    let end = 1 + name;
    end + usize::from(rest[end..].starts_with('$'))
}

fn next_token(rest: &str) -> (Option<String>, usize) {
    if rest.starts_with("--") {
        return (None, rest.find('\n').unwrap_or(rest.len()));
    }
    if rest.starts_with("/*") {
        return (None, rest.find("*/").map_or(rest.len(), |end| end + 2));
    }
    if let Some(operator) = OPERATORS.iter().find(|op| rest.starts_with(**op)) {
        return (Some(operator.to_string()), operator.len());
    }
    let first = rest.chars().next().unwrap_or(' ');
    let length = match first {
        '\'' => string_end(rest),
        '$' => dollar_end(rest),
        c if is_name_char(c) => rest.find(|c: char| !is_name_char(c)).unwrap_or(rest.len()),
        c => c.len_utf8(),
    };
    let token = match first {
        '\'' => rest[..length].to_string(),
        _ => rest[..length].replace('"', "").to_lowercase(),
    };
    (Some(token), length)
}

pub fn sql_tokens(sql: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut rest = sql.trim_start();
    while !rest.is_empty() {
        let (token, length) = next_token(rest);
        tokens.extend(token);
        rest = rest[length..].trim_start();
    }
    tokens
}

pub fn closing(tokens: &[String], open: usize) -> usize {
    let mut depth = 0_usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        match token.as_str() {
            "(" => depth += 1,
            ")" => {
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

pub fn migrations() -> Vec<(i64, Vec<String>)> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut files: Vec<(i64, Vec<String>)> = std::fs::read_dir(directory)
        .expect("migrations directory")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "sql"))
        .map(|path| {
            let version = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.split('_').next())
                .and_then(|version| version.parse().ok())
                .expect("migration version");
            let sql = std::fs::read_to_string(&path).expect("read migration");
            (version, sql_tokens(&sql))
        })
        .collect();
    files.sort();
    files
}

fn inserted_rows(tokens: &[String]) -> Vec<(String, String)> {
    const HEAD: [&str; 3] = ["insert", "into", "core.guild_table_registry"];
    let mut rows = Vec::new();
    let starts =
        (0..tokens.len()).filter(|start| tokens[*start..].iter().take(3).eq(HEAD.iter().copied()));
    for start in starts {
        let columns = start + HEAD.len();
        let leading: Vec<&str> = tokens[columns..]
            .iter()
            .take(6)
            .map(String::as_str)
            .collect();
        assert_eq!(
            leading,
            ["(", "schema_name", ",", "table_name", ",", "scope"],
            "registry insert must list schema_name, table_name, scope first"
        );
        let mut next = closing(tokens, columns) + 1;
        assert_eq!(
            tokens.get(next).map(String::as_str),
            Some("values"),
            "registry insert must use VALUES"
        );
        next += 1;
        while tokens.get(next).is_some_and(|token| token == "(") {
            let value = |offset: usize| tokens[next + offset].trim_matches('\'');
            rows.push((format!("{}.{}", value(1), value(3)), value(5).to_string()));
            next = closing(tokens, next) + 1;
            next += usize::from(tokens.get(next).is_some_and(|token| token == ","));
        }
    }
    rows
}

fn rescoped_rows(tokens: &[String]) -> Vec<(String, String)> {
    const HEAD: [&str; 5] = ["update", "core.guild_table_registry", "set", "scope", "="];
    const KEY: [&str; 9] = [
        "where",
        "(",
        "schema_name",
        ",",
        "table_name",
        ")",
        "in",
        "(",
        "(",
    ];
    let mut rows = Vec::new();
    let starts = (0..tokens.len()).filter(|start| {
        tokens[*start..]
            .iter()
            .take(2)
            .eq(HEAD[..2].iter().copied())
    });
    for start in starts {
        let statement: Vec<String> = tokens[start..]
            .iter()
            .take_while(|token| *token != ";")
            .cloned()
            .collect();
        if !statement.iter().any(|token| token == "scope") {
            continue;
        }
        let key = statement
            .windows(KEY.len())
            .position(|window| window.iter().map(String::as_str).eq(KEY));
        let (true, Some(key)) = (
            statement.iter().take(HEAD.len()).eq(HEAD.iter().copied()),
            key,
        ) else {
            panic!("registry update must set scope first and name its tables: {statement:?}");
        };
        let scope = statement[HEAD.len()].trim_matches('\'');
        let mut next = key + KEY.len() - 1;
        while statement.get(next).is_some_and(|token| token == "(") {
            let value = |offset: usize| statement[next + offset].trim_matches('\'');
            rows.push((format!("{}.{}", value(1), value(3)), scope.to_string()));
            next = closing(&statement, next) + 1;
            next += usize::from(statement.get(next).is_some_and(|token| token == ","));
        }
    }
    rows
}

pub fn registry() -> BTreeMap<String, String> {
    let mut registry = BTreeMap::new();
    for (_, tokens) in migrations() {
        for (table, scope) in inserted_rows(&tokens) {
            registry.entry(table).or_insert(scope);
        }
        registry.extend(rescoped_rows(&tokens));
    }
    registry
}

pub fn guild_tables() -> Vec<String> {
    registry()
        .into_iter()
        .filter(|(_, scope)| scope == "guild")
        .map(|(table, _)| table)
        .collect()
}

const LAST_BEFORE_REGISTRY: i64 = 20261229180000;

pub fn created_tables(tokens: &[String]) -> Vec<String> {
    let mut tables = Vec::new();
    for start in (0..tokens.len()).filter(|start| tokens[*start] == "create") {
        let mut words = tokens[start + 1..]
            .iter()
            .map(String::as_str)
            .skip_while(|word| ["or", "replace", "global", "local", "unlogged"].contains(word));
        if words.next() != Some("table") {
            continue;
        }
        let mut words = words.skip_while(|word| ["if", "not", "exists"].contains(word));
        let Some(name) = words.next() else {
            continue;
        };
        if words.next() == Some("partition") {
            continue;
        }
        tables.push(match name.contains('.') {
            true => name.to_string(),
            false => format!("public.{name}"),
        });
    }
    tables
}

pub fn tables_created_since_registry() -> Vec<String> {
    migrations()
        .into_iter()
        .filter(|(version, _)| *version > LAST_BEFORE_REGISTRY)
        .flat_map(|(_, tokens)| created_tables(&tokens))
        .collect()
}
