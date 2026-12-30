//! Publish readings to MQTT, with Home Assistant discovery.
//!
//! Topics, for a scale at `AA:BB:CC:DD:EE:FF` and the default prefix:
//!
//! - `etekcity_scale/aabbccddeeff/state`: the latest reading as JSON (retained).
//! - `etekcity_scale/aabbccddeeff/availability`: `online` while the service
//!   is connected to the broker, `offline` otherwise (last will).
//! - `homeassistant/sensor/etekcity_aabbccddeeff/<key>/config`: discovery.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use etekcity_scale::ScaleModel;
use rumqttc::{AsyncClient, Event, EventLoop, LastWill, MqttOptions, Packet, QoS};
use serde_json::{Value, json};

use crate::config::MqttOutput;
use crate::record::Record;

/// Home Assistant metadata for one sensor.
struct Sensor {
    key: &'static str,
    name: &'static str,
    unit: Option<&'static str>,
    device_class: Option<&'static str>,
    icon: Option<&'static str>,
}

const fn sensor(
    key: &'static str,
    name: &'static str,
    unit: Option<&'static str>,
    device_class: Option<&'static str>,
    icon: Option<&'static str>,
) -> Sensor {
    Sensor {
        key,
        name,
        unit,
        device_class,
        icon,
    }
}

const WEIGHT: Sensor = sensor("weight_kg", "Weight", Some("kg"), Some("weight"), None);
const LAST_READING: Sensor = sensor("timestamp", "Last reading", None, Some("timestamp"), None);
const IMPEDANCE: Sensor = sensor("impedance", "Impedance", Some("Ω"), None, Some("mdi:omega"));
const IMPEDANCE_500K: Sensor = sensor(
    "impedance_500khz",
    "Impedance (500 kHz)",
    Some("Ω"),
    None,
    Some("mdi:omega"),
);
const HEART_RATE: Sensor = sensor(
    "heart_rate",
    "Heart rate",
    Some("bpm"),
    None,
    Some("mdi:heart-pulse"),
);

const PERCENT: Option<&str> = Some("%");
const KG: Option<&str> = Some("kg");

/// Body metrics, in [`crate::record::METRIC_COLUMNS`] order.
const METRICS: [Sensor; 19] = [
    sensor("body_mass_index", "BMI", None, None, Some("mdi:human")),
    sensor(
        "body_fat_percentage",
        "Body fat",
        PERCENT,
        None,
        Some("mdi:percent"),
    ),
    sensor("body_fat_mass", "Body fat mass", KG, Some("weight"), None),
    sensor("fat_free_weight", "Fat-free weight", KG, Some("weight"), None),
    sensor(
        "subcutaneous_fat_percentage",
        "Subcutaneous fat",
        PERCENT,
        None,
        Some("mdi:percent"),
    ),
    sensor(
        "visceral_fat_value",
        "Visceral fat",
        None,
        None,
        Some("mdi:stomach"),
    ),
    sensor(
        "body_water_percentage",
        "Body water",
        PERCENT,
        None,
        Some("mdi:water-percent"),
    ),
    sensor(
        "basal_metabolic_rate",
        "Basal metabolic rate",
        Some("kcal"),
        None,
        Some("mdi:fire"),
    ),
    sensor(
        "skeletal_muscle_percentage",
        "Skeletal muscle",
        PERCENT,
        None,
        Some("mdi:arm-flex"),
    ),
    sensor(
        "skeletal_muscle_mass",
        "Skeletal muscle mass",
        KG,
        Some("weight"),
        None,
    ),
    sensor("muscle_mass", "Muscle mass", KG, Some("weight"), None),
    sensor("muscle_percentage", "Muscle", PERCENT, None, Some("mdi:arm-flex")),
    sensor("bone_mass", "Bone mass", KG, Some("weight"), None),
    sensor(
        "protein_percentage",
        "Protein",
        PERCENT,
        None,
        Some("mdi:percent"),
    ),
    sensor(
        "metabolic_age",
        "Metabolic age",
        Some("a"),
        None,
        Some("mdi:calendar-account"),
    ),
    sensor("weight_score", "Weight score", None, None, Some("mdi:scoreboard")),
    sensor("fat_score", "Fat score", None, None, Some("mdi:scoreboard")),
    sensor("bmi_score", "BMI score", None, None, Some("mdi:scoreboard")),
    sensor("health_score", "Health score", None, None, Some("mdi:scoreboard")),
];

