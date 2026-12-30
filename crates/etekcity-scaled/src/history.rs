//! Reading history: the JSON-lines readings file plus manual overrides, and
//! the filter that sets aside readings that are probably someone else's.
//!
//! The readings file is append-only. Whether a reading counts is decided when
//! it arrives (the `counted` key) and can be changed later from the dashboard;
//! those changes go in a small overrides file next to it, keyed by the
//! reading's timestamp.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, FixedOffset};
use serde_json::{Map, Value};

/// Readings this long before the last counted one make up the reference.
pub const WINDOW_DAYS: i64 = 7;
/// After a gap this long the old weight says little: the next reading counts
/// and starts a new reference.
pub const RESTART_AFTER_DAYS: i64 = 60;

/// The overrides file for a readings file: `readings.jsonl` ->
/// `readings.overrides.json`.
pub fn overrides_path(readings: &Path) -> PathBuf {
    let stem = readings
        .file_stem()
        .map_or_else(|| "readings".into(), |s| s.to_string_lossy().into_owned());
    readings.with_file_name(format!("{stem}.overrides.json"))
}

/// Manual decisions: timestamp -> counted.
pub type Overrides = BTreeMap<String, bool>;

/// Read the overrides file; missing means none.
pub async fn load_overrides(path: &Path) -> Result<Overrides> {
    match tokio::fs::read_to_string(path).await {
        Ok(text) => {
            serde_json::from_str(&text).with_context(|| format!("{} is not valid JSON", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Overrides::new()),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// Replace the overrides file atomically.
pub async fn save_overrides(path: &Path, overrides: &Overrides) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(overrides)?;
    tokio::fs::write(&tmp, text)
        .await
        .with_context(|| format!("cannot write {}", tmp.display()))?;
    tokio::fs::rename(&tmp, path)
        .await
        .with_context(|| format!("cannot replace {}", path.display()))?;
    Ok(())
}

/// Parse the readings file. Lines that are not JSON objects (a torn last
/// line, say) are skipped.
pub fn parse_readings(text: &str) -> Vec<Map<String, Value>> {
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Read the readings file; missing means empty.
pub async fn load_readings(path: &Path) -> Result<Vec<Map<String, Value>>> {
    match tokio::fs::read_to_string(path).await {
        Ok(text) => Ok(parse_readings(&text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// Whether a stored reading counts: the override if there is one, else the
/// decision stored with it (readings from before the filter count).
pub fn is_counted(reading: &Map<String, Value>, overrides: &Overrides) -> bool {
    reading
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(|t| overrides.get(t).copied())
        .unwrap_or_else(|| reading.get("counted").and_then(Value::as_bool).unwrap_or(true))
}

/// Set `counted` on every reading to its final value.
pub fn apply_overrides(readings: &mut [Map<String, Value>], overrides: &Overrides) {
    for r in readings {
        let counted = is_counted(r, overrides);
        r.insert("counted".into(), Value::Bool(counted));
    }
}

/// The filter's decision about a new reading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Verdict {
    /// Whether the reading counts.
    pub counted: bool,
    /// The average it was compared with, if there was one.
    pub reference_kg: Option<f64>,
}

/// Average weight of the counted readings in the week up to the last counted
/// one, or `None` when there is no recent counted reading.
pub fn reference_kg(
    readings: &[Map<String, Value>],
    overrides: &Overrides,
    now: DateTime<FixedOffset>,
) -> Option<f64> {
    let counted: Vec<(DateTime<FixedOffset>, f64)> = readings
        .iter()
        .filter(|r| is_counted(r, overrides))
        .filter_map(|r| {
            let t = DateTime::parse_from_rfc3339(r.get("timestamp")?.as_str()?).ok()?;
            let kg = r.get("weight_kg")?.as_f64()?;
            Some((t, kg))
        })
        .filter(|(t, _)| *t <= now)
        .collect();
    let last = counted.iter().map(|(t, _)| *t).max()?;
    if now - last > Duration::days(RESTART_AFTER_DAYS) {
        return None;
    }
    let from = last - Duration::days(WINDOW_DAYS);
    let window: Vec<f64> = counted
        .iter()
        .filter(|(t, _)| *t >= from)
        .map(|(_, kg)| *kg)
        .collect();
    Some(window.iter().sum::<f64>() / window.len() as f64)
}

/// Decide whether a reading of `weight_kg` at `now` counts.
pub fn classify(
    readings: &[Map<String, Value>],
    overrides: &Overrides,
    now: DateTime<FixedOffset>,
    weight_kg: f64,
    max_deviation_kg: f64,
) -> Verdict {
    match reference_kg(readings, overrides, now) {
        None => Verdict {
            counted: true,
            reference_kg: None,
        },
        Some(r) => Verdict {
            counted: (weight_kg - r).abs() <= max_deviation_kg + 1e-9,
            reference_kg: Some(r),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn r(ts: &str, kg: f64) -> Map<String, Value> {
        json!({ "timestamp": ts, "weight_kg": kg })
            .as_object()
            .unwrap()
            .clone()
    }

    fn at(ts: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(ts).unwrap()
    }

    const TEN_LB: f64 = 4.535_923_7;

    #[test]
    fn first_reading_counts() {
        let v = classify(
            &[],
            &Overrides::new(),
            at("2027-01-01T08:00:00+00:00"),
            80.0,
            TEN_LB,
        );
        assert_eq!(
            v,
            Verdict {
                counted: true,
                reference_kg: None
            }
        );
    }

    #[test]
    fn compares_with_the_week_average() {
        let h = [
            r("2026-12-20T08:00:00+00:00", 90.0), // more than a week before the last: ignored
            r("2026-12-28T08:00:00+00:00", 80.0),
            r("2026-12-30T08:00:00+00:00", 81.0),
        ];
        let now = at("2027-01-01T08:00:00+00:00");
        let o = Overrides::new();
        assert_eq!(reference_kg(&h, &o, now), Some(80.5));
        assert!(classify(&h, &o, now, 80.5 + TEN_LB, TEN_LB).counted);
        assert!(!classify(&h, &o, now, 80.5 + TEN_LB + 0.01, TEN_LB).counted);
        assert!(!classify(&h, &o, now, 60.0, TEN_LB).counted);
    }

    #[test]
    fn set_aside_readings_do_not_move_the_reference() {
        let mut other = r("2026-12-31T08:00:00+00:00", 55.0);
        other.insert("counted".into(), json!(false));
        let h = [r("2026-12-30T08:00:00+00:00", 80.0), other];
        let now = at("2027-01-01T08:00:00+00:00");
        assert_eq!(reference_kg(&h, &Overrides::new(), now), Some(80.0));
        // Marking it as mine brings it back in.
        let o = Overrides::from([("2026-12-31T08:00:00+00:00".to_owned(), true)]);
        assert_eq!(reference_kg(&h, &o, now), Some(67.5));
        // Marking a counted one as not mine takes it out.
        let o = Overrides::from([("2026-12-30T08:00:00+00:00".to_owned(), false)]);
        assert_eq!(reference_kg(&h, &o, now), None);
    }

    #[test]
    fn long_gap_restarts() {
        let h = [r("2026-10-01T08:00:00+00:00", 90.0)];
        let now = at("2027-01-01T08:00:00+00:00");
        assert_eq!(reference_kg(&h, &Overrides::new(), now), None);
        assert!(classify(&h, &Overrides::new(), now, 70.0, TEN_LB).counted);
    }

    #[test]
    fn overrides_path_sits_next_to_the_readings() {
        assert_eq!(
            overrides_path(Path::new("/var/lib/etekcity-scaled/readings.jsonl")),
            Path::new("/var/lib/etekcity-scaled/readings.overrides.json")
        );
    }

    #[test]
    fn apply_overrides_sets_counted() {
        let mut h = vec![
            r("2026-12-30T08:00:00+00:00", 80.0),
            r("2026-12-31T08:00:00+00:00", 55.0),
        ];
        h[1].insert("counted".into(), json!(false));
        apply_overrides(
            &mut h,
            &Overrides::from([("2026-12-30T08:00:00+00:00".to_owned(), false)]),
        );
        assert_eq!(h[0]["counted"], false);
        assert_eq!(h[1]["counted"], false);
    }
}
