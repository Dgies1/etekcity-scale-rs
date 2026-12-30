//! Read Etekcity smart fitness scales over Bluetooth LE.
//!
//! A Rust port of the Python library
//! [`etekcity_esf551_ble`](https://github.com/ronnnnnnnnnnnnn/etekcity_esf551_ble)
//! by Ron Ben Yosef (MIT licensed).
//!
//! The crate is split in layers so that everything except the radio can be
//! tested without hardware:
//!
//! - [`protocol`]: per-model wire formats (frame parsing and command
//!   building), pure functions.
//! - [`detection`]: classify a scale model from its advertisement.
//! - [`handler`]: per-model session state machines. They take notification
//!   payloads in and return [`handler::Action`]s (writes to the scale, or a
//!   finished reading) out.
//! - [`body_metrics`]: body-composition figures derived from weight and
//!   impedance, matching the vendor app.
//! - `client` (feature `ble`, on by default): drives a handler over a real
//!   Bluetooth connection with [btleplug](https://docs.rs/btleplug).
//!
//! # Supported models
//!
//! | Model | Transport | Measures |
//! |---|---|---|
//! | ESF-551, ESF-551 (Japan) | GATT notifications | weight, impedance |
//! | ESF-24, ESF-17, ESF-18 | GATT command/response (QN platform) | weight, dual-band impedance |
//! | FIT-8S | advertisements only | weight, impedance |
//! | EFS-A591S (Apex HR) | encrypted GATT ("A5" protocol) | weight, impedance, heart rate |
//! | EFS-C651 | encrypted GATT ("A5" protocol) | weight, impedance |

pub mod body_metrics;
pub mod data;
pub mod detection;
pub mod handler;
pub mod protocol;
mod util;

#[cfg(feature = "ble")]
pub mod client;

pub use body_metrics::{BodyComposition, BodyMetrics, BodyMetricsV2, MetricValue, Sex, calc_age};
pub use data::{Measurements, ScaleData, WeightUnit};
pub use detection::{
    CAPABILITIES, ETEKCITY_MANUFACTURER_ID, QN_MANUFACTURER_ID, ScaleCapabilities, ScaleModel, detect_model,
    is_etekcity_frame, is_qn_frame, parse_model_code,
};
pub use util::reversed_mac;

/// GATT characteristic the scales send measurements on (notify).
pub const WEIGHT_CHARACTERISTIC_UUID_NOTIFY: &str = "0000fff1-0000-1000-8000-00805f9b34fb";
/// GATT characteristic commands are written to.
pub const ALIRO_CHARACTERISTIC_UUID: &str = "0000fff2-0000-1000-8000-00805f9b34fb";
/// Device Information: hardware revision string.
pub const HW_REVISION_STRING_CHARACTERISTIC_UUID: &str = "00002a27-0000-1000-8000-00805f9b34fb";
/// Device Information: software revision string.
pub const SW_REVISION_STRING_CHARACTERISTIC_UUID: &str = "00002a28-0000-1000-8000-00805f9b34fb";