/// Metric keys each algorithm produces.
fn metric_keys(model: ScaleModel) -> Vec<&'static str> {
    let v2 = model == ScaleModel::EfsC651;
    METRICS
        .iter()
        .map(|s| s.key)
        .filter(|k| match *k {
            "body_fat_mass" | "skeletal_muscle_mass" | "muscle_percentage" => v2,
            "weight_score" | "fat_score" | "bmi_score" | "health_score" => !v2,
            _ => true,
        })
        .collect()
}

#[derive(Default)]
struct Shared {
    model: Option<ScaleModel>,
    /// The model discovery was last published for (`Some(None)`: before the
    /// model was known).
    discovered_for: Option<Option<ScaleModel>>,
}

/// Publishes readings and keeps the broker connection alive.
pub struct MqttPublisher {
    client: AsyncClient,
    cfg: MqttOutput,
    device_id: String,
    address: String,
    body_metrics: bool,
    shared: Arc<Mutex<Shared>>,
}

impl MqttPublisher {
    /// Connect to the broker. The connection is kept up (and re-established)
    /// by a background task; discovery is republished on every connect.
    pub fn start(cfg: &MqttOutput, address: &str, model: Option<ScaleModel>, body_metrics: bool) -> Self {
        let device_id = format!("etekcity_{}", address.replace(':', "").to_lowercase());
        let mut options = MqttOptions::new(&cfg.client_id, &cfg.host, cfg.port);
        options.set_keep_alive(Duration::from_secs(30));
        if let Some(user) = &cfg.username {
            options.set_credentials(user, cfg.password.clone().unwrap_or_default());
        }
        let availability = availability_topic(&cfg.topic_prefix, &device_id);
        options.set_last_will(LastWill::new(&availability, "offline", QoS::AtLeastOnce, true));
        let (client, eventloop) = AsyncClient::new(options, 32);
        let publisher = Self {
            client,
            cfg: cfg.clone(),
            device_id,
            address: address.to_owned(),
            body_metrics,
            shared: Arc::new(Mutex::new(Shared {
                model,
                discovered_for: None,
            })),
        };
        publisher.spawn_eventloop(eventloop);
        publisher
    }

