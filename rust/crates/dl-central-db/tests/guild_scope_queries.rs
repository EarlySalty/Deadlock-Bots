use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[path = "guild_scope_queries/restriction.rs"]
mod restriction;
mod support;

use restriction::restricts_guild;
use support::{guild_tables, migrations, registry, sql_tokens};

const EXCEPTIONS: &str = include_str!("guild_scope_exceptions.txt");
const BASELINE: &str = include_str!("guild_scope_baseline.txt");
const LAST_BEFORE_REGISTRY: i64 = 20261229180000;

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(start, _)| {
        let before = start.checked_sub(1).map(|i| text.as_bytes()[i]);
        let after = text.as_bytes().get(start + word.len()).copied();
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    })
}

struct Literal {
    text: String,
    test_only: bool,
}

#[derive(Default)]
struct Scanner {
    literals: Vec<Literal>,
    depth: usize,
    test_depth: Option<usize>,
    pending_test: bool,
    test_modules: Vec<String>,
}

impl Scanner {
    fn open(&mut self) {
        if self.pending_test && self.test_depth.is_none() {
            self.test_depth = Some(self.depth);
        }
        self.pending_test = false;
        self.depth += 1;
    }

    fn close(&mut self) {
        self.depth = self.depth.saturating_sub(1);
        if self.test_depth == Some(self.depth) {
            self.test_depth = None;
        }
    }

    fn end_statement(&mut self, source: &str, end: usize) {
        if !self.pending_test {
            return;
        }
        let name = source[..end]
            .rsplit_once("mod ")
            .map(|(_, name)| name.trim());
        if let Some(name) = name.filter(|name| name.bytes().all(is_word)) {
            self.test_modules.push(name.to_string());
        }
        self.pending_test = false;
    }

    fn literal(&mut self, text: &str) {
        self.literals.push(Literal {
            text: text.to_string(),
            test_only: self.test_depth.is_some() || self.pending_test,
        });
    }
}

fn raw_string(source: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = source.as_bytes();
    if bytes[start] != b'r' || (start > 0 && is_word(bytes[start - 1]) && bytes[start - 1] != b'b')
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
    rest.windows(2)
        .position(|w| w == b"*/")
        .map_or(rest.len(), |p| p + 2)
}

fn step(scanner: &mut Scanner, source: &str, i: usize) -> usize {
    let bytes = source.as_bytes();
    let rest = &bytes[i..];
    if rest.starts_with(b"//") {
        return i + skip_line(rest);
    }
    if rest.starts_with(b"/*") {
        return i + skip_block_comment(rest);
    }
    if rest.starts_with(b"#[cfg(test)]") {
        scanner.pending_test = true;
        return i + "#[cfg(test)]".len();
    }
    if let Some((text, next)) = raw_string(source, i) {
        scanner.literal(text);
        return next;
    }
    match bytes[i] {
        b'"' => {
            let end = quoted_end(bytes, i + 1, b'"');
            scanner.literal(&source[i + 1..end]);
            return end + 1;
        }
        b'\'' => return char_end(source, i),
        b'{' => scanner.open(),
        b'}' => scanner.close(),
        b';' => scanner.end_statement(source, i),
        _ => {}
    }
    i + 1
}

fn scan(source: &str) -> Scanner {
    let mut scanner = Scanner::default();
    let mut i = 0;
    while i < source.len() {
        i = step(&mut scanner, source, i);
    }
    scanner
}

fn unescaped(literal: &str) -> String {
    literal
        .replace("\\\r\n", " ")
        .replace("\\\n", " ")
        .replace("\\n", "\n")
        .replace("\\t", " ")
        .replace("\\\"", "\"")
}

