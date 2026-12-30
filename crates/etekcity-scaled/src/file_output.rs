//! Append readings to a JSON-lines or CSV file.

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::fs::{self, OpenOptions};
use tokio::io::AsyncWriteExt;

use crate::config::{FileFormat, FileOutput};
use crate::record::{BASE_COLUMNS, METRIC_COLUMNS, Record};

/// Writes readings to a file, one per line.
pub struct FileWriter {
    path: PathBuf,
    format: FileFormat,
}

impl FileWriter {
    /// A writer for the configured file. The file and its directory are
    /// created on the first write.
    pub fn new(cfg: &FileOutput) -> Self {
        Self {
            path: cfg.path.clone(),
            format: cfg.format,
        }
    }

    /// Append one record.
    pub async fn write(&self, record: &Record) -> Result<()> {
        if let Some(dir) = self.path.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(dir)
                .await
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let needs_header = self.format == FileFormat::Csv
            && fs::metadata(&self.path)
                .await
                .map(|m| m.len() == 0)
                .unwrap_or(true);
        let mut text = String::new();
        match self.format {
            FileFormat::Jsonl => {
                text.push_str(&serde_json::to_string(&record.to_json())?);
                text.push('\n');
            }
            FileFormat::Csv => {
                if needs_header {
                    text.push_str(&csv_header());
                }
                text.push_str(&csv_row(record));
            }
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .await
            .with_context(|| format!("cannot open {}", self.path.display()))?;
        file.write_all(text.as_bytes()).await?;
        file.flush().await?;
        Ok(())
    }
}

fn columns() -> impl Iterator<Item = &'static str> {
    BASE_COLUMNS.into_iter().chain(METRIC_COLUMNS)
}

fn csv_header() -> String {
    let mut line = columns().collect::<Vec<_>>().join(",");
    line.push('\n');
    line
}

fn csv_field(value: Option<&Value>) -> String {
    let text = match value {
        None | Some(Value::Null) => return String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    };
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

fn csv_row(record: &Record) -> String {
    let obj = record.to_json();
    let mut line = columns()
        .map(|c| csv_field(obj.get(c)))
        .collect::<Vec<_>>()
        .join(",");
    line.push('\n');
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn csv_quoting() {
        assert_eq!(csv_field(None), "");
        assert_eq!(csv_field(Some(&json!(72.46))), "72.46");
        assert_eq!(csv_field(Some(&json!("plain"))), "plain");
        assert_eq!(csv_field(Some(&json!("a,b"))), "\"a,b\"");
        assert_eq!(csv_field(Some(&json!("say \"hi\""))), "\"say \"\"hi\"\"\"");
    }

    #[test]
    fn header_has_every_column_once() {
        let header = csv_header();
        let cols: Vec<_> = header.trim_end().split(',').collect();
        assert_eq!(cols.len(), BASE_COLUMNS.len() + METRIC_COLUMNS.len());
        let unique: std::collections::HashSet<_> = cols.iter().collect();
        assert_eq!(unique.len(), cols.len());
    }
}
