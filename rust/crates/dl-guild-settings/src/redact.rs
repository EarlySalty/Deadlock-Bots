use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const CLOSED_CODES: [&str; 3] = ["language", "time_zone", "purpose"];

pub(crate) fn redact(setting: &str, value: &Value) -> Value {
    match value {
        Value::String(text) if !CLOSED_CODES.contains(&setting) => fingerprint(text),
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| redact(setting, item)).collect())
        }
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(name, item)| (name.clone(), redact(name, item)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn fingerprint(text: &str) -> Value {
    json!({
        "length": text.chars().count(),
        "sha256": hex::encode(Sha256::digest(text.as_bytes())),
    })
}
