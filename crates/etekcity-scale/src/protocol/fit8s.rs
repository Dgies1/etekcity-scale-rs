//! FIT-8S advertisement payloads.
//!
//! The FIT-8S never accepts a connection: it broadcasts readings in its
//! manufacturer data. Layout of the 20-byte value (company ID stripped):
//!
//! ```text
//! [0]      header byte (0x01)
//! [1..7]   device MAC address, little-endian
//! [7..10]  unknown
//! [10..13] weight in grams, uint24 LE
//! [13..15] impedance in ohms, uint16 LE (0 = not measured)
//! [15]     stability flag (0x01 = stable)
//! [16]     display unit (0 = kg, 1 = lb, 2 = st)
//! [17..20] unknown / constant
//! ```

use crate::util::{le_uint, py_round, reversed_mac};

const PAYLOAD_LENGTH: usize = 20;
const STABILITY_BYTE_INDEX: usize = 15;

/// A stable reading decoded from an advertisement.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    /// Weight in kilograms, to 0.01 kg.
    pub weight_kg: f64,
    /// Raw display-unit byte (0 = kg, 1 = lb, 2 = st).
    pub display_unit: u8,
    /// Impedance in ohms, when measured.
    pub impedance: Option<u32>,
}

/// Parse a FIT-8S manufacturer-data payload.
///
/// When `address` is given, the MAC embedded in bytes 1-6 must match it; an
/// address that is not a MAC (a CoreBluetooth UUID) makes the payload
/// unparseable rather than unvalidated. Returns `None` for invalid or unstable
/// readings.
pub fn parse(payload: &[u8], address: Option<&str>) -> Option<Reading> {
    if payload.len() != PAYLOAD_LENGTH {
        return None;
    }
    if let Some(address) = address.filter(|a| !a.is_empty()) {
        let expected = reversed_mac(address)?;
        if payload[1..7] != expected {
            return None;
        }
    }
    if payload[STABILITY_BYTE_INDEX] != 0x01 {
        return None;
    }
    let grams = le_uint(&payload[10..13]);
    let impedance = le_uint(&payload[13..15]) as u32;
    Some(Reading {
        weight_kg: py_round(grams as f64 / 1000.0, 2),
        display_unit: payload[16],
        impedance: (impedance != 0).then_some(impedance),
    })
}
