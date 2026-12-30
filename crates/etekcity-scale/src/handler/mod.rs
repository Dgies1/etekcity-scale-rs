//! Per-model session logic, separated from the radio.
//!
//! A [`GattHandler`] lives as long as the client: [`GattHandler::start`] is
//! called after each connection (once notifications are enabled), and
//! [`GattHandler::on_notification`] for every payload the scale sends. Both
//! return [`Action`]s for the transport to carry out. An
//! [`AdvertisementHandler`] does the same for scales that only broadcast.

use crate::data::{Measurements, WeightUnit};
use crate::detection::ScaleModel;

mod a5;
mod esf24;
mod esf551;
mod fit8s;

pub use a5::{A5Handler, A5Variant};
pub use esf24::Esf24Handler;
pub use esf551::Esf551Handler;
pub use fit8s::Fit8sHandler;

/// Something the transport should do.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Write these bytes to the command characteristic (FFF2).
    Write(Vec<u8>),
    /// A finished reading.
    Emit(Reading),
}

/// A finished reading, before the transport adds the scale's name, address
/// and versions.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// Unit shown on the scale, when known.
    pub display_unit: Option<WeightUnit>,
    /// The measured values.
    pub measurements: Measurements,
}

/// Session setup failed in a way worth retrying on a later connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionError(pub String);

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SessionError {}

/// Model logic for scales that deliver readings over a GATT connection.
pub trait GattHandler: Send + Sync {
    /// Whether the transport should read the hardware and software revision
    /// characteristics after connecting.
    fn reads_version_info(&self) -> bool {
        false
    }

    /// Called after each connection, once notifications are enabled.
    /// `address` is the scale's Bluetooth address.
    fn start(&mut self, address: &str) -> Result<Vec<Action>, SessionError>;

    /// Called for every notification payload.
    fn on_notification(&mut self, payload: &[u8]) -> Vec<Action>;

    /// Unit the scale should display (if the model can set it).
    fn display_unit(&self) -> Option<WeightUnit>;

    /// Ask the scale to display `unit`, where the model supports it.
    fn set_display_unit(&mut self, unit: WeightUnit);
}

/// Model logic for scales that broadcast readings in advertisements.
pub trait AdvertisementHandler: Send + Sync {
    /// Called with each manufacturer-data value from the scale. Returns a
    /// reading when the payload carries a stable one.
    fn on_manufacturer_data(&mut self, payload: &[u8]) -> Option<Reading>;
}

/// How a model delivers its readings.
pub enum ModelHandler {
    /// Over a GATT connection.
    Gatt(Box<dyn GattHandler>),
    /// In advertisements.
    Advertisement(Box<dyn AdvertisementHandler>),
}

impl ModelHandler {
    /// The handler for `model`, scanning for the scale at `address`.
    pub fn for_model(model: ScaleModel, address: &str, display_unit: Option<WeightUnit>) -> Self {
        match model {
            ScaleModel::Esf551 => Self::Gatt(Box::new(Esf551Handler::new(display_unit, false))),
            ScaleModel::Esf551Jp => Self::Gatt(Box::new(Esf551Handler::new(display_unit, true))),
            ScaleModel::Esf24 | ScaleModel::Esf17 | ScaleModel::Esf18 => {
                Self::Gatt(Box::new(Esf24Handler::new(display_unit, false)))
            }
            ScaleModel::EfsA591s => Self::Gatt(Box::new(A5Handler::new(A5Variant::EfsA591s, display_unit))),
            ScaleModel::EfsC651 => Self::Gatt(Box::new(A5Handler::new(A5Variant::EfsC651, display_unit))),
            ScaleModel::Fit8s => Self::Advertisement(Box::new(Fit8sHandler::new(address))),
        }
    }

    /// Default cooldown after a disconnection (GATT) or a delivered reading
    /// (advertisement), in seconds. See the client for what it guards against.
    pub fn default_cooldown_secs(&self) -> u64 {
        match self {
            Self::Gatt(_) => 5,
            Self::Advertisement(_) => 10,
        }
    }
}
