use super::{AdvertisementHandler, Reading};
use crate::data::{Measurements, WeightUnit};
use crate::protocol::fit8s;

/// FIT-8S: readings come from advertisements; no connection is made. The
/// display unit is observed, never set.
#[derive(Debug, Clone)]
pub struct Fit8sHandler {
    address: String,
}

impl Fit8sHandler {
    /// A handler for the scale at `address` (used to validate the MAC echo).
    pub fn new(address: &str) -> Self {
        Self {
            address: address.to_owned(),
        }
    }
}

impl AdvertisementHandler for Fit8sHandler {
    fn on_manufacturer_data(&mut self, payload: &[u8]) -> Option<Reading> {
        let parsed = fit8s::parse(payload, Some(&self.address))?;
        Some(Reading {
            display_unit: WeightUnit::from_u8(parsed.display_unit),
            measurements: Measurements {
                weight_kg: parsed.weight_kg,
                impedance: parsed.impedance,
                ..Measurements::default()
            },
        })
    }
}
