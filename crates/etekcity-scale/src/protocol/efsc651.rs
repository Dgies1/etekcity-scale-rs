//! EFS-C651 decoding layered on the shared encrypted A5 protocol.

use super::a5;
use crate::util::le_uint;

const IMPEDANCE_OFFSET: usize = 25;
const IMPEDANCE_SIZE: usize = 4;
const NO_MEASUREMENT: u64 = 0xFF_FFFF;
const MIN_IMPEDANCE_OHMS: i64 = 200;
const MAX_IMPEDANCE_OHMS: i64 = 1200;

/// Decode the C651's encoded impedance field into whole ohms.
///
/// Returns `None` when the frame is too short, when the scale reported no
/// measurement, or when the value falls outside 200-1200 ohms.
pub fn decode_impedance(plaintext: &[u8]) -> Option<u32> {
    if plaintext.len() < IMPEDANCE_OFFSET + IMPEDANCE_SIZE {
        return None;
    }
    let encoded = le_uint(&plaintext[IMPEDANCE_OFFSET..IMPEDANCE_OFFSET + IMPEDANCE_SIZE]);
    if encoded & 0xFF_FFFF == NO_MEASUREMENT {
        return None;
    }
    // Within the 32-bit LE word: d = byte 0, b = byte 1 low nibble
    // (unshifted), a = byte 1 high nibble, c = byte 2.
    let a = ((encoded & 0x00_F000) >> 12) as i64;
    let b = (encoded & 0x00_0F00) as i64;
    let c = ((encoded & 0xFF_0000) >> 16) as i64;
    let d = (encoded & 0x00_00FF) as i64;
    let impedance = (b + c - a - 4 * d).div_euclid(2);
    (MIN_IMPEDANCE_OHMS..=MAX_IMPEDANCE_OHMS)
        .contains(&impedance)
        .then_some(impedance as u32)
}

/// Parse a decrypted 0x4422 result: the A5 result layout with the C651's
/// encoded impedance, and no heart rate (the C651 has no sensor for it).
pub fn parse_result(plaintext: &[u8]) -> Option<a5::Measurement> {
    let mut measurement = a5::parse_result(plaintext)?;
    measurement.impedance = decode_impedance(plaintext);
    measurement.heart_rate = None;
    Some(measurement)
}
