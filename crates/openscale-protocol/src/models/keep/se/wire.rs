//! Keep SE25 wire formats. A record is shared by advertising, history
//! and push notifications. Only the push appends unit and stability.
use super::{Sample, codec};
use crate::{BioimpedanceReading, Measurement, UserProfile, bia};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Kilograms,
    Jin,
    Pounds,
    Unknown(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stability {
    Stable,
    Unstable,
    Unknown(u8),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Record {
    pub sample: Sample,
    pub encoded_50_khz: [u8; 3],
    pub encoded_100_khz: [u8; 3],
}

impl Record {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let &[a, b, c, d, hi, lo, z1, z2, z3, z4, z5, z6] = bytes else {
            return None;
        };
        let device_time = u32::from_be_bytes([a, b, c, d]);
        let raw = u16::from_be_bytes([hi, lo]);
        if matches!(raw, 0 | u16::MAX) || matches!(device_time, 0 | u32::MAX) {
            return None;
        }
        Some(Self {
            sample: Sample {
                device_time,
                weight_kg: f32::from(raw) / 200.,
            },
            encoded_50_khz: [z1, z2, z3],
            encoded_100_khz: [z4, z5, z6],
        })
    }

    /// Preserve weight and individual bands even when the profile or a
    /// second impedance is absent. SE supplies no phase angle or pulse here.
    pub fn measurement(&self, user: &UserProfile) -> Measurement {
        let mut m = Measurement {
            timestamp_unix_secs: Some(self.sample.device_time.into()),
            weight_kg: self.sample.weight_kg,
            ..Default::default()
        };
        for (khz, encoded) in [(50, self.encoded_50_khz), (100, self.encoded_100_khz)] {
            if let Some(z) = codec::decode_encoded_impedance(encoded) {
                m.bioimpedance.push(BioimpedanceReading {
                    frequency_khz: Some(khz),
                    impedance_ohm: f32::from(z),
                    phase_angle_deg: None,
                });
            }
        }
        // Both models use the BHKeep two-leg calculation, with two distinct inputs.
        m.composition = bia::keep_s3::calculate(user, &m);
        m
    }
}

/// Decode the complete 0x20 payload. Never shift record boundaries or
/// silently accept a truncated final entry. Ignore empty device slots.
pub fn parse_history(payload: &[u8]) -> Option<Vec<Record>> {
    let (rows, tail) = payload.as_chunks::<12>();
    tail.is_empty()
        .then(|| rows.iter().filter_map(|row| Record::parse(row)).collect())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeightEvent {
    pub record: Record,
    pub unit: Unit,
    pub stability: Stability,
}

impl WeightEvent {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let [3, codec::MAGIC, 0x56, 0, 14, body @ .., unit, stable] = bytes else {
            return None;
        };
        Some(Self {
            record: Record::parse(body)?,
            unit: match *unit {
                0 => Unit::Kilograms,
                1 => Unit::Jin,
                2 => Unit::Pounds,
                v => Unit::Unknown(v),
            },
            stability: match *stable {
                1 => Stability::Stable,
                2 => Stability::Unstable,
                v => Stability::Unknown(v),
            },
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceDetails<'a> {
    pub serial: &'a str,
    pub firmware: &'a str,
    pub hardware: &'a str,
    pub mac: &'a str,
    pub flags: u8,
}

impl<'a> DeviceDetails<'a> {
    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        let (&flags, text) = bytes.split_last()?;
        let mut fields = std::str::from_utf8(text.strip_suffix(b";")?)
            .ok()?
            .split(';');
        let mut next = || {
            fields
                .next()
                .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        };
        let result = Self {
            serial: next()?,
            firmware: next()?,
            hardware: next()?,
            mac: next()?,
            flags,
        };
        fields.next().is_none().then_some(result)
    }
}

/// One response at a time. Length is a big-endian 16-bit count of payload
/// bytes, excluding status. K/E/P chunks carry a single response.
#[derive(Default)]
pub(super) struct ResponseParts {
    bytes: Vec<u8>,
    len: usize,
    next: u8,
    status: u8,
}
impl ResponseParts {
    pub(super) fn progress(&self) -> usize {
        self.bytes.len()
    }

    pub(super) fn push(&mut self, expected: u8, frame: &[u8]) -> Option<(u8, Vec<u8>)> {
        match frame {
            [2, tag @ (b'S' | b'K'), op, hi, lo, status, chunk @ ..] if *op == expected => {
                *self = Self::default();
                let len = usize::from(u16::from_be_bytes([*hi, *lo]));
                if *tag == b'S' {
                    return (len == chunk.len()).then(|| (*status, chunk.to_vec()));
                }
                if chunk.len() < len {
                    self.bytes.extend_from_slice(chunk);
                    self.len = len;
                    self.status = *status;
                    self.next = 1;
                }
            }
            [2, tag @ (b'E' | b'P'), seq, chunk @ ..] => {
                if self.next == 0
                    || *seq != self.next
                    || chunk.is_empty()
                    || chunk.len() > self.len - self.bytes.len()
                {
                    *self = Self::default();
                    return None;
                }
                self.bytes.extend_from_slice(chunk);
                if *tag == b'P' {
                    let done = std::mem::take(self);
                    return (done.bytes.len() == done.len).then_some((done.status, done.bytes));
                }
                if let Some(next) = self.next.checked_add(1) {
                    self.next = next
                } else {
                    *self = Self::default()
                }
            }
            _ => {}
        }
        None
    }
}
