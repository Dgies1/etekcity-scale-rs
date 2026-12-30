//! One reading, as every output writes it.

use std::collections::BTreeMap;

use chrono::{DateTime, Local};
use etekcity_scale::client::ScaleReading;
use etekcity_scale::{BodyComposition, BodyMetrics, BodyMetricsV2, MetricValue, ScaleModel, calc_age};
use serde_json::{Map, Value, json};

use crate::config::User;
use crate::history::Verdict;

const KG_PER_LB: f64 = 0.453_592_37;

/// Columns before the body metrics, in output order.
pub const BASE_COLUMNS: [&str; 12] = [
    "timestamp",
    "address",
    "name",
    "model",
    "hw_version",
    "sw_version",
    "display_unit",
    "weight_kg",
    "weight_lb",
    "impedance",
    "impedance_500khz",
    "heart_rate",
];

/// Every body metric either algorithm can produce, in output order.
pub const METRIC_COLUMNS: [&str; 19] = [
    "body_mass_index",
    "body_fat_percentage",
    "body_fat_mass",
    "fat_free_weight",
    "subcutaneous_fat_percentage",
    "visceral_fat_value",
    "body_water_percentage",
    "basal_metabolic_rate",
    "skeletal_muscle_percentage",
    "skeletal_muscle_mass",
    "muscle_mass",
    "muscle_percentage",
    "bone_mass",
    "protein_percentage",
    "metabolic_age",
    "weight_score",
    "fat_score",
    "bmi_score",
    "health_score",
];

/// A reading with its derived values.
#[derive(Debug, Clone)]
pub struct Record {
    /// When the reading was received.
    pub timestamp: DateTime<Local>,
    /// The reading itself.
    pub reading: ScaleReading,
    /// Body metrics, when a user profile is configured and the scale measured impedance.
    pub metrics: BTreeMap<&'static str, MetricValue>,
    /// The filter's decision, when the filter is on.
    pub verdict: Option<Verdict>,
}

/// Which body-composition algorithm the vendor app uses for `model`.
pub fn body_metrics_for(
    model: ScaleModel,
    user: &User,
    weight_kg: f64,
    impedance: u32,
    age: u32,
) -> BTreeMap<&'static str, MetricValue> {
    match model {
        ScaleModel::EfsC651 => {
            BodyMetricsV2::new(weight_kg, user.height_m, age, user.sex, impedance, user.athlete).as_map()
        }
        _ => BodyMetrics::new(weight_kg, user.height_m, age, user.sex, impedance, user.athlete).as_map(),
    }
}

impl Record {
    /// Build the record for a reading received at `timestamp`.
    pub fn new(reading: ScaleReading, user: Option<&User>, timestamp: DateTime<Local>) -> Self {
        let m = &reading.data.measurements;
        let metrics = match (user, m.impedance) {
            (Some(user), Some(impedance)) if m.weight_kg > 0.0 => {
                let age = calc_age(user.birthdate, timestamp.date_naive()).max(0) as u32;
                body_metrics_for(reading.model, user, m.weight_kg, impedance, age)
            }
            _ => BTreeMap::new(),
        };
        Self {
            timestamp,
            reading,
            metrics,
            verdict: None,
        }
    }

    /// Weight in pounds, to 0.01 lb.
    pub fn weight_lb(&self) -> f64 {
        (self.reading.data.measurements.weight_kg / KG_PER_LB * 100.0).round() / 100.0
    }

