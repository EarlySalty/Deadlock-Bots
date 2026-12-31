#[path = "../../dl-central-db/tests/guild_scope_queries/source.rs"]
mod source;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use dl_clip_studio::privacy::{
    HANDLED_COLUMNS, PERSONAL_COLUMNS, PERSONAL_COLUMNS_WITHOUT_WRITER as WITHOUT_WRITER,
};
use source::{parse, test_only_files, Parsed};

const CLASSIFICATION: &str = "crates/dl-clip-studio/src/privacy.rs";

fn files(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.is_dir() {
            files(&path, extension, out);
        } else if path.extension().is_some_and(|found| found == extension) {
            out.push(path);
        }
    }
}

fn words(text: &str) -> Vec<String> {
    text.replace("\\n", " ")
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

fn writes(text: &str, table: &str) -> bool {
    let words = words(text);
    words.iter().enumerate().any(|(index, word)| {
        let before = words[..index]
            .iter()
            .rev()
            .map(String::as_str)
            .skip_while(|word| matches!(*word, "clip_studio" | "only"))
            .take(2)
            .collect::<Vec<_>>();
        word == table
            && matches!(
                before[..],
                ["into", "insert" | "merge"] | ["update" | "copy", ..]
            )
    })
}

fn writer_of(texts: &[&str], relation: &str, column: &str, classification: bool) -> bool {
    let table = relation.rsplit('.').next().unwrap_or(relation);
    let named = texts
        .iter()
        .any(|text| words(text).iter().any(|word| word == column));
    let written = texts.iter().any(|text| writes(text, table));
    let passed_on = !classification && texts.iter().any(|text| *text == relation || *text == table);
    named && (written || passed_on)
}

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .to_path_buf()
}

fn sources(workspace: &Path) -> BTreeMap<PathBuf, Vec<String>> {
    let mut paths = Vec::new();
    for group in ["crates", "bin"] {
        let members = std::fs::read_dir(workspace.join(group)).expect("workspace group");
        for member in members.flatten() {
            files(&member.path().join("src"), "rs", &mut paths);
        }
    }
    let parsed: BTreeMap<PathBuf, Parsed> = paths
        .into_iter()
        .map(|path| {
            let source = std::fs::read_to_string(&path).expect("read source file");
            (path, parse(&source))
        })
        .collect();
    let skipped = test_only_files(&parsed);
    let mut found: BTreeMap<PathBuf, Vec<String>> = parsed
        .into_iter()
        .filter(|(path, _)| !skipped.contains(path))
        .map(|(path, parsed)| {
            let texts = parsed.literals.into_iter().filter(|text| !text.test_only);
            (path, texts.map(|literal| literal.text).collect())
        })
        .collect();
    let mut migrations = Vec::new();
    files(
        &workspace.join("crates/dl-central-db/migrations"),
        "sql",
        &mut migrations,
    );
    for path in migrations {
        let text = std::fs::read_to_string(&path).expect("read migration");
        found.insert(path, vec![text]);
    }
    found
}

#[test]
fn personal_columns_without_writer_have_none() {
    let workspace = workspace();
    let sources = sources(&workspace);
    assert!(sources.contains_key(&workspace.join(CLASSIFICATION)));
    let mut writers = Vec::new();
    for (path, texts) in &sources {
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        let classification = *path == workspace.join(CLASSIFICATION);
        for (relation, column) in WITHOUT_WRITER {
            if writer_of(&texts, relation, column, classification) {
                writers.push(format!("{relation}.{column}: {}", path.display()));
            }
        }
    }
    assert!(
        writers.is_empty(),
        "a written column needs export and erasure, then it leaves PERSONAL_COLUMNS_WITHOUT_WRITER:\n{}",
        writers.join("\n")
    );
}

#[test]
fn columns_without_writer_are_personal_and_not_handled() {
    for column in WITHOUT_WRITER {
        assert!(PERSONAL_COLUMNS.contains(column), "{column:?}");
        assert!(!HANDLED_COLUMNS.contains(column), "{column:?}");
    }
}

#[test]
fn writer_search_sees_split_and_plain_statements() {
    let (requests, id) = ("clip_studio.person_requests", "discord_id");
    let seen = |texts: &[&str]| writer_of(texts, requests, id, false);
    assert!(seen(&[
        "INSERT INTO clip_studio.person_requests\n (scope, discord_id) VALUES ('all', $1)"
    ]));
    assert!(seen(&[
        "UPDATE person_requests SET attempts = 1 WHERE discord_id = $1"
    ]));
    assert!(seen(&[requests, "INSERT INTO {} (scope, {}) ", id]));
    assert!(!seen(&[
        "SELECT discord_id FROM clip_studio.person_requests"
    ]));
    assert!(!seen(&[
        "INSERT INTO clip_studio.audit (detail) SELECT discord_id FROM clip_studio.person_requests"
    ]));
    assert!(!seen(&[
        "GRANT SELECT, INSERT, UPDATE ON clip_studio.person_requests; discord_id"
    ]));
}
