use std::fs;
use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.is_dir() {
            rust_files(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
}

fn production_source(source: &str) -> String {
    let mut kept = String::new();
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        if line.trim() != "#[cfg(test)]" {
            kept.push_str(line);
            kept.push('\n');
            continue;
        }
        let indent = &line[..line.len() - line.trim_start().len()];
        skip_item(&mut lines, indent);
    }
    kept
}

fn skip_item<'a>(lines: &mut impl Iterator<Item = &'a str>, indent: &str) {
    let Some(head) = lines.find(|line| !line.trim_start().starts_with("#[")) else {
        return;
    };
    if head.ends_with(';') || head.ends_with(',') || head.ends_with('}') {
        return;
    }
    if head.trim_start().starts_with("mod ") {
        lines.by_ref().for_each(drop);
        return;
    }
    let closing = format!("{indent}}}");
    lines.find(|line| *line == closing || *line == format!("{closing};"));
}

fn lacks_connect_limit(source: &str) -> usize {
    let unbounded_builders = ["Client::builder()", "client_builder(&"]
        .iter()
        .flat_map(|start| source.match_indices(start))
        .filter(|(at, _)| {
            let chain = &source[*at..];
            let end = [".build(", ";", "\n}"]
                .iter()
                .filter_map(|stop| chain.find(stop))
                .min()
                .unwrap_or(chain.len());
            !chain[..end].contains("connect_timeout(")
        })
        .count();
    let bare_clients = source
        .lines()
        .filter(|line| line.contains("Client::new()") && !line.contains("unwrap_or"))
        .count();
    unbounded_builders + bare_clients
}

#[test]
fn every_production_http_client_sets_a_connect_limit() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for group in ["bin", "crates"] {
        let members = fs::read_dir(workspace.join(group)).expect("workspace member directory");
        for member in members.flatten() {
            rust_files(&member.path().join("src"), &mut files);
        }
    }
    assert!(files.len() > 100, "scan found only {} files", files.len());
    let offenders: Vec<String> = files
        .iter()
        .filter_map(|path| {
            let source = fs::read_to_string(path).expect("readable source file");
            let count = lacks_connect_limit(&production_source(&source));
            (count > 0).then(|| format!("{}: {count}", path.display()))
        })
        .collect();
    assert!(
        offenders.is_empty(),
        "HTTP clients without connect limit: {offenders:#?}"
    );
}
