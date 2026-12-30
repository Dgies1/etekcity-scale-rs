//! ESF-24 family (QN platform) command/response protocol.
//!
//! Byte 2 of every frame, both directions, is a per-scale "vendor byte": the
//! vendor decoders read it from the scale's 0x12 unit request and echo it in
//! every command. ESF-24 units seen so far used 0x15; some use 0xff, as
//! Renpho's QN scales do. Callers capture it per session and pass it to the
//! builders and matchers below.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::data::WeightUnit;
use crate::util::{be_uint, le_uint, py_round};

/// Template for the display-unit command (the last byte is the checksum).
pub const CMD_SET_DISPLAY_UNIT: [u8; 9] = [0x13, 0x09, 0x15, 0x00, 0x10, 0x28, 0x37, 0x00, 0xa0];
/// Seconds between the Unix epoch and the scale's epoch (2000-01-01 UTC).
pub const EPOCH_OFFSET: u64 = 946_656_000;
/// Vendor byte used until the scale tells us its own.
pub const DEFAULT_VENDOR_BYTE: u8 = 0x15;

const UNIT_REQUEST_OPCODE: u8 = 0x12;
const UNIT_REQUEST_MIN_LENGTH: usize = 10;
const MEASUREMENT_INIT_REQUEST_PREFIX: [u8; 2] = [0x14, 0x0b];
const MEASUREMENT_INIT_REQUEST_MIN_LENGTH: usize = 11;
const SET_TIME_ACK_OPCODE: u8 = 0x21;
const SET_TIME_ACK_WIRE_LENGTH: usize = 5;
const MEASUREMENT_FRAME_PREFIX: [u8; 2] = [0x10, 0x0b];
const MEASUREMENT_FRAME_MIN_LENGTH: usize = 11;
const STATUS_FINAL: u8 = 0x01;
/// Opcode of a stored offline-measurement record.
pub const STORED_MEASUREMENT_OPCODE: u8 = 0x23;
const STORED_MEASUREMENT_FRAME_MIN_LENGTH: usize = 16;

/// Weight and impedances from a final measurement frame or a stored record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    /// Weight in kilograms, to 0.01 kg.
    pub weight_kg: f64,
    /// 50 kHz impedance in ohms (omitted when not measured).
    pub impedance: Option<u32>,
    /// 500 kHz impedance in ohms (omitted when not measured).
    pub impedance_500khz: Option<u32>,
}

fn with_checksum(mut cmd: Vec<u8>) -> Vec<u8> {
    let sum = cmd.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    cmd.push(sum);
    cmd
}

fn nonzero(value: u64) -> Option<u32> {
    (value != 0).then_some(value as u32)
}

/// True if the payload is the scale's 0x12 unit request.
///
/// The scale repeats it about every 200 ms until a unit command answers it,
/// and starts a measurement only after that. Its byte 2 is the vendor byte
/// every reply must echo.
pub fn is_unit_request_frame(payload: &[u8]) -> bool {
    payload.len() >= UNIT_REQUEST_MIN_LENGTH && payload[0] == UNIT_REQUEST_OPCODE
}

/// Build the display-unit command.
pub fn build_unit_update_command(unit: WeightUnit, vendor_byte: u8) -> Vec<u8> {
    let mut payload = CMD_SET_DISPLAY_UNIT[..8].to_vec();
    payload[2] = vendor_byte;
    payload[3] &= 0xF0;
    payload[3] |= match unit {
        WeightUnit::Kg => 1,
        WeightUnit::Lb => 2,
        WeightUnit::St => 8,
    };
    with_checksum(payload)
}

/// Build the measurement-initiation (set-time) command for the given Unix time.
pub fn build_measurement_initiation_command_at(vendor_byte: u8, unix_seconds: u64) -> Vec<u8> {
    let ts = unix_seconds.saturating_sub(EPOCH_OFFSET) as u32;
    let mut cmd = vec![0x20, 0x08, vendor_byte];
    cmd.extend_from_slice(&ts.to_le_bytes());
    with_checksum(cmd)
}

/// Build the measurement-initiation (set-time) command with the current time.
pub fn build_measurement_initiation_command(vendor_byte: u8) -> Vec<u8> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    build_measurement_initiation_command_at(vendor_byte, now)
}

/// True if the payload is the scale's 0x14 measurement-init request.
///
/// Answered with the set-time command, which the scale acks before it
/// streams a measurement. Only the minimum length is bounded.
pub fn is_measurement_init_request(payload: &[u8], vendor_byte: u8) -> bool {
    payload.len() >= MEASUREMENT_INIT_REQUEST_MIN_LENGTH
        && payload[0..2] == MEASUREMENT_INIT_REQUEST_PREFIX
        && payload[2] == vendor_byte
}

