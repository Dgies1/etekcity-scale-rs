//! The configuration file (TOML).

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::NaiveDate;
use etekcity_scale::client::ClientConfig;
use etekcity_scale::{ScaleModel, Sex, WeightUnit};
use serde::Deserialize;

/// The file as written.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    scale: RawScale,
    user: Option<RawUser>,
    #[serde(default)]
    output: RawOutput,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawScale {
    address: String,
    model: Option<String>,
    display_unit: Option<String>,
    adapter: Option<String>,
    cooldown_seconds: Option<u64>,
    #[serde(default)]
    clear_stored_measurements: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawUser {
    height_cm: f64,
    #[serde(deserialize_with = "date")]
    birthdate: NaiveDate,
    sex: String,
    #[serde(default)]
    athlete: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOutput {
    file: Option<FileOutput>,
    mqtt: Option<MqttOutput>,
    #[serde(default)]
    journal: JournalOutput,
}

/// Append readings to a file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileOutput {
    /// Where to write.
    pub path: PathBuf,
    /// `jsonl` (one JSON object per line) or `csv`.
    #[serde(default)]
    pub format: FileFormat,
}

/// Format of the readings file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileFormat {
    /// One JSON object per line.
    #[default]
    Jsonl,
    /// Comma-separated values with a header row.
    Csv,
}

/// Publish readings to an MQTT broker.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MqttOutput {
    /// Broker host name or IP address.
    pub host: String,
    /// Broker port.
    #[serde(default = "default_mqtt_port")]
    pub port: u16,
    /// User name, if the broker needs one.
    pub username: Option<String>,
    /// Password, if the broker needs one.
    pub password: Option<String>,
    /// MQTT client ID.
    #[serde(default = "default_client_id")]
    pub client_id: String,
    /// Prefix of the state and availability topics.
    #[serde(default = "default_topic_prefix")]
    pub topic_prefix: String,
    /// Publish Home Assistant discovery messages.
    #[serde(default = "default_true")]
    pub discovery: bool,
    /// Home Assistant's discovery prefix.
    #[serde(default = "default_discovery_prefix")]
    pub discovery_prefix: String,
    /// Retain the state message, so new subscribers see the last reading.
    #[serde(default = "default_true")]
    pub retain: bool,
}

/// Log each reading to the systemd journal (or standard error when not
/// running under systemd).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournalOutput {
    /// Whether to log readings.
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for JournalOutput {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// A date written either as a TOML date (`1990-01-31`) or a string
/// (`"1990-01-31"`).
fn date<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<NaiveDate, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        Toml(toml::value::Datetime),
        Text(String),
    }
    let text = match Either::deserialize(deserializer)? {
        Either::Toml(dt) if dt.time.is_none() && dt.offset.is_none() => dt.to_string(),
        Either::Toml(dt) => return Err(serde::de::Error::custom(format!("expected a date, got {dt}"))),
        Either::Text(s) => s,
    };
    NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d")
        .map_err(|e| serde::de::Error::custom(format!("invalid date {text:?} (expected YYYY-MM-DD): {e}")))
}

fn default_mqtt_port() -> u16 {
    1883
}

fn default_client_id() -> String {
    "etekcity-scaled".to_owned()
}

fn default_topic_prefix() -> String {
    "etekcity_scale".to_owned()
}

fn default_discovery_prefix() -> String {
    "homeassistant".to_owned()
}

fn default_true() -> bool {
    true
}

/// The person who uses the scale, for body-composition metrics.
#[derive(Debug, Clone, PartialEq)]
pub struct User {
    /// Height in metres.
    pub height_m: f64,
    /// Date of birth.
    pub birthdate: NaiveDate,
    /// Sex, as the formulas use it.
    pub sex: Sex,
    /// Athletic body type.
    pub athlete: bool,
}

/// The validated configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// What the Bluetooth client needs.
    pub client: ClientConfig,
    /// Body-composition profile, if set.
    pub user: Option<User>,
    /// File output, if set.
    pub file: Option<FileOutput>,
    /// MQTT output, if set.
    pub mqtt: Option<MqttOutput>,
    /// Journal output.
    pub journal: JournalOutput,
}