fn normalized_sql(literal: &str) -> String {
    unescaped(literal)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_unscoped_query(literal: &str, tables: &[String]) -> bool {
    let sql = unescaped(literal);
    let is_sql = [
        "SELECT", "INSERT", "UPDATE", "DELETE", "FROM", "JOIN", "TRUNCATE",
    ]
    .iter()
    .any(|keyword| has_word(&sql, keyword));
    is_sql && tables.iter().any(|table| has_word(&sql, table)) && !restricts_guild(&sql, tables)
}

fn fingerprint(sql: &str) -> String {
    let hash = sql.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn source_files(workspace: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for group in ["crates", "bin"] {
        let members = std::fs::read_dir(workspace.join(group)).expect("workspace group");
        for member in members.flatten() {
            rust_files(&member.path().join("src"), &mut files);
        }
    }
    files.sort();
    files
}

fn test_only_file(path: &Path, test_modules: &BTreeSet<PathBuf>) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    name == "tests.rs"
        || name == "testing.rs"
        || name.ends_with("_tests.rs")
        || path.components().any(|part| part.as_os_str() == "tests")
        || test_modules
            .iter()
            .any(|module| path.starts_with(module) || path == module.with_extension("rs"))
}

fn module_dir(file: &Path) -> PathBuf {
    let parent = file.parent().unwrap_or(file);
    match file.file_stem().and_then(|stem| stem.to_str()) {
        Some("lib" | "main" | "mod") | None => parent.to_path_buf(),
        Some(stem) => parent.join(stem),
    }
}

fn find_unscoped() -> BTreeSet<(String, String)> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root");
    let tables = guild_tables();
    let mut scanned = Vec::new();
    let mut test_modules = BTreeSet::new();
    for path in source_files(workspace) {
        let source = std::fs::read_to_string(&path).expect("read source file");
        let scanner = scan(&source);
        for module in &scanner.test_modules {
            test_modules.insert(module_dir(&path).join(module));
        }
        scanned.push((path, scanner.literals));
    }
    let mut found = BTreeSet::new();
    for (path, literals) in scanned {
        if test_only_file(&path, &test_modules) {
            continue;
        }
        let file = path
            .strip_prefix(workspace)
            .expect("path in workspace")
            .to_string_lossy()
            .into_owned();
        for literal in literals.iter().filter(|literal| !literal.test_only) {
            if is_unscoped_query(&literal.text, &tables) {
                found.insert((file.clone(), fingerprint(&normalized_sql(&literal.text))));
            }
        }
    }
    found
}

fn listed(content: &str) -> BTreeMap<(String, String), String> {
    content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let mut fields = line.split('\t');
            let file = fields.next().unwrap_or_default().to_string();
            let hash = fields.next().unwrap_or_default().to_string();
            let note = fields.next().unwrap_or_default().to_string();
            assert!(!note.trim().is_empty(), "Zeile ohne Begründung: {line}");
            ((file, hash), note)
        })
        .collect()
}

fn owner(file: &str) -> &'static str {
    const OWNERS: &[(&str, &str)] = &[
        ("dl-central-db", "P1"),
        ("dl-verbinder", "P1"),
        ("twitch_invite_sync", "P4"),
        ("patchnotes_dispatch", "P14"),
        ("journeyglue", "P7"),
        ("onboardglue", "P8"),
        ("discord_pages", "P8"),
        ("serversync", "P8"),
        ("scam_revoke", "P9"),
        ("dl-community/src/coaching", "P10"),
        ("dl-community/src/scrim_signup", "P10"),
        ("dl-community/src/concierge", "P10"),
        ("dl-bot/src/coaching_", "P10"),
        ("dl-bot/src/scrim", "P10"),
        ("dl-bot/src/turnier", "P10"),
        ("dl-bot/src/pugglue", "P10"),
        ("dl-squads", "P10"),
        ("dl-community/src/brain_", "P13"),
        ("passive_help", "P13"),
        ("answer_support", "P13"),
        ("aiglue", "P13"),
        ("asker_scope", "P13"),
        ("brain_followup", "P13"),
        ("crates/dl-brain/", "P13"),
        ("clip", "P22"),
        ("dl-voice", "P6"),
        ("dl-activity", "P7"),
        ("dl-stats", "P7"),
        ("dl-community", "P8"),
        ("dl-moderation", "P9"),
        ("dl-bridges", "P11"),
        ("dl-ai", "P12"),
        ("dl-dashboard", "P17"),
        ("dl-discord", "P4"),
        ("bin/dl-mcp", "P4"),
        ("dl-bot/src/master", "P4"),
        ("dl-bot/src/mcp", "P4"),
        ("dl-bot/src/wiring", "P21"),
        ("dl-bot/src/main.rs", "P21"),
        ("modglue", "P21"),
    ];
    OWNERS
        .iter()
        .find(|(part, _)| file.contains(part))
        .map_or("offen", |(_, package)| package)
}

