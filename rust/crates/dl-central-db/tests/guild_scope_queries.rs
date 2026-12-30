use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[path = "guild_scope_queries/blocks.rs"]
mod blocks;
#[path = "guild_scope_queries/restriction.rs"]
mod restriction;
#[path = "guild_scope_queries/source.rs"]
mod source;
mod support;

use restriction::restricts_guild;
use source::{parse, test_only_files, Parsed};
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

fn find_unscoped() -> BTreeSet<(String, String)> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root");
    let tables = guild_tables();
    let files: BTreeMap<PathBuf, Parsed> = source_files(workspace)
        .into_iter()
        .map(|path| {
            let source = std::fs::read_to_string(&path).expect("read source file");
            (path, parse(&source))
        })
        .collect();
    let skipped = test_only_files(&files);
    let mut found = BTreeSet::new();
    for (path, parsed) in files.iter().filter(|(path, _)| !skipped.contains(*path)) {
        let file = path
            .strip_prefix(workspace)
            .expect("path in workspace")
            .to_string_lossy()
            .into_owned();
        for literal in parsed.literals.iter().filter(|literal| !literal.test_only) {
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
    let parsed = parse(source);
    let hits: Vec<String> = parsed
        .literals
        .iter()
        .filter(|literal| !literal.test_only)
        .filter(|literal| is_unscoped_query(&literal.text, &tables))
        .map(|literal| normalized_sql(&literal.text))
        .collect();
    assert_eq!(hits, ["SELECT 1 FROM voice.voice_stats WHERE user_id = $1"]);
    for (case, test_only) in GATES {
        let parsed = parse(case);
        let marked = |name: &str| -> Vec<bool> {
            parsed
                .literals
                .iter()
                .filter(|literal| literal.text == name)
                .map(|literal| literal.test_only)
                .collect()
        };
        assert_eq!(marked("in"), [*test_only], "Testschalter: {case}");
        assert!(!marked("out").contains(&true), "läuft über: {case}");
        assert!(!marked("out").is_empty(), "ohne Folgestelle: {case}");
    }
    externe_testdateien();

    let tables = vec!["voice.voice_stats".to_string(), "core.other".to_string()];
    for sql in UNSCOPED {
        assert!(is_unscoped_query(sql, &tables), "muss auffallen: {sql}");
    }
    for sql in SCOPED {
        assert!(!is_unscoped_query(sql, &tables), "ist eingeschränkt: {sql}");
    }
}

fn externe_testdateien() {
    let files: BTreeMap<PathBuf, Parsed> = [
        (
            "src/lib.rs",
            r#"#[cfg(test)] mod a; #[cfg(all(test, feature = "testing"))] mod b;
               #[cfg(any(test, feature = "testing"))] mod testing; mod tests; mod c;"#,
        ),
        (
            "src/a.rs",
            r#"mod child; #[path = "a_more.rs"] mod more; include!("a_included.rs");"#,
        ),
        ("src/a/child.rs", ""),
        ("src/a_more.rs", ""),
        ("src/a_included.rs", ""),
        ("src/b/mod.rs", ""),
        ("src/testing.rs", ""),
        ("src/tests.rs", ""),
        (
            "src/c.rs",
            r#"#[cfg(test)] #[path = "c_checks.rs"] mod checks;
               #[cfg(test)] mod pg { mod flow; }
               #[cfg(test)] mod shared; #[cfg(unix)] #[path = "c/shared.rs"] mod real;
               mod next;"#,
        ),
        ("src/c_checks.rs", ""),
        ("src/c/pg/flow.rs", ""),
        ("src/c/shared.rs", ""),
        ("src/c/next.rs", ""),
        ("src/inner.rs", "#![cfg(test)]"),
    ]
    .into_iter()
    .map(|(path, source)| (PathBuf::from(path), parse(source)))
    .collect();
    let skipped: Vec<String> = test_only_files(&files)
        .into_iter()
        .filter(|path| files.contains_key(path))
        .map(|path| path.to_string_lossy().into_owned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    assert_eq!(
        skipped,
        [
            "src/a.rs",
            "src/a/child.rs",
            "src/a_included.rs",
            "src/a_more.rs",
            "src/b/mod.rs",
            "src/c/pg/flow.rs",
            "src/c_checks.rs",
            "src/inner.rs",
        ]
    );
}

const GATES: &[(&str, bool)] = &[
    (
        r#"fn f() { #[cfg(test)] record! { "in" } if a { "out"; } }"#,
        true,
    ),
    (
        r#"fn f() { g('\'','"'); } #[cfg(test)] fn h() { "in" } fn i() { "out"; }"#,
        true,
    ),
    (
        r#"struct S { #[cfg(test)] a: [u8; "in"], b: [u8; "out"] } fn f() { "out"; }"#,
        true,
    ),
    (
        r#"struct S { #[cfg(test)] a: u8 } impl S { fn f() { "out"; } } const A: &str = "in";"#,
        false,
    ),
    (
        r#"struct S { #[cfg(test)] a: Faults } impl S { #[cfg(test)] fn f() { "in"; } fn g() { "out"; } }"#,
        true,
    ),
    (r#"enum E { #[cfg(test)] A = "in", B = "out" }"#, true),
    (
        r#"enum E { #[cfg(test)] A { x: [u8; "in"] }, B = "out" }"#,
        true,
    ),
    (
        r#"fn f() { match x { #[cfg(test)] A => "in", B => "out", } }"#,
        true,
    ),
    (
        r#"fn f() { match x { #[cfg(test)] A { y } if y => { "in" } B => "out", } }"#,
        true,
    ),
    (
        r#"fn f() { match x { #[cfg(test)] A | B => { "in" } | C => "out", } }"#,
        true,
    ),
    (
        r#"fn f() { match x { #[cfg(test)] A => "in" } "out"; }"#,
        true,
    ),
    (
        r#"fn f() { #[cfg(test)] let a = S { b: "in", c: 1 }; "out"; }"#,
        true,
    ),
    (
        r#"fn f() { #[cfg(test)] let (a, b): (u8, u8) = g("in"); "out"; }"#,
        true,
    ),
    (r#"fn f() { #[cfg(test)] hook("in", 1); "out"; }"#, true),
    (r#"fn f() { #[cfg(test)] self.hook = "in"; "out"; }"#, true),
    (r#"fn f() { #[cfg(test)] { "in"; } "out"; }"#, true),
    (
        r#"fn f() { #[cfg(test)] if a { "in"; } else if b { "in2"; } else { x("out_no") } "out"; }"#,
        true,
    ),
    (
        r#"fn f() { #[cfg(test)] if a { b(); } else { "in"; } "out"; }"#,
        true,
    ),
    (
        r#"fn f() { #[cfg(test)] if a { "in"; } if b { "out"; } }"#,
        true,
    ),
    (
        r#"fn f() { #[cfg(test)] for x in y { "in"; } "out"; }"#,
        true,
    ),
    (r#"fn f() { #[cfg(test)] record! { "in" } "out"; }"#, true),
    (r#"fn f() { g(#[cfg(test)] "in", "out"); }"#, true),
    (r#"fn f() { let a = [#[cfg(test)] "in"]; "out"; }"#, true),
    (
        r#"fn f(#[cfg(test)] a: [u8; "in"], b: [u8; "out"]) {}"#,
        true,
    ),
    (r#"S { #[cfg(test)] a: "in", b: "out" }"#, true),
    (
        r#"#[cfg(test)] use a::{b, c}; const A: &str = "out"; const B: &str = "in";"#,
        false,
    ),
    (
        r#"#[cfg(test)] const A: S = S { a: "in" }; const B: &str = "out";"#,
        true,
    ),
    (
        r#"#[cfg(test)] pub(crate) static A: &[&str] = &["in"]; const B: &str = "out";"#,
        true,
    ),
    (
        r#"#[cfg(test)] type A = [u8; "in"]; const B: &str = "out";"#,
        true,
    ),
    (
        r#"#[cfg(test)] mod x; const A: &str = "out"; const B: &str = "in";"#,
        false,
    ),
    (
        r#"#[cfg(test)] mod x { const A: &str = "in"; } const B: &str = "out";"#,
        true,
    ),
    (
        r#"#[cfg(test)] pub async fn f<A, B>(a: A) -> Result<A, B> { "in" } fn g() { "out"; }"#,
        true,
    ),
    (
        r#"#[cfg(test)] const fn f() { "in" } fn g() { "out"; }"#,
        true,
    ),
    (
        r#"#[cfg(test)] impl<A, B> T<A, B> for S where A: X, B: Y { fn f() { "in" } } const C: &str = "out";"#,
        true,
    ),
    (
        r#"#[cfg(test)] pub struct S<A, B> { a: [u8; "in"] } const C: &str = "out";"#,
        true,
    ),
    (
        r#"#[cfg(test)] struct S([u8; "in"]); const C: &str = "out";"#,
        true,
    ),
    (
        r#"#[cfg(test)] trait T { fn f() { "in" } } const C: &str = "out";"#,
        true,
    ),
    (
        r#"#[cfg(test)] macro_rules! m { () => { "in" } } const C: &str = "out";"#,
        true,
    ),
    (
        r#"#[cfg(test)] #[allow(dead_code)] #[derive(Debug)] fn f() { "in" } fn g() { "out"; }"#,
        true,
    ),
    (
        r#"#[allow(dead_code)] #[cfg(test)] /* a */ fn f() { "in" } fn g() { "out"; }"#,
        true,
    ),
    (
        r#"mod x { #![cfg(test)] const A: &str = "in"; } const B: &str = "out";"#,
        true,
    ),
    (r#"fn f() { #![cfg(test)] "in"; } fn g() { "out"; }"#, true),
    (r#"#[test] fn f() { "in" } fn g() { "out"; }"#, true),
    (
        r#"#[tokio::test] async fn f() { "in" } fn g() { "out"; }"#,
        true,
    ),
    (
        r#"#[tokio::test(start_paused = true)] async fn f() { "in" } fn g() { "out"; }"#,
        true,
    ),
    (r#"#[cfg( test )] fn f() { "in" } fn g() { "out"; }"#, true),
    (
        r#"#[cfg(all(test, feature = "testing"))] mod x { const A: &str = "in"; } const B: &str = "out";"#,
        true,
    ),
    (
        r#"#[cfg(all(unix, all(feature = "a", test)))] fn f() { "in" } fn g() { "out"; }"#,
        true,
    ),
    (
        r#"#[cfg(any(all(test, unix), test))] fn f() { "in" } fn g() { "out"; }"#,
        true,
    ),
    (
        r#"#[cfg(not(not(test)))] fn f() { "in" } fn g() { "out"; }"#,
        true,
    ),
    (
        r#"#[cfg(any(test, feature = "testing"))] fn f() { "in" } fn g() { "out"; }"#,
        false,
    ),
    (
        r#"#[cfg(not(test))] fn f() { "in" } fn g() { "out"; }"#,
        false,
    ),
    (
        r#"#[cfg(all(not(test), unix))] fn f() { "in" } fn g() { "out"; }"#,
        false,
    ),
    (
        r#"#[cfg(not(all(test, unix)))] fn f() { "in" } fn g() { "out"; }"#,
        false,
    ),
    (
        r#"#[cfg(feature = "testing")] fn f() { "in" } fn g() { "out"; }"#,
        false,
    ),
    (
        r#"#[cfg_attr(test, allow(dead_code))] fn f() { "in" } fn g() { "out"; }"#,
        false,
    ),
    (
        r#"#[cfg_attr(not(test), test_thing)] fn f() { "in" } fn g() { "out"; }"#,
        false,
    ),
    (r#"fn f() { if cfg!(test) { "in"; } "out"; }"#, false),
    (
        r##"#[doc = "#[cfg(test)]"] fn f() { "in" } /* /* */ #[cfg(test)] */ fn g() { "out"; }"##,
        false,
    ),
    (
        r##"fn f() { br#"}"#; '''; '{'; } #[cfg(test)] fn g() { "in" } fn h() { "out"; }"##,
        true,
    ),
];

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
    "SELECT 1 FROM core.other b JOIN voice.voice_stats a ON a.id = b.id AND a.guild_id = $1",
    "SELECT 1 FROM core.other b JOIN voice.voice_stats a ON a.id = b.id AND a.guild_id = $1 \
     WHERE b.x = $2 OR b.y = $3",
    "SELECT 1 FROM core.other b WHERE b.x = $2 OR EXISTS \
     (SELECT 1 FROM voice.voice_stats WHERE guild_id = $1)",
    "SELECT EXISTS (SELECT 1 FROM core.other p WHERE p.user_id = r.user_id) FROM \
     voice.voice_stats r WHERE r.guild_id = $1",
    "SELECT 1 FROM voice.voice_stats r WHERE r.guild_id = $1 AND EXISTS (SELECT 1 FROM \
     core.other o WHERE o.guild_id = o.guild_id)",
    "SELECT 1 FROM voice.voice_stats a JOIN core.other b ON a.id = b.id WHERE a.guild_id = \
     $1",
    "WITH c AS (SELECT user_id FROM core.other) SELECT 1 FROM voice.voice_stats a JOIN c ON \
     c.user_id = a.user_id WHERE a.guild_id = $1",
    "WITH c AS (SELECT user_id FROM core.other WHERE guild_id = $1) SELECT 1 FROM \
     voice.voice_stats",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = $1 UNION SELECT 1 FROM \
     voice.voice_stats WHERE user_id = $2",
    "SELECT 1 FROM voice.voice_stats UNION ALL SELECT 1 FROM core.other WHERE guild_id = $1",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = $1 INTERSECT SELECT 1 FROM core.other",
    "(SELECT 1 FROM voice.voice_stats WHERE guild_id = $1) EXCEPT SELECT 1 FROM core.other",
    "INSERT INTO voice.voice_stats (guild_id, user_id) SELECT $1, user_id FROM core.other",
    "INSERT INTO voice.voice_stats (user_id) SELECT user_id FROM core.other WHERE guild_id \
     = $1",
    "INSERT INTO voice.voice_stats (guild_id) SELECT $1 FROM core.other ON CONFLICT \
     (guild_id) DO UPDATE SET total = 0 WHERE guild_id = $1",
    "UPDATE voice.voice_stats a SET total = b.total FROM core.other b WHERE a.guild_id = $1 \
     AND a.user_id = b.user_id",
    "DELETE FROM voice.voice_stats a USING core.other b WHERE b.guild_id = $1 AND a.user_id \
     = b.user_id",
    "SELECT 1 FROM voice.voice_stats a JOIN voice.voice_stats b ON a.user_id = b.user_id \
     WHERE a.guild_id = $1",
    "SELECT 1 FROM voice.voice_stats x WHERE x.guild_id = $1 AND EXISTS (SELECT 1 FROM \
     core.other x WHERE x.user_id = $2)",
    "SELECT 1 FROM voice.voice_stats x WHERE EXISTS (SELECT 1 FROM public.people x WHERE \
     x.guild_id = $1)",
    "SELECT 1 FROM voice.voice_stats a LEFT JOIN core.other b ON b.guild_id = a.guild_id \
     AND a.guild_id = $1",
    "SELECT 1 FROM voice.voice_stats a LEFT OUTER JOIN core.other b ON b.guild_id = \
     a.guild_id AND b.guild_id = $1",
    "SELECT 1 FROM voice.voice_stats a LEFT JOIN core.other b ON b.user_id = a.user_id \
     WHERE a.guild_id = $1",
    "SELECT 1 FROM voice.voice_stats a RIGHT JOIN core.other b ON b.guild_id = $1 AND \
     a.guild_id = b.guild_id",
    "SELECT 1 FROM voice.voice_stats a FULL JOIN core.other b ON b.guild_id = a.guild_id \
     AND a.guild_id = $1",
    "SELECT 1 FROM voice.voice_stats a JOIN core.other b ON a.id = b.id WHERE guild_id = $1",
    "SELECT 1 FROM voice.voice_stats a JOIN public.people p ON p.id = a.id WHERE guild_id = \
     $1",
    "SELECT 1 FROM voice.voice_stats a JOIN public.people p ON p.guild_id = a.guild_id \
     WHERE p.guild_id = $1",
    "SELECT 1 FROM voice.voice_stats a, core.other b WHERE a.guild_id = $1",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = COALESCE($1, guild_id)",
    "SELECT 1 FROM voice.voice_stats WHERE COALESCE($1, guild_id) = guild_id",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = (COALESCE($1, guild_id))",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = ANY(ARRAY[guild_id])",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = CASE WHEN $1 THEN $2 ELSE guild_id \
     END",
    "SELECT 1 FROM voice.voice_stats WHERE CASE WHEN $1 THEN guild_id END = guild_id",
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
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = $1 \
     AND CASE WHEN user_id = $2 OR user_id = $3 THEN TRUE END",
    "SELECT 1 FROM public.people b JOIN voice.voice_stats a ON a.id = b.id AND a.guild_id = \
     $1",
    "SELECT 1 FROM public.people b JOIN voice.voice_stats a ON a.id = b.id AND a.guild_id = \
     $1 WHERE b.x = $2 OR b.y = $3",
    "SELECT 1 FROM public.people b WHERE b.x = $2 OR EXISTS (SELECT 1 FROM \
     voice.voice_stats WHERE guild_id = $1)",
    "SELECT 1 FROM voice.voice_stats r WHERE r.guild_id = $1 AND EXISTS (SELECT 1 FROM \
     core.other o WHERE o.guild_id = r.guild_id AND o.user_id = r.user_id)",
    "SELECT 1 FROM voice.voice_stats a JOIN core.other b ON b.guild_id = a.guild_id WHERE \
     a.guild_id = $1",
    "SELECT 1 FROM voice.voice_stats a JOIN core.other b ON a.guild_id = b.guild_id JOIN \
     core.other c ON c.guild_id = b.guild_id WHERE a.guild_id = $1",
    "WITH c AS (SELECT user_id FROM core.other WHERE guild_id = $1) SELECT 1 FROM \
     voice.voice_stats a JOIN c ON c.user_id = a.user_id WHERE a.guild_id = $1",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = $1 UNION SELECT 1 FROM core.other \
     WHERE guild_id = $1",
    "INSERT INTO voice.voice_stats (guild_id) VALUES ($1) ON CONFLICT (guild_id) DO UPDATE \
     SET total = (SELECT 1 FROM core.other o WHERE o.guild_id = voice.voice_stats.guild_id)",
    "UPDATE voice.voice_stats a SET total = b.total FROM core.other b WHERE a.guild_id = $1 \
     AND b.guild_id = a.guild_id",
    "DELETE FROM voice.voice_stats a USING core.other b WHERE b.guild_id = $1 AND \
     a.guild_id = b.guild_id",
    "SELECT 1 FROM voice.voice_stats a JOIN voice.voice_stats b ON a.guild_id = b.guild_id \
     WHERE a.guild_id = $1",
    "SELECT 1 FROM voice.voice_stats x WHERE x.guild_id = $1 AND EXISTS (SELECT 1 FROM \
     core.other x WHERE x.guild_id = $1)",
    "SELECT 1 FROM voice.voice_stats a WHERE a.guild_id = $1 AND NOT EXISTS (SELECT 1 FROM \
     core.other WHERE guild_id = $1)",
    "SELECT 1 FROM voice.voice_stats a LEFT JOIN core.other b ON b.guild_id = a.guild_id \
     AND b.user_id = a.user_id WHERE a.guild_id = $1",
    "SELECT 1 FROM public.people p LEFT JOIN voice.voice_stats a ON a.id = p.id AND \
     a.guild_id = $1",
    "SELECT 1 FROM voice.voice_stats JOIN public.people p ON p.id = voice_stats.id WHERE \
     voice_stats.guild_id = $1",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = COALESCE($1, core.home_guild_id())",
    "SELECT 1 FROM voice.voice_stats WHERE guild_id = $1 FOR UPDATE",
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
