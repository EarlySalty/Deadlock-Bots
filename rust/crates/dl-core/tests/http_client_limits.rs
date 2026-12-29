use std::fs;
use std::path::{Path, PathBuf};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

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

struct TestItems(Vec<(usize, usize)>);

impl TestItems {
    fn mark<T: Spanned>(&mut self, attrs: &[syn::Attribute], node: &T) -> bool {
        let test_only = attrs.iter().any(|attr| {
            attr.path().is_ident("cfg")
                && attr
                    .parse_args::<syn::Ident>()
                    .is_ok_and(|flag| flag == "test")
        });
        if test_only {
            let span = node.span();
            self.0.push((span.start().line, span.end().line));
        }
        test_only
    }
}

impl<'ast> Visit<'ast> for TestItems {
    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        if !self.mark(&node.attrs, node) {
            visit::visit_item_mod(self, node);
        }
    }

    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        if !self.mark(&node.attrs, node) {
            visit::visit_item_fn(self, node);
        }
    }

    fn visit_item_impl(&mut self, node: &'ast syn::ItemImpl) {
        if !self.mark(&node.attrs, node) {
            visit::visit_item_impl(self, node);
        }
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        if !self.mark(&node.attrs, node) {
            visit::visit_impl_item_fn(self, node);
        }
    }
}

fn production_source(source: &str) -> String {
    let file = syn::parse_file(source).expect("parseable Rust source");
    let mut test_items = TestItems(Vec::new());
    test_items.visit_file(&file);
    source
        .lines()
        .enumerate()
        .filter(|(index, _)| {
            let line = index + 1;
            !test_items
                .0
                .iter()
                .any(|(start, end)| (*start..=*end).contains(&line))
        })
        .map(|(_, text)| format!("{text}\n"))
        .collect()
}

fn lacks_connect_limit(source: &str) -> usize {
    let unbounded_builders = [
        "Client::builder()",
        "ClientBuilder::new()",
        "client_builder(&",
    ]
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
        .filter(|line| {
            [
                "Client::new()",
                "reqwest::Client::default()",
                "reqwest::get(",
            ]
            .iter()
            .any(|unlimited| line.contains(unlimited))
                && !line.contains("unwrap_or")
        })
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

#[test]
fn the_guard_reads_past_an_inline_test_module() {
    let source = r##"
#[cfg(test)]
mod early_tests {
    const RAW: &str = r#"
}
"#;
    fn client() {
        reqwest::Client::builder().build();
    }
}

fn client() {
    reqwest::Client::builder().timeout(limit).build();
}
"##;
    assert_eq!(lacks_connect_limit(&production_source(source)), 1);
}