/// True if the payload acks our set-time (0x20) command.
///
/// Seen as `21 05 15 01 3c` and `21 04 ff 01 25`: five bytes on the wire
/// either way. Either length byte is accepted with either vendor byte.
pub fn is_set_time_ack(payload: &[u8], vendor_byte: u8) -> bool {
    payload.len() == SET_TIME_ACK_WIRE_LENGTH
        && payload[0] == SET_TIME_ACK_OPCODE
        && matches!(payload[1], 0x04 | 0x05)
        && payload[2] == vendor_byte
}

/// Build the end-measurement command. Without it the scale repeats its final
/// frame about twice a second.
pub fn build_end_measurement_command(vendor_byte: u8) -> Vec<u8> {
    with_checksum(vec![0x1F, 0x05, vendor_byte, 0x10])
}

/// True if the payload is a measurement frame, settling or final.
///
/// The length byte (0x0b) selects the frame flavor, so it is part of the
/// prefix; the wire length is only bounded below (11 bytes on the ESF-24, 12
/// on a firmware variant with the same offsets).
pub fn is_measurement_frame(payload: &[u8], vendor_byte: u8) -> bool {
    payload.len() >= MEASUREMENT_FRAME_MIN_LENGTH
        && payload[0..2] == MEASUREMENT_FRAME_PREFIX
        && payload[2] == vendor_byte
}

/// Decode a final measurement frame. Returns `None` for settling frames and
/// for 0x10 variants of other QN scales, which use different offsets.
pub fn parse_weight(payload: &[u8], vendor_byte: u8) -> Option<Reading> {
    if !is_measurement_frame(payload, vendor_byte) || payload[5] != STATUS_FINAL {
        return None;
    }
    Some(Reading {
        weight_kg: py_round(be_uint(&payload[3..5]) as f64 / 100.0, 2),
        impedance: nonzero(be_uint(&payload[6..8])),
        impedance_500khz: nonzero(be_uint(&payload[8..10])),
    })
}

/// Build the stored-measurement query (`22 04 <vendor>` + checksum).
///
/// The scale answers with one 0x23 record per offline reading, or a single
/// `count = 0` frame when its store is empty. Delivering a record deletes it
/// from the scale; there is no separate delete command.
pub fn build_stored_measurement_query(vendor_byte: u8) -> Vec<u8> {
    with_checksum(vec![0x22, 0x04, vendor_byte])
}

/// True if the payload is a stored-measurement record.
///
/// Records are 20 bytes on the ESF-24, 16 or 19 on firmware variants, with
/// the fields at the same offsets; the length byte must match the wire length.
pub fn is_stored_measurement_frame(payload: &[u8], vendor_byte: u8) -> bool {
    payload.len() >= STORED_MEASUREMENT_FRAME_MIN_LENGTH
        && payload[0] == STORED_MEASUREMENT_OPCODE
        && usize::from(payload[1]) == payload.len()
        && payload[2] == vendor_byte
}

/// A decoded stored offline-measurement record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StoredFrame {
    /// Total records in this batch (0 = store empty; other fields meaningless).
    pub count: u8,
    /// 1-based position of this record in the batch.
    pub index: u8,
    /// Unix time of the reading.
    pub timestamp: u64,
    /// Weight in kilograms.
    pub weight_kg: f64,
    /// 50 kHz resistance (0 = not measured).
    pub resistance_1: u32,
    /// 500 kHz resistance (0 = not measured).
    pub resistance_2: u32,
}

impl StoredFrame {
    /// The record as a reading, with unmeasured bands omitted, as
    /// [`parse_weight`] reports them.
    pub fn measurements(&self) -> Reading {
        Reading {
            weight_kg: self.weight_kg,
            impedance: nonzero(self.resistance_1.into()),
            impedance_500khz: nonzero(self.resistance_2.into()),
        }
    }
}

/// Decode a stored offline-measurement record.
///
/// ```text
/// 0..2    prefix 23 <len> <vendor byte>
/// 3       count: total records in this batch (0 = store empty)
/// 4       index: 1-based position in the batch
/// 5..8    timestamp, uint32 LE, seconds since 2000-01-01 00:00:00 UTC
/// 9..10   weight, uint16 BE, 0.01 kg
/// 11..12  resistance 1 (50 kHz)
/// 13..14  resistance 2 (500 kHz)
/// 15..    reserved
/// last    checksum, mod-256 sum of all preceding bytes
/// ```
///
/// Returns `None` unless the payload is a record with a valid checksum.
pub fn parse_stored_measurement(payload: &[u8], vendor_byte: u8) -> Option<StoredFrame> {
    if !is_stored_measurement_frame(payload, vendor_byte) {
        return None;
    }
    let (body, checksum) = payload.split_at(payload.len() - 1);
    if checksum[0] != body.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)) {
        return None;
    }
    Some(StoredFrame {
        count: payload[3],
        index: payload[4],
        timestamp: le_uint(&payload[5..9]) + EPOCH_OFFSET,
        weight_kg: py_round(be_uint(&payload[9..11]) as f64 / 100.0, 2),
        resistance_1: be_uint(&payload[11..13]) as u32,
        resistance_2: be_uint(&payload[13..15]) as u32,
    })
}