    fn spawn_eventloop(&self, mut eventloop: EventLoop) {
        let this = self.clone_handle();
        tokio::spawn(async move {
            let mut connected = false;
            loop {
                match eventloop.poll().await {
                    Ok(Event::Incoming(Packet::ConnAck(_))) => {
                        tracing::info!("Connected to MQTT broker {}:{}", this.cfg.host, this.cfg.port);
                        connected = true;
                        this.shared.lock().expect("not poisoned").discovered_for = None;
                        if let Err(e) = this.on_connect().await {
                            tracing::warn!("MQTT setup publish failed: {e}");
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        if connected {
                            tracing::warn!("MQTT connection lost: {e}; reconnecting");
                        } else {
                            tracing::warn!(
                                "Cannot connect to MQTT broker {}:{}: {e}",
                                this.cfg.host,
                                this.cfg.port
                            );
                        }
                        connected = false;
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                }
            }
        });
    }

    fn clone_handle(&self) -> Self {
        Self {
            client: self.client.clone(),
            cfg: self.cfg.clone(),
            device_id: self.device_id.clone(),
            address: self.address.clone(),
            body_metrics: self.body_metrics,
            shared: self.shared.clone(),
        }
    }

    fn state_topic(&self) -> String {
        format!("{}/{}/state", self.cfg.topic_prefix, self.device_id)
    }

    async fn on_connect(&self) -> Result<()> {
        let availability = availability_topic(&self.cfg.topic_prefix, &self.device_id);
        self.client
            .publish(availability, QoS::AtLeastOnce, true, "online")
            .await?;
        self.publish_discovery().await
    }

    /// Publish discovery for the sensors the current model supports, unless
    /// already published for it.
    async fn publish_discovery(&self) -> Result<()> {
        if !self.cfg.discovery {
            return Ok(());
        }
        let model = {
            let mut shared = self.shared.lock().expect("not poisoned");
            if shared.discovered_for == Some(shared.model) {
                return Ok(());
            }
            shared.discovered_for = Some(shared.model);
            shared.model
        };
        let mut sensors: Vec<&Sensor> = vec![&WEIGHT, &LAST_READING];
        if let Some(model) = model {
            let caps = model.capabilities();
            if caps.has_impedance {
                sensors.push(&IMPEDANCE);
            }
            if matches!(model, ScaleModel::Esf24 | ScaleModel::Esf17 | ScaleModel::Esf18) {
                sensors.push(&IMPEDANCE_500K);
            }
            if caps.has_heart_rate {
                sensors.push(&HEART_RATE);
            }
            if self.body_metrics && caps.has_impedance {
                let keys = metric_keys(model);
                sensors.extend(METRICS.iter().filter(|s| keys.contains(&s.key)));
            }
        }
        for s in sensors {
            let topic = format!(
                "{}/sensor/{}/{}/config",
                self.cfg.discovery_prefix, self.device_id, s.key
            );
            let payload = self.discovery_payload(s, model);
            self.client
                .publish(topic, QoS::AtLeastOnce, true, payload.to_string())
                .await?;
        }
        Ok(())
    }

    fn discovery_payload(&self, s: &Sensor, model: Option<ScaleModel>) -> Value {
        let mut obj = json!({
            "name": s.name,
            "unique_id": format!("{}_{}", self.device_id, s.key),
            "object_id": format!("{}_{}", self.device_id, s.key),
            "state_topic": self.state_topic(),
            "value_template": format!("{{{{ value_json.{} | default(None) }}}}", s.key),
            "availability_topic": availability_topic(&self.cfg.topic_prefix, &self.device_id),
            "device": {
                "identifiers": [self.device_id.clone()],
                "connections": [["mac", self.address.to_lowercase()]],
                "name": "Etekcity scale",
                "manufacturer": "Etekcity",
                "model": model.map_or("Smart Fitness Scale", ScaleModel::as_str),
                "sw_version": env!("CARGO_PKG_VERSION"),
            },
        });
        let o = obj.as_object_mut().expect("object");
        if s.key != "timestamp" {
            o.insert("state_class".into(), json!("measurement"));
        }
        if let Some(unit) = s.unit {
            o.insert("unit_of_measurement".into(), json!(unit));
        }
        if let Some(class) = s.device_class {
            o.insert("device_class".into(), json!(class));
        }
        if let Some(icon) = s.icon {
            o.insert("icon".into(), json!(icon));
        }
        if s.key == "weight_kg" {
            o.insert("suggested_display_precision".into(), json!(2));
        }
        obj
    }

    /// Publish a reading.
    pub async fn publish(&self, record: &Record) -> Result<()> {
        self.shared.lock().expect("not poisoned").model = Some(record.reading.model);
        self.publish_discovery().await?;
        let payload = Value::Object(record.to_json()).to_string();
        self.client
            .publish(self.state_topic(), QoS::AtLeastOnce, self.cfg.retain, payload)
            .await?;
        Ok(())
    }

    /// Mark the scale offline and disconnect cleanly.
    pub async fn shutdown(&self) {
        let availability = availability_topic(&self.cfg.topic_prefix, &self.device_id);
        let _ = self
            .client
            .publish(availability, QoS::AtLeastOnce, true, "offline")
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = self.client.disconnect().await;
    }
}

fn availability_topic(prefix: &str, device_id: &str) -> String {
    format!("{prefix}/{device_id}/availability")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::METRIC_COLUMNS;

    #[test]
    fn metric_sensors_follow_record_columns() {
        let keys: Vec<_> = METRICS.iter().map(|s| s.key).collect();
        assert_eq!(keys, METRIC_COLUMNS);
    }

    #[test]
    fn metric_keys_match_each_algorithm() {
        use etekcity_scale::{BodyComposition, BodyMetrics, BodyMetricsV2, Sex};
        let mut v1: Vec<_> = BodyMetrics::new(74.5, 1.7, 43, Sex::Male, 524, false)
            .as_map()
            .into_keys()
            .collect();
        let mut v2: Vec<_> = BodyMetricsV2::new(74.5, 1.7, 43, Sex::Male, 524, false)
            .as_map()
            .into_keys()
            .collect();
        let mut k1 = metric_keys(ScaleModel::Esf551);
        let mut k2 = metric_keys(ScaleModel::EfsC651);
        for v in [&mut v1, &mut v2, &mut k1, &mut k2] {
            v.sort_unstable();
        }
        assert_eq!(k1, v1);
        assert_eq!(k2, v2);
    }
}
