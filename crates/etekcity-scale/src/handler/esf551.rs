use super::{Action, GattHandler, Reading, SessionError};
use crate::data::{Measurements, WeightUnit};
use crate::protocol::esf551;

/// ESF-551 session logic.
///
/// The scale streams weight frames on its own; the only command is the
/// display-unit change, sent on connect when the unit should change. The
/// Japan-market variant is kg-only and drops the connection if sent that
/// command, so it never is.
#[derive(Debug, Clone)]
pub struct Esf551Handler {
    japan: bool,
    display_unit: Option<WeightUnit>,
    unit_update_flag: bool,
    /// The reading last delivered this weigh-in. Some units re-send the final
    /// frame tens of ms later with a fresh sequence byte; a final that parses
    /// to the same reading is that repeat. A live frame means a new weigh-in
    /// and clears it, as does a new session.
    last_delivered: Option<esf551::Reading>,
}

impl Esf551Handler {
    /// A handler. `japan` selects the kg-only Japan-market variant.
    pub fn new(display_unit: Option<WeightUnit>, japan: bool) -> Self {
        let mut handler = Self {
            japan,
            display_unit: None,
            unit_update_flag: false,
            last_delivered: None,
        };
        if let Some(unit) = display_unit {
            handler.set_display_unit(unit);
        }
        handler
    }
}

impl GattHandler for Esf551Handler {
    fn reads_version_info(&self) -> bool {
        true
    }

    fn start(&mut self, _address: &str) -> Result<Vec<Action>, SessionError> {
        self.last_delivered = None;
        if self.japan {
            self.unit_update_flag = false;
        }
        let mut actions = Vec::new();
        if self.unit_update_flag {
            if let Some(unit) = self.display_unit {
                let payload = esf551::build_unit_update_payload(unit);
                log::debug!("ESF-551 unit change request: {unit} (payload {})", hex(&payload));
                actions.push(Action::Write(payload.to_vec()));
                self.unit_update_flag = false;
            }
        }
        Ok(actions)
    }

    fn on_notification(&mut self, payload: &[u8]) -> Vec<Action> {
        log::debug!("ESF-551 RX payload: {}", hex(payload));
        if let Some(parsed) = esf551::parse(payload) {
            if self.last_delivered == Some(parsed) {
                log::debug!("ESF-551 repeated final frame; already delivered, ignoring: {parsed:?}");
                return Vec::new();
            }
            self.last_delivered = Some(parsed);
            let scale_unit = WeightUnit::from_u8(parsed.display_unit);
            match self.display_unit {
                None => {
                    self.display_unit = scale_unit;
                    self.unit_update_flag = false;
                }
                Some(wanted) => self.unit_update_flag = scale_unit != Some(wanted) && !self.japan,
            }
            return vec![Action::Emit(Reading {
                display_unit: scale_unit,
                measurements: Measurements {
                    weight_kg: parsed.weight_kg,
                    impedance: parsed.impedance,
                    ..Measurements::default()
                },
            })];
        }
        if esf551::is_frame(payload) {
            // Live frame: a weigh-in is in progress, so the next final is a
            // new reading even if it matches the last one.
            self.last_delivered = None;
        }
        Vec::new()
    }

    fn display_unit(&self) -> Option<WeightUnit> {
        self.display_unit
    }

    fn set_display_unit(&mut self, unit: WeightUnit) {
        if self.japan {
            log::debug!("Ignoring display unit {unit}; the ESF-551 (Japan) is kg-only");
            return;
        }
        self.display_unit = Some(unit);
        self.unit_update_flag = true;
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
