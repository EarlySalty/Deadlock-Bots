use std::io::Write;

use dl_discord::MAX_ATTACHMENT_BYTES;
use serde_json::{Map, Value};

pub(crate) const EXPORT_FILE_NAME: &str = "deine-daten.json";
const PART_HEADROOM: usize = 256 * 1024;
const NESTED_INDENT: usize = 6;
const ROW_OVERHEAD: usize = 16;

pub(crate) struct ExportPart {
    pub(crate) archive_name: String,
    pub(crate) data: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum PackError {
    #[error("Export nicht serialisierbar: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("Export nicht packbar: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("ein Exportteil ist gepackt {0} Bytes groß")]
    Oversized(usize),
}

fn estimated_size(key: &str, row: &Value) -> Result<usize, serde_json::Error> {
    let pretty = serde_json::to_vec_pretty(row)?;
    let lines = pretty.iter().filter(|byte| **byte == b'\n').count() + 1;
    Ok(pretty.len() + lines * NESTED_INDENT + key.len() + ROW_OVERHEAD)
}

struct PartBuilder {
    budget: usize,
    header_size: usize,
    used: usize,
    current: Map<String, Value>,
    finished: Vec<Map<String, Value>>,
}

impl PartBuilder {
    fn reserve(&mut self, size: usize) {
        if self.used + size > self.budget && !self.current.is_empty() {
            self.finished.push(std::mem::take(&mut self.current));
            self.used = self.header_size;
        }
        self.used += size;
    }

    fn push_row(&mut self, key: &str, row: Value) -> Result<(), serde_json::Error> {
        self.reserve(estimated_size(key, &row)?);
        let rows = self
            .current
            .entry(key.to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(rows) = rows {
            rows.push(row);
        }
        Ok(())
    }

    fn push_value(&mut self, key: String, value: Value) -> Result<(), serde_json::Error> {
        self.reserve(estimated_size(&key, &value)?);
        self.current.insert(key, value);
        Ok(())
    }
}

pub(crate) fn split_export(value: Value, budget: usize) -> Result<Vec<Value>, serde_json::Error> {
    let Value::Object(mut header) = value else {
        return Ok(vec![value]);
    };
    let tables = match header.remove("tables") {
        Some(Value::Object(tables)) => tables,
        other => {
            if let Some(other) = other {
                header.insert("tables".into(), other);
            }
            return Ok(vec![Value::Object(header)]);
        }
    };
    let header_size = serde_json::to_vec_pretty(&header)?.len() + ROW_OVERHEAD * 4;
    let mut builder = PartBuilder {
        budget,
        header_size,
        used: header_size,
        current: Map::new(),
        finished: Vec::new(),
    };
    for (key, rows) in tables {
        match rows {
            Value::Array(rows) if !rows.is_empty() => {
                for row in rows {
                    builder.push_row(&key, row)?;
                }
            }
            other => builder.push_value(key, other)?,
        }
    }
    builder.finished.push(builder.current);
    let total = builder.finished.len();
    Ok(builder
        .finished
        .into_iter()
        .enumerate()
        .map(|(index, tables)| {
            let mut part = header.clone();
            part.insert("tables".into(), Value::Object(tables));
            if total > 1 {
                part.insert("export_teil".into(), Value::from(index + 1));
                part.insert("export_teile".into(), Value::from(total));
            }
            Value::Object(part)
        })
        .collect())
}

fn archive_name(index: usize, total: usize) -> String {
    if total == 1 {
        "deine-daten.zip".to_owned()
    } else {
        format!("deine-daten-teil-{}-von-{total}.zip", index + 1)
    }
}

fn pack(json: &[u8]) -> zip::result::ZipResult<Vec<u8>> {
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(true);
    archive.start_file(EXPORT_FILE_NAME, options)?;
    archive.write_all(json)?;
    Ok(archive.finish()?.into_inner())
}

pub(crate) fn pack_export(value: Value) -> Result<Vec<ExportPart>, PackError> {
    pack_export_with_budget(value, MAX_ATTACHMENT_BYTES - PART_HEADROOM)
}

fn pack_export_with_budget(value: Value, budget: usize) -> Result<Vec<ExportPart>, PackError> {
    let parts = split_export(value, budget)?;
    let total = parts.len();
    parts
        .into_iter()
        .enumerate()
        .map(|(index, part)| {
            let data = pack(&serde_json::to_vec_pretty(&part)?)?;
            if data.len() > MAX_ATTACHMENT_BYTES {
                return Err(PackError::Oversized(data.len()));
            }
            Ok(ExportPart {
                archive_name: archive_name(index, total),
                data,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn unpack(bytes: &[u8]) -> Value {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("ZIP-Export");
        let file = archive.by_name(EXPORT_FILE_NAME).expect("JSON im ZIP");
        serde_json::from_reader(file).expect("Exportdatei")
    }

    fn export_with_rows(rows: usize, row_bytes: usize) -> Value {
        let row = "x".repeat(row_bytes);
        json!({
            "user_id": 42,
            "generated_at": 7,
            "tables": {
                "leer.user_id": [],
                "message_archive.user_id": (0..rows).map(|id| json!({"id": id, "text": row})).collect::<Vec<_>>(),
                "user_privacy": null,
            },
        })
    }

    #[test]
    fn kleiner_export_bleibt_eine_datei_ohne_teilangaben() {
        let parts = split_export(export_with_rows(3, 10), 1_000_000).expect("Aufteilung");
        assert_eq!(parts.len(), 1);
        assert!(parts[0].get("export_teil").is_none());
        assert_eq!(
            parts[0]["tables"]["message_archive.user_id"]
                .as_array()
                .map(Vec::len),
            Some(3)
        );
        assert_eq!(parts[0]["tables"]["leer.user_id"], json!([]));
    }

    #[test]
    fn grosser_export_wird_vollstaendig_auf_teile_unter_dem_budget_verteilt() {
        let budget = 20_000;
        let parts = split_export(export_with_rows(200, 500), budget).expect("Aufteilung");
        assert!(parts.len() > 1);
        let mut ids = Vec::new();
        for (index, part) in parts.iter().enumerate() {
            assert!(serde_json::to_vec_pretty(part).expect("JSON").len() <= budget);
            assert_eq!(part["export_teil"], index + 1);
            assert_eq!(part["export_teile"], parts.len());
            assert_eq!(part["user_id"], 42);
            if let Some(rows) = part["tables"]["message_archive.user_id"].as_array() {
                ids.extend(rows.iter().filter_map(|row| row["id"].as_u64()));
            }
        }
        assert_eq!(ids, (0..200).collect::<Vec<u64>>());
    }

    #[test]
    fn gepackte_teile_tragen_nummerierte_namen_und_lassen_sich_lesen() {
        let parts = pack_export_with_budget(export_with_rows(200, 500), 20_000).expect("Packen");
        let total = parts.len();
        assert!(total > 1);
        assert_eq!(
            parts[0].archive_name,
            format!("deine-daten-teil-1-von-{total}.zip")
        );
        let rows: usize = parts
            .iter()
            .map(|part| {
                unpack(&part.data)["tables"]["message_archive.user_id"]
                    .as_array()
                    .map_or(0, Vec::len)
            })
            .sum();
        assert_eq!(rows, 200);
    }
}