    /// The record as a flat JSON object, keys in column order, absent values omitted.
    pub fn to_json(&self) -> Map<String, Value> {
        let d = &self.reading.data;
        let m = &d.measurements;
        let mut obj = Map::new();
        obj.insert("timestamp".into(), json!(self.timestamp.to_rfc3339()));
        obj.insert("address".into(), json!(d.address));
        if !d.name.is_empty() {
            obj.insert("name".into(), json!(d.name));
        }
        obj.insert("model".into(), json!(self.reading.model.as_str()));
        if let Some(v) = &d.hw_version {
            obj.insert("hw_version".into(), json!(v));
        }
        if let Some(v) = &d.sw_version {
            obj.insert("sw_version".into(), json!(v));
        }
        if let Some(unit) = d.display_unit {
            obj.insert("display_unit".into(), json!(unit.as_str()));
        }
        obj.insert("weight_kg".into(), json!(m.weight_kg));
        obj.insert("weight_lb".into(), json!(self.weight_lb()));
        for (key, value) in [
            ("impedance", m.impedance),
            ("impedance_500khz", m.impedance_500khz),
            ("heart_rate", m.heart_rate),
        ] {
            if let Some(v) = value {
                obj.insert(key.into(), json!(v));
            }
        }
        for key in METRIC_COLUMNS {
            if let Some(value) = self.metrics.get(key) {
                obj.insert(key.into(), metric_json(*value));
            }
        }
        if let Some(v) = self.verdict {
            obj.insert("counted".into(), json!(v.counted));
            if let Some(r) = v.reference_kg {
                obj.insert("reference_kg".into(), json!((r * 100.0).round() / 100.0));
            }
        }
        obj
    }

    /// Whether the reading counts as the user's (true when there is no filter).
    pub fn counted(&self) -> bool {
        self.verdict.is_none_or(|v| v.counted)
    }

    /// One-line human summary for the log.
    pub fn summary(&self) -> String {
        let m = &self.reading.data.measurements;
        let mut s = format!("{:.2} kg ({:.1} lb)", m.weight_kg, self.weight_lb());
        if let Some(z) = m.impedance {
            s.push_str(&format!(", impedance {z} ohm"));
        }
        if let Some(hr) = m.heart_rate {
            s.push_str(&format!(", heart rate {hr} bpm"));
        }
        if let Some(bf) = self.metrics.get("body_fat_percentage") {
            s.push_str(&format!(", body fat {bf}%"));
        }
        s
    }
}

/// A metric as JSON: integers stay integers.
pub fn metric_json(value: MetricValue) -> Value {
    match value {
        MetricValue::Int(v) => json!(v),
        MetricValue::Float(v) => json!(v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, TimeZone};
    use etekcity_scale::{Measurements, ScaleData, Sex, WeightUnit};

    fn reading(impedance: Option<u32>) -> ScaleReading {
        ScaleReading {
            model: ScaleModel::Esf551,
            data: ScaleData {
                name: "Etekcity Smart Fitness Scale".into(),
                address: "AA:BB:CC:DD:EE:FF".into(),
                hw_version: Some("1.0.00".into()),
                sw_version: Some("R0010V1004".into()),
                display_unit: Some(WeightUnit::Kg),
                measurements: Measurements {
                    weight_kg: 74.5,
                    impedance,
                    ..Default::default()
                },
            },
        }
    }

    fn user() -> User {
        User {
            height_m: 1.70,
            birthdate: NaiveDate::from_ymd_opt(1983, 1, 1).unwrap(),
            sex: Sex::Male,
            athlete: false,
        }
    }

    #[test]
    fn body_metrics_need_user_and_impedance() {
        let at = Local.with_ymd_and_hms(2026, 12, 30, 8, 0, 0).unwrap();
        assert!(Record::new(reading(Some(524)), None, at).metrics.is_empty());
        assert!(Record::new(reading(None), Some(&user()), at).metrics.is_empty());
        let r = Record::new(reading(Some(524)), Some(&user()), at);
        // Age 43 on this date: the vendor-app vector gives 20.7 % body fat.
        assert_eq!(r.metrics["body_fat_percentage"], MetricValue::Float(20.7));
    }

    #[test]
    fn json_is_flat_and_ordered() {
        let at = Local.with_ymd_and_hms(2026, 12, 30, 8, 0, 0).unwrap();
        let obj = Record::new(reading(Some(524)), Some(&user()), at).to_json();
        let keys: Vec<_> = obj.keys().map(String::as_str).collect();
        assert_eq!(&keys[..4], ["timestamp", "address", "name", "model"]);
        assert_eq!(obj["weight_kg"], json!(74.5));
        assert_eq!(obj["weight_lb"], json!(164.24));
        assert_eq!(obj["impedance"], json!(524));
        assert_eq!(
            obj["basal_metabolic_rate"],
            json!(
                Record::new(reading(Some(524)), Some(&user()), at).metrics["basal_metabolic_rate"].as_f64()
                    as i64
            )
        );
        assert!(!obj.contains_key("heart_rate"));
    }
}
