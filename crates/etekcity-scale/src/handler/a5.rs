use super::esf551::hex;
use super::{Action, GattHandler, Reading, SessionError};
use crate::data::{Measurements, WeightUnit};
use crate::protocol::{a5, efsc651};

/// Status, flag and ack frames that carry nothing we use. 0x413C is not
/// here: on some EFS-A591S firmwares it is the plaintext final result.
const STATUS_OPCODES: [u16; 6] = [0x4202, 0x4420, 0x413B, 0x413D, 0x4434, 0x4436];

/// Which A5-protocol scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum A5Variant {
    /// EFS-A591S (Apex HR): result opcode 0x443A, heart rate, plaintext
    /// fallback on some firmwares.
    EfsA591s,
    /// EFS-C651: result opcode 0x4422, encoded impedance, no heart rate.
    EfsC651,
}

impl A5Variant {
    fn name(self) -> &'static str {
        match self {
            Self::EfsA591s => "EFS-A591S",
            Self::EfsC651 => "EFS-C651",
        }
    }
}

/// Session logic for the encrypted A5 protocol.
///
/// On connect: send KEY_EXCHANGE. On the scale's reply: derive the key, then
/// send KEY_VERIFY and, when a unit is configured, the unit command. Only the
/// final result frame is delivered; the live weight stream is ignored.
///
/// Key derivation needs the scale's real MAC address.
#[derive(Debug, Clone)]
pub struct A5Handler {
    variant: A5Variant,
    display_unit: Option<WeightUnit>,
    address: String,
    reasm: a5::FrameReassembler,
    seq: u8,
    dh: Option<a5::DhParams>,
    key: Option<[u8; 16]>,
    iv: Option<[u8; 16]>,
}

impl A5Handler {
    /// A handler for `variant`.
    pub fn new(variant: A5Variant, display_unit: Option<WeightUnit>) -> Self {
        Self {
            variant,
            display_unit,
            address: String::new(),
            reasm: a5::FrameReassembler::new(),
            seq: 0x0A,
            dh: None,
            key: None,
            iv: None,
        }
    }

    fn next_seq(&mut self) -> u8 {
        self.seq = self.seq.wrapping_add(1);
        self.seq
    }

    /// Start a session with fixed DH parameters, IV source aside (for tests).
    #[doc(hidden)]
    pub fn start_with_dh(&mut self, address: &str, dh: a5::DhParams) -> Result<Vec<Action>, SessionError> {
        let name = self.variant.name();
        if !address.contains(':') {
            return Err(SessionError(format!(
                "{name} needs the device MAC for key derivation; got {address:?}"
            )));
        }
        self.address = address.to_owned();
        self.reasm = a5::FrameReassembler::new();
        self.key = None;
        self.iv = None;
        self.dh = Some(dh);
        let seq = self.next_seq();
        let frame = a5::build_key_exchange(seq, address, &dh).map_err(|e| SessionError(e.to_string()))?;
        log::debug!("{name} sending key exchange: {}", hex(&frame));
        Ok(vec![Action::Write(frame)])
    }

    /// Handle a key-exchange reply with a given IV (for tests).
    #[doc(hidden)]
    pub fn on_key_exchange(&mut self, frame: &[u8], iv: [u8; 16]) -> Vec<Action> {
        let (Some(h), Some(dh)) = (a5::parse_key_exchange_response(frame), self.dh) else {
            return Vec::new();
        };
        let shared = a5::compute_shared(h, dh.g, dh.d);
        let Ok(key) = a5::derive_key(shared, &self.address) else {
            return Vec::new();
        };
        self.key = Some(key);
        self.iv = Some(iv);
        log::debug!("{} key established (h={h}), sending verify", self.variant.name());
        let mut actions = Vec::new();
        let seq = self.next_seq();
        if let Ok(verify) = a5::build_key_verify(seq, &self.address, &iv, &key) {
            actions.push(Action::Write(verify));
        }
        if let Some(unit) = self.display_unit {
            let seq = self.next_seq();
            if let Ok(frame) = a5::build_set_unit(seq, unit.as_u8(), &key, &iv) {
                actions.push(Action::Write(frame));
            }
        }
        actions
    }

    fn handle_frame(&mut self, frame: &[u8]) -> Vec<Action> {
        let Some(parsed) = a5::parse_frame(frame) else {
            return Vec::new();
        };
        let name = self.variant.name();
        let result_opcode = match self.variant {
            A5Variant::EfsA591s => a5::OPCODE_RESULT,
            A5Variant::EfsC651 => a5::OPCODE_RESULT_C651,
        };
        match parsed.opcode {
            a5::OPCODE_KEY_EXCHANGE => self.on_key_exchange(frame, a5::random_iv()),
            op if op == result_opcode => {
                let (Some(key), Some(iv)) = (self.key, self.iv) else {
                    return Vec::new();
                };
                let pt = a5::decrypt_frame_payload(&key, &iv, &parsed);
                let measurement = match self.variant {
                    A5Variant::EfsA591s => a5::parse_result(&pt),
                    A5Variant::EfsC651 => efsc651::parse_result(&pt),
                };
                self.emit(measurement)
            }
            a5::OPCODE_RESULT_PLAIN if self.variant == A5Variant::EfsA591s => {
                // Firmwares that skip the handshake send the result in the
                // clear, with its own layout past the weight field.
                let pt = a5::plain_payload(&parsed);
                let measurement = a5::parse_result_plain(&pt);
                if measurement.as_ref().is_none_or(|m| m.weight_kg <= 0.0) {
                    log::debug!("{name} plaintext result not parseable: {}", hex(&pt));
                }
                self.emit(measurement)
            }
            a5::OPCODE_MEASUREMENT | a5::OPCODE_MEASUREMENT_PLAIN => Vec::new(),
            op if STATUS_OPCODES.contains(&op) || op == a5::OPCODE_RESULT_PLAIN => Vec::new(),
            op => {
                log::debug!("{name} unhandled opcode 0x{op:04x}: {}", hex(frame));
                Vec::new()
            }
        }
    }

    fn emit(&self, measurement: Option<a5::Measurement>) -> Vec<Action> {
        let Some(m) = measurement.filter(|m| m.weight_kg > 0.0) else {
            return Vec::new();
        };
        let heart_rate = match self.variant {
            A5Variant::EfsA591s => m.heart_rate,
            A5Variant::EfsC651 => None,
        };
        vec![Action::Emit(Reading {
            // Prefer the unit the scale showed this reading in.
            display_unit: m.display_unit.and_then(WeightUnit::from_u8).or(self.display_unit),
            measurements: Measurements {
                weight_kg: m.weight_kg,
                impedance: m.impedance.filter(|&z| z != 0),
                impedance_500khz: None,
                heart_rate,
            },
        })]
    }
}

impl GattHandler for A5Handler {
    fn start(&mut self, address: &str) -> Result<Vec<Action>, SessionError> {
        self.start_with_dh(address, a5::generate_dh())
    }

    fn on_notification(&mut self, payload: &[u8]) -> Vec<Action> {
        let frames = self.reasm.feed(payload);
        frames.iter().flat_map(|frame| self.handle_frame(frame)).collect()
    }

    fn display_unit(&self) -> Option<WeightUnit> {
        self.display_unit
    }

    fn set_display_unit(&mut self, unit: WeightUnit) {
        self.display_unit = Some(unit);
    }
}