#[test]
fn abfragen_auf_servertabellen_nennen_den_server() {
    let found = find_unscoped();
    let exceptions = listed(EXCEPTIONS);
    let baseline = listed(BASELINE);
    let known: BTreeSet<_> = exceptions.keys().chain(baseline.keys()).cloned().collect();

    let new: Vec<String> = found
        .difference(&known)
        .map(|(file, hash)| format!("{file}\t{hash}\t{}", owner(file)))
        .collect();
    let stale: Vec<String> = known
        .difference(&found)
        .map(|(file, hash)| format!("{file}\t{hash}"))
        .collect();

    assert!(
        new.is_empty(),
        "Abfrage auf eine Servertabelle ohne guild_id:\n{}",
        new.join("\n")
    );
    assert!(
        stale.is_empty(),
        "Zeile passt zu keiner Abfrage mehr:\n{}",
        stale.join("\n")
    );
}

#[test]
fn quelltextsuche_erkennt_abfragen_und_laesst_tests_aus() {
    let tables = vec!["voice.voice_stats".to_string()];
    let source = r##"
        const A: &str = "SELECT 1 FROM voice.voice_stats \
                         WHERE user_id = $1";
        fn b() { let _ = r#"DELETE FROM voice.voice_stats WHERE guild_id = $1"#; }
        fn c() { let _ = ('"', '{', "SELECT 1 FROM voice.voice_stats_old"); }
        #[cfg(test)]
        mod tests { const T: &str = "SELECT 2 FROM voice.voice_stats"; }
        #[cfg(test)]
        mod extern_tests;
    "##;
    let scanner = scan(source);
    let hits: Vec<String> = scanner
        .literals
        .iter()
        .filter(|literal| !literal.test_only)
        .filter(|literal| is_unscoped_query(&literal.text, &tables))
        .map(|literal| normalized_sql(&literal.text))
        .collect();
    assert_eq!(hits, ["SELECT 1 FROM voice.voice_stats WHERE user_id = $1"]);
    assert_eq!(scanner.test_modules, ["extern_tests"]);

    let tables = vec!["voice.voice_stats".to_string(), "core.other".to_string()];
    for sql in UNSCOPED {
        assert!(is_unscoped_query(sql, &tables), "muss auffallen: {sql}");
    }
    for sql in SCOPED {
        assert!(!is_unscoped_query(sql, &tables), "ist eingeschränkt: {sql}");
    }
}

const UNSCOPED: &[&str] = &[
    "SELECT guild_id, total FROM voice.voice_stats WHERE user_id = $1",
    "SELECT guild_id = $1 FROM voice.voice_stats",
    "SELECT count(*) FILTER (WHERE guild_id = $1) FROM voice.voice_stats",
    "SELECT CASE WHEN guild_id = $1 THEN 1 END FROM voice.voice_stats",
    "DELETE FROM voice.voice_stats WHERE user_id = $1 RETURNING guild_id",
    "UPDATE voice.voice_stats SET guild_id = $1 WHERE user_id = $2",
    "SELECT user_id FROM voice.voice_stats ORDER BY guild_id",
    "SELECT guild_id, count(*) FROM voice.voice_stats GROUP BY guild_id",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id <> $1",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id != $1",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id >= $1",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id IS NOT NULL",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id IS DISTINCT FROM $1",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id NOT IN ($1, $2)",
    "SELECT 1 FROM voice.voice_stats WHERE NOT guild_id = $1",
    "SELECT 1 FROM voice.voice_stats WHERE NOT (user_id = $2 AND guild_id = $1)",
    "SELECT 1 FROM voice.voice_stats a JOIN core.other b ON a.guild_id = b.guild_id",
    "SELECT 1 FROM voice.voice_stats a JOIN core.other b USING (guild_id)",
    "SELECT 1 FROM voice.voice_stats a WHERE (a.guild_id, a.user_id) IN \
     (SELECT b.guild_id, b.user_id FROM core.other b)",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id IN (SELECT guild_id FROM core.other)",
    "SELECT 1 FROM voice.voice_stats -- WHERE guild_id = $1",
    "SELECT 1 FROM voice.voice_stats WHERE note = 'guild_id = 1'",
    "INSERT INTO voice.voice_stats (user_id) VALUES ($1)",
    "INSERT INTO voice.voice_stats (user_id) VALUES ($1) ON CONFLICT (guild_id) DO NOTHING",
    "INSERT INTO voice.voice_stats (guild_id, user_id) SELECT guild_id, user_id FROM core.other",
    "INSERT INTO archive.copy (guild_id) SELECT guild_id FROM voice.voice_stats",
    "SELECT 1 FROM voice.voice_stats WHERE ($1::bigint IS NULL OR guild_id = $1)",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = $1 OR user_id = $2",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = $1 OR guild_id IS NULL",
    "SELECT 1 FROM voice.voice_stats WHERE user_id = $2 AND (guild_id = $1 OR $1 IS NULL)",
    "SELECT 1 FROM voice.voice_stats WHERE CASE WHEN $1 THEN guild_id = $2 ELSE TRUE END",
    "SELECT DISTINCT ON (user_id) guild_id = $1 FROM voice.voice_stats",
];

const SCOPED: &[&str] = &[
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = $1",
    "SELECT 1 FROM voice.voice_stats WHERE $1 = guild_id",
    "SELECT 1 FROM voice.voice_stats v WHERE user_id = $2 AND v.guild_id::text = $1",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id=core.home_guild_id()",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = ANY($1::bigint[])",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id IN ($1, $2)",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id IS NOT DISTINCT FROM $1",
    "SELECT 1 FROM voice.voice_stats WHERE (guild_id, user_id) = ($1, $2)",
    "SELECT 1 FROM voice.voice_stats WHERE ($1, $2) = (user_id, guild_id)",
    "SELECT 1 FROM voice.voice_stats WHERE (guild_id, user_id) IN \
     (SELECT * FROM UNNEST($1::bigint[], $2::bigint[]))",
    "SELECT 1 FROM voice.voice_stats WHERE (user_id = $2 OR user_id = $3) AND (guild_id = $1)",
    "SELECT 1 FROM core.other b JOIN voice.voice_stats a ON a.id = b.id AND a.guild_id = $1",
    "SELECT user_id FROM voice.voice_stats GROUP BY user_id, guild_id HAVING guild_id = $1",
    "SELECT EXISTS (SELECT 1 FROM voice.voice_stats WHERE guild_id = $1)",
    "UPDATE voice.voice_stats SET total = 0 WHERE guild_id = $1 RETURNING user_id",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = ",
    "INSERT INTO voice.voice_stats (guild_id, user_id) VALUES ($1, $2) \
     ON CONFLICT (guild_id, user_id) DO UPDATE SET total = EXCLUDED.total",
    "INSERT INTO voice.voice_stats (guild_id, user_id) SELECT $1, user_id FROM public.people",
    "INSERT INTO voice.voice_stats (guild_id, user_id) \
     SELECT guild_id, user_id FROM core.other WHERE guild_id = $1",
    "SELECT 1 FROM voice.voice_stats WHERE (guild_id = $1 OR guild_id = $2)",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = $1 AND ($2::text IS NULL OR state = $2)",
    "SELECT 1 FROM core.other b JOIN voice.voice_stats a ON a.id = b.id AND a.guild_id = $1 \
     WHERE b.x = $2 OR b.y = $3",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = $1 \
     AND CASE WHEN user_id = $2 OR user_id = $3 THEN TRUE END",
    "SELECT 1 FROM core.other b WHERE b.x = $2 OR EXISTS \
     (SELECT 1 FROM voice.voice_stats WHERE guild_id = $1)",
];

fn created_tables(tokens: &[String]) -> Vec<String> {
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

#[test]
fn neue_tabellen_stehen_in_der_registry() {
    let sample = sql_tokens(
        "CREATE TABLE a (x int); CREATE UNLOGGED TABLE IF NOT EXISTS s.b (x int);
         CREATE TEMP TABLE c (x int); CREATE TABLE s.p PARTITION OF s.b DEFAULT;",
    );
    assert_eq!(created_tables(&sample), ["public.a", "s.b"]);

    let registry = registry();
    let missing: Vec<String> = migrations()
        .into_iter()
        .filter(|(version, _)| *version > LAST_BEFORE_REGISTRY)
        .flat_map(|(_, tokens)| created_tables(&tokens))
        .filter(|table| !registry.contains_key(table))
        .collect();
    assert!(
        missing.is_empty(),
        "Neue Tabellen ohne Registry-Zeile: {missing:?}"
    );
}
