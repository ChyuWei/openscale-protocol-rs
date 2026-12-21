// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{BioimpedanceReading, DeviceInfo, Measurement, ProtocolAction};

pub(crate) type Parser = fn(&DeviceInfo) -> Option<Frame>;

pub(crate) enum Frame {
    Live(f32),
    PendingImpedance(f32),
    Removed,
    Final(f32, Option<f32>),
    // Sinocare and IFIT repeat the same hundredths-of-a-kilogram reading.
    Repeated(u16),
}

/// A single weigh-in from one physical transmitter. No radio or clock is required.
/// Feed each fresh advertisement once. Replaying cached manufacturer data on
/// RSSI updates can falsely advance protocols that count repeated frames.
#[derive(Debug)]
pub struct BroadcastDecoder {
    parse: Parser,
    previous: u16,
    repeats: u8,
    pending_kg: Option<f32>,
    finished: bool,
}

impl BroadcastDecoder {
    pub(crate) fn new(parse: Parser) -> Self {
        Self {
            parse,
            previous: 0,
            repeats: 0,
            pending_kg: None,
            finished: false,
        }
    }

    /// Stable weight awaiting impedance. Start a host timer when this changes
    /// to `Some`. Identical broadcasts must not extend the deadline.
    pub fn pending_weight_kg(&self) -> Option<f32> {
        self.pending_kg
    }

    /// Emit a pending stable weight without impedance on host timeout or scan end.
    /// Does nothing after completion or while the weight is still fluctuating.
    pub fn flush_pending(&mut self) -> Option<ProtocolAction> {
        let kg = self.pending_kg?;
        Some(self.finish(kg, None))
    }

    /// Returns [`ProtocolAction::EmitLiveWeight`] for provisional readings and
    /// [`ProtocolAction::EmitMeasurement`] at most once. Ignore `None` and
    /// create a new decoder for the next weigh-in.
    pub fn decode(&mut self, device: &DeviceInfo) -> Option<ProtocolAction> {
        if self.finished {
            return None;
        }
        let (weight_kg, impedance) = match (self.parse)(device)? {
            Frame::Live(weight_kg) => {
                self.pending_kg = None;
                return Some(ProtocolAction::EmitLiveWeight { weight_kg });
            }
            Frame::PendingImpedance(weight_kg) => {
                self.pending_kg = Some(weight_kg);
                return Some(ProtocolAction::EmitLiveWeight { weight_kg });
            }
            Frame::Removed => return self.flush_pending(),
            Frame::Final(kg, ohms) => (kg, ohms),
            Frame::Repeated(raw) => {
                if self.previous != raw {
                    self.previous = raw;
                    self.repeats = 0;
                }
                if raw == 0 {
                    return None;
                }
                self.repeats += 1;
                let weight_kg = f32::from(raw) / 100.;
                if self.repeats < 9 {
                    return Some(ProtocolAction::EmitLiveWeight { weight_kg });
                }
                (weight_kg, None)
            }
        };
        Some(self.finish(weight_kg, impedance))
    }

    fn finish(&mut self, weight_kg: f32, impedance: Option<f32>) -> ProtocolAction {
        self.pending_kg = None;
        self.finished = true;
        let mut m = Measurement {
            weight_kg,
            ..Default::default()
        };
        if let Some(impedance_ohm) = impedance {
            m.bioimpedance.push(BioimpedanceReading {
                frequency_khz: None,
                impedance_ohm,
                phase_angle_deg: None,
            });
        }
        ProtocolAction::EmitMeasurement(m)
    }
}
