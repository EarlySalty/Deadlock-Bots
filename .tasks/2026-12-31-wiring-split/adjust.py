SOURCES_HELPER = '''
fn rust_sources(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).expect("dl-bot-Quellverzeichnis") {
        let path = entry.expect("Verzeichniseintrag").path();
        if path.is_dir() {
            files.extend(rust_sources(&path));
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            files.push(path);
        }
    }
    files
}

pub(in crate::wiring) fn production_sources() -> String {
    let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![src_dir.join("main.rs")];
    files.extend(rust_sources(&src_dir.join("wiring")));
    files
        .iter()
        .filter(|path| !path.ends_with("tests.rs"))
        .map(|path| {
            let source = std::fs::read_to_string(path).expect("Quelldatei lesbar");
            source
                .split("#[cfg(test)]\\nmod tests")
                .next()
                .expect("Quelldatei enthält Produktionsbereich")
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\\n")
}
'''

TEST_HELPERS = {"mod": SOURCES_HELPER}

ITEM_EDITS = {
    "fn direkte_discord_antworten_nutzen_den_eigenen_brain_consumer": [
        (
            'let source = include_str!("main.rs")',
            'let sources = production_sources();\n        let source = sources.as_str()',
        )
    ],
    "fn dl_bot_baut_keine_llm_clients_mehr_selbst": [
        (
            'let entries = std::fs::read_dir(&src_dir).expect("dl-bot-Quellverzeichnis");',
            "let entries = rust_sources(&src_dir);",
        ),
        ("for entry in entries {", "for path in entries {"),
        ('            let path = entry.expect("Verzeichniseintrag").path();\n', ""),
        (
            '            if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {\n                continue;\n            }\n',
            "",
        ),
        ('let main_source = include_str!("main.rs");', "let main_source = production_sources();"),
    ],
    "fn start_registriert_die_transparenz_senke_und_das_inventar": [
        ('let main_source = include_str!("main.rs");', "let main_source = production_sources();")
    ],
    "fn optout_hinweise_laufen_ueber_den_antwort_dm_und_nicht_proaktiv": [
        (
            'let source = include_str!("modglue.rs")',
            'let sources = crate::wiring::tests::production_sources();\n        let source = sources.as_str()',
        )
    ],
    "struct ReadinessReset": [("(Arc<", "(pub(crate) Arc<")],
}

IMPORT_ADD = {
    "brain/mod": {
        "strip_mentions": "@mod",
        "BRAIN_CONVERSATION_TTL": "@brain/conversation",
    },
    "mod#tests": {"Mutex": "std::sync::Mutex"},
    "moderation#tests": {"InteractionHandler": "dl_discord::InteractionHandler"},
    "brain/mod#tests": {"InteractionHandler": "dl_discord::InteractionHandler"},
}

IMPORT_DROP = {"modules#tests": {"AtomicUsize", "Ordering"}}


WIDEN = {
    ("brain/conversation", "BrainConversation"): "pub(super)",
    ("brain/conversation", "BrainTurn"): "pub(super)",
    ("brain/conversation", "BrainTurn.question"): "pub(super)",
    ("brain/conversation", "BrainTurn.answer"): "pub(super)",
    ("brain/conversation", "BrainTurn.reply_id"): "pub(super)",
    ("brain/conversation", "BrainTurn.origin"): "pub(super)",
    ("brain/conversation", "BrainConversation.turns"): "pub(super)",
    ("brain/conversation", "BrainConversation.last_reply"): "pub(super)",
}
