//! ESF-551 weight notification frames.
//!
//! The scale streams 22-byte frames on FFF1 while you stand on it: "live"
//! frames while the weight settles, then a final frame (byte 19 = 1) with the
//! stable reading. Bytes 2 and 5 are a per-frame sequence number and checksum
//! and are not validated.

use crate::data::WeightUnit;
use crate::util::{le_uint, py_round};

/// Template for the display-unit change command, written to FFF2.
pub const UNIT_UPDATE_COMMAND: [u8; 11] = [0xa5, 0x22, 0x03, 0x05, 0x00, 0x00, 0x01, 0x63, 0xa1, 0x00, 0x00];

/// A stable reading decoded from a final frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    /// Raw display-unit byte (0 = kg, 1 = lb, 2 = st).
    pub display_unit: u8,
    /// Weight in kilograms, to 0.01 kg.
    pub weight_kg: f64,
    /// Impedance in ohms, when the scale measured it.
    pub impedance: Option<u32>,
}

/// True if `payload` is an ESF-551 weight frame, live or final.
pub fn is_frame(payload: &[u8]) -> bool {
    payload.len() == 22
        && payload[0..2] == [0xa5, 0x02]
        && payload[3..5] == [0x10, 0x00]
        && payload[6..10] == [0x01, 0x61, 0xa1, 0x00]
}

/// Decode a final frame. Returns `None` for live frames and anything that is
/// not an ESF-551 weight frame.
pub fn parse(payload: &[u8]) -> Option<Reading> {
    if !is_frame(payload) || payload[19] != 1 {
        return None;
    }
    let grams = le_uint(&payload[10..13]);
    let impedance = if payload[20] == 1 {
        Some(le_uint(&payload[13..15]) as u32).filter(|&z| z != 0)
    } else {
        None
    };
    Some(Reading {
        display_unit: payload[21],
        weight_kg: py_round(grams as f64 / 1000.0, 2),
        impedance,
    })
}

/// Build the command that switches the scale's display to `unit`.
pub fn build_unit_update_payload(unit: WeightUnit) -> [u8; 11] {
    let mut payload = UNIT_UPDATE_COMMAND;
    payload[5] = 43 - unit.as_u8();
    payload[10] = unit.as_u8();
    payload
}