impl Config {
    /// Read and validate the file at `path`.
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read configuration file {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("invalid configuration file {}", path.display()))
    }

    /// Parse and validate configuration text.
    pub fn parse(text: &str) -> Result<Self> {
        let raw: RawConfig = toml::from_str(text)?;

        let address = raw.scale.address.trim().to_uppercase();
        if etekcity_scale::reversed_mac(&address).is_none() {
            bail!(
                "scale.address {:?} is not a Bluetooth address like AA:BB:CC:DD:EE:FF",
                raw.scale.address
            );
        }
        let model = raw
            .scale
            .model
            .as_deref()
            .filter(|m| !m.eq_ignore_ascii_case("auto"))
            .map(str::parse::<ScaleModel>)
            .transpose()
            .map_err(anyhow::Error::msg)
            .context("scale.model")?;
        let display_unit = raw
            .scale
            .display_unit
            .as_deref()
            .map(str::parse::<WeightUnit>)
            .transpose()
            .map_err(anyhow::Error::msg)
            .context("scale.display_unit")?;

        let user = match raw.user {
            None => None,
            Some(u) => {
                if !(50.0..=250.0).contains(&u.height_cm) {
                    bail!("user.height_cm must be between 50 and 250, got {}", u.height_cm);
                }
                let sex = match u.sex.trim().to_ascii_lowercase().as_str() {
                    "male" | "m" => Sex::Male,
                    "female" | "f" => Sex::Female,
                    other => bail!("user.sex must be \"male\" or \"female\", got {other:?}"),
                };
                Some(User {
                    height_m: u.height_cm / 100.0,
                    birthdate: u.birthdate,
                    sex,
                    athlete: u.athlete,
                })
            }
        };

        if let Some(mqtt) = &raw.output.mqtt {
            if mqtt.password.is_some() && mqtt.username.is_none() {
                bail!("output.mqtt.password is set without output.mqtt.username");
            }
        }

        Ok(Self {
            client: ClientConfig {
                address,
                model,
                display_unit,
                adapter: raw.scale.adapter,
                cooldown: raw.scale.cooldown_seconds.map(Duration::from_secs),
                clear_stored_measurements: raw.scale.clear_stored_measurements,
            },
            user,
            file: raw.output.file,
            mqtt: raw.output.mqtt,
            journal: raw.output.journal,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal() {
        let c = Config::parse("[scale]\naddress = \"aa:bb:cc:dd:ee:ff\"\n").unwrap();
        assert_eq!(c.client.address, "AA:BB:CC:DD:EE:FF");
        assert_eq!(c.client.model, None);
        assert!(c.user.is_none() && c.file.is_none() && c.mqtt.is_none());
        assert!(c.journal.enabled);
    }

    #[test]
    fn example_config_parses() {
        let c = Config::parse(include_str!("../../../packaging/config.example.toml")).unwrap();
        assert_eq!(c.client.model, Some(ScaleModel::Esf551));
        let mqtt = c.mqtt.unwrap();
        assert_eq!(mqtt.port, 1883);
        assert!(mqtt.discovery);
        assert_eq!(c.file.unwrap().format, FileFormat::Jsonl);
        assert_eq!(c.user.unwrap().sex, Sex::Male);
    }

    #[test]
    fn rejects_bad_values() {
        assert!(Config::parse("[scale]\naddress = \"nope\"\n").is_err());
        assert!(Config::parse("[scale]\naddress = \"AA:BB:CC:DD:EE:FF\"\nmodel = \"X-1\"\n").is_err());
        assert!(Config::parse("[scale]\naddress = \"AA:BB:CC:DD:EE:FF\"\ndisplay_unit = \"g\"\n").is_err());
        assert!(Config::parse("[scale]\naddress = \"AA:BB:CC:DD:EE:FF\"\ntypo = 1\n").is_err());
        let user = "[scale]\naddress = \"AA:BB:CC:DD:EE:FF\"\n[user]\nheight_cm = 180\nbirthdate = 1990-01-01\nsex = \"x\"\n";
        assert!(Config::parse(user).is_err());
    }

    #[test]
    fn birthdate_as_toml_date_or_string() {
        let base = "[scale]\naddress = \"AA:BB:CC:DD:EE:FF\"\n[user]\nheight_cm = 180\nsex = \"female\"\n";
        let want = NaiveDate::from_ymd_opt(1990, 1, 31).unwrap();
        for line in ["birthdate = 1990-01-31", "birthdate = \"1990-01-31\""] {
            let c = Config::parse(&format!("{base}{line}\n")).unwrap();
            assert_eq!(c.user.unwrap().birthdate, want, "{line}");
        }
        assert!(Config::parse(&format!("{base}birthdate = 1990-01-31T08:00:00\n")).is_err());
        assert!(Config::parse(&format!("{base}birthdate = \"31/01/1990\"\n")).is_err());
    }

    #[test]
    fn model_auto_means_detect() {
        let c = Config::parse("[scale]\naddress = \"AA:BB:CC:DD:EE:FF\"\nmodel = \"auto\"\n").unwrap();
        assert_eq!(c.client.model, None);
    }
}
