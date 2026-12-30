use super::esf551::hex;
use super::{Action, GattHandler, Reading, SessionError};
use crate::data::{Measurements, WeightUnit};
use crate::protocol::esf24 as p;

const STATE_UNIT_SET: u8 = 1;
const STATE_MEASUREMENT_INIT: u8 = 2;
const STATE_SETTLING_LOGGED: u8 = 4;
/// The stored-measurement query has been sent this session.
const STATE_STORED_QUERY: u8 = 8;
/// The current weigh-in's final frame has been delivered. The scale repeats
/// the final frame until our end-measurement command lands; the next
/// settling frame clears this, since one connection can span several
/// weigh-ins.
const STATE_FINAL_DELIVERED: u8 = 16;

/// ESF-24 / ESF-17 / ESF-18 session logic (QN platform).
///
/// The scale drives the conversation: it asks for the display unit (0x12),
/// then for the time (0x14), then streams measurement frames. Each request is
/// answered once per session.
///
/// With `clear_stored_measurements`, the scale's store of offline readings is
/// drained once per session. Delivering a record deletes it from the scale, so
/// this hides those readings from the vendor app; leave it off if the app
/// should still import them. Drained records are logged and discarded.
#[derive(Debug, Clone)]
pub struct Esf24Handler {
    display_unit: WeightUnit,
    state: u8,
    vendor_byte: u8,
    clear_stored_measurements: bool,
}

impl Esf24Handler {
    /// A handler. The ESF-24 must be told a unit, so `None` means kg.
    pub fn new(display_unit: Option<WeightUnit>, clear_stored_measurements: bool) -> Self {
        Self {
            display_unit: display_unit.unwrap_or(WeightUnit::Kg),
            state: 0,
            vendor_byte: p::DEFAULT_VENDOR_BYTE,
            clear_stored_measurements,
        }
    }

    /// The vendor byte learned this session.
    pub fn vendor_byte(&self) -> u8 {
        self.vendor_byte
    }

    fn handle_stored_measurement(&self, payload: &[u8]) {
        if !p::is_stored_measurement_frame(payload, self.vendor_byte) {
            log::warn!(
                "ESF-24 stored-measurement frame has unexpected length or vendor byte; ignoring: {}",
                hex(payload)
            );
            return;
        }
        let Some(frame) = p::parse_stored_measurement(payload, self.vendor_byte) else {
            log::warn!(
                "ESF-24 stored-measurement frame failed its checksum; ignoring: {}",
                hex(payload)
            );
            return;
        };
        if frame.count == 0 {
            log::debug!("ESF-24 stored-measurement store is empty");
            return;
        }
        log::debug!(
            "ESF-24 discarding stored offline measurement {}/{}: weight={:.2} kg, r1={}, r2={}, \
             timestamp={} (delivery clears it from the scale)",
            frame.index,
            frame.count,
            frame.weight_kg,
            frame.resistance_1,
            frame.resistance_2,
            frame.timestamp
        );
    }
}

impl GattHandler for Esf24Handler {
    fn start(&mut self, _address: &str) -> Result<Vec<Action>, SessionError> {
        self.state = 0;
        self.vendor_byte = p::DEFAULT_VENDOR_BYTE;
        Ok(Vec::new())
    }

    fn on_notification(&mut self, payload: &[u8]) -> Vec<Action> {
        log::debug!("ESF-24 RX payload: {}", hex(payload));
        let vb = self.vendor_byte;
        if let Some(data) = p::parse_weight(payload, vb) {
            if self.state & STATE_FINAL_DELIVERED != 0 {
                log::debug!(
                    "ESF-24 repeated final frame; already delivered, ignoring: {}",
                    hex(payload)
                );
                return Vec::new();
            }
            self.state |= STATE_FINAL_DELIVERED;
            return vec![
                Action::Write(p::build_end_measurement_command(vb)),
                Action::Emit(Reading {
                    display_unit: Some(self.display_unit),
                    measurements: Measurements {
                        weight_kg: data.weight_kg,
                        impedance: data.impedance,
                        impedance_500khz: data.impedance_500khz,
                        heart_rate: None,
                    },
                }),
            ];
        }
        if p::is_measurement_frame(payload, vb) {
            if self.state & STATE_FINAL_DELIVERED != 0 {
                self.state &= !(STATE_FINAL_DELIVERED | STATE_SETTLING_LOGGED);
            }
            if self.state & STATE_SETTLING_LOGGED == 0 {
                self.state |= STATE_SETTLING_LOGGED;
                log::debug!("ESF-24 weight settling; waiting for the final frame");
            }
            return Vec::new();
        }
        if p::is_unit_request_frame(payload) {
            if payload[2] != self.vendor_byte {
                log::debug!(
                    "ESF-24 uses vendor byte 0x{:02x}; replies will echo it",
                    payload[2]
                );
                self.vendor_byte = payload[2];
            }
            if self.state & STATE_UNIT_SET == 0 {
                self.state |= STATE_UNIT_SET;
                return vec![Action::Write(p::build_unit_update_command(
                    self.display_unit,
                    self.vendor_byte,
                ))];
            }
            return Vec::new();
        }
        if p::is_measurement_init_request(payload, vb) {
            if self.state & STATE_MEASUREMENT_INIT == 0 {
                self.state |= STATE_MEASUREMENT_INIT;
                return vec![Action::Write(p::build_measurement_initiation_command(vb))];
            }
            return Vec::new();
        }
        if p::is_set_time_ack(payload, vb) {
            log::debug!("ESF-24 set-time acknowledged");
            if self.clear_stored_measurements && self.state & STATE_STORED_QUERY == 0 {
                self.state |= STATE_STORED_QUERY;
                log::debug!("ESF-24 querying stored offline measurements to clear them");
                return vec![Action::Write(p::build_stored_measurement_query(vb))];
            }
            return Vec::new();
        }
        if payload.first() == Some(&p::STORED_MEASUREMENT_OPCODE) {
            self.handle_stored_measurement(payload);
            return Vec::new();
        }
        log::debug!("ESF-24 ignoring unrecognized payload: {}", hex(payload));
        Vec::new()
    }

    fn display_unit(&self) -> Option<WeightUnit> {
        Some(self.display_unit)
    }

    fn set_display_unit(&mut self, unit: WeightUnit) {
        self.display_unit = unit;
    }
}
