// SPDX-License-Identifier: GPL-3.0-or-later
// Adapted from KeepS3Handler.kt, Copyright (C) 2026 openScale contributors.
use crate::{BioimpedanceReading, Date};

pub const MAGIC: u8 = 0x53;
pub const OK: u8 = 0x80;
pub const EVENT: u8 = 0x57;
pub const RECORD: u8 = 0x58;
pub const FINAL: u8 = 0x29;

pub fn request(op: u8, payload: &[u8]) -> Option<Vec<u8>> {
    let mut frame = vec![1, MAGIC, op, 0, u8::try_from(payload.len()).ok()?];
    frame.extend_from_slice(payload);
    Some(frame)
}
pub fn ack(op: u8) -> Vec<u8> {
    vec![4, MAGIC, op, 0, 0, OK]
}

pub fn response(frame: &[u8]) -> Option<(u8, u8, &[u8])> {
    let [2, MAGIC, op, 0, len, status, data @ ..] = frame else {
        return None;
    };
    (data.len() == usize::from(*len)).then_some((*op, *status, data))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    pub stage: u8,
    pub weight_raw: u16,
    pub device_impedance: u16,
    pub heart_rate: u8,
}

pub fn parse_measurement_event(frame: &[u8]) -> Option<Event> {
    let &[3, MAGIC, EVENT, 0, 8, stage, a, b, _, _, c, d, hr] = frame else {
        return None;
    };
    Some(Event {
        stage,
        weight_raw: u16::from_be_bytes([a, b]),
        device_impedance: u16::from_be_bytes([c, d]),
        heart_rate: hr,
    })
}

pub fn decode_encoded_impedance([a, b, c]: [u8; 3]) -> Option<u16> {
    let upper = u16::from_be_bytes([b & 15, a]);
    let lower = u16::from(c) * 4 + u16::from(b >> 4);
    let z = upper.checked_sub(lower)? / 2;
    (200..=1200).contains(&z).then_some(z)
}

#[derive(Debug, Clone, PartialEq)]
pub struct FinalRecord {
    pub weight_raw: u16,
    pub readings: Vec<BioimpedanceReading>,
    pub heart_rate: u8,
}

pub fn parse_final_record(frame: &[u8]) -> Option<FinalRecord> {
    if frame.len() != 66 || !frame.starts_with(&[3, MAGIC, RECORD, 0, 61]) {
        return None;
    }
    let mut readings = Vec::with_capacity(2);
    for (khz, i, j) in [(50, 55, 61), (100, 58, 63)] {
        if let Some(z) = decode_encoded_impedance([frame[i], frame[i + 1], frame[i + 2]]) {
            let phase = i16::from_be_bytes([frame[j], frame[j + 1]]);
            readings.push(BioimpedanceReading {
                frequency_khz: Some(khz),
                impedance_ohm: f32::from(z),
                phase_angle_deg: (phase < 0).then_some(-f32::from(phase) / 10.),
            });
        }
    }
    Some(FinalRecord {
        weight_raw: u16::from_be_bytes([frame[53], frame[54]]),
        readings,
        heart_rate: frame[65],
    })
}

/// Lower-case hexadecimal identifier repeated twice in profile and control frames.
pub struct Token([u8; 24]);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Token").finish_non_exhaustive()
    }
}

impl Token {
    pub fn parse(s: &str) -> Option<Self> {
        let mut bytes: [u8; 24] = s.as_bytes().try_into().ok()?;
        bytes.make_ascii_lowercase();
        bytes
            .iter()
            .all(u8::is_ascii_hexdigit)
            .then_some(Self(bytes))
    }
    pub fn generate(bytes: &[u8]) -> Option<Self> {
        let mut result = [0; 24];
        const HEX: &[u8; 16] = b"0123456789abcdef";
        for (dst, b) in result
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(bytes.get(..12)?)
        {
            dst[0] = HEX[(b >> 4) as usize];
            dst[1] = HEX[(b & 15) as usize];
        }
        Some(Self(result))
    }
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).expect("validated ASCII token")
    }
    fn pair(&self, dst: &mut [u8]) {
        dst[..24].copy_from_slice(&self.0);
        dst[24..48].copy_from_slice(&self.0)
    }
}

/// The profile uses the 0x57 device value, never either decoded 0x58 band.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviousRecord {
    pub timestamp: u32,
    pub weight_raw: u16,
    pub device_impedance: u16,
}
impl PreviousRecord {
    pub fn parse(value: &str) -> Option<Self> {
        let mut fields = value.split(':');
        let timestamp = fields.next()?.parse().ok()?;
        let weight_raw = fields.next()?.parse().ok()?;
        let device_impedance = fields.next()?.parse().ok()?;
        (fields.next().is_none() && timestamp > 0 && weight_raw > 0 && device_impedance > 0)
            .then_some(Self {
                timestamp,
                weight_raw,
                device_impedance,
            })
    }
}

pub fn build_profile_payload(
    token: &Token,
    previous: Option<PreviousRecord>,
    height: u8,
    birth: Date,
) -> [u8; 63] {
    let mut payload = [0; 63];
    token.pair(&mut payload);
    if let Some(r) = previous {
        payload[48..50].copy_from_slice(&r.weight_raw.to_be_bytes());
        payload[50..54].copy_from_slice(&r.timestamp.to_be_bytes());
        payload[54..56].copy_from_slice(&r.device_impedance.to_be_bytes());
    }
    payload[58] = height;
    payload[59..61].copy_from_slice(&(birth.year().clamp(0, 65535) as u16).to_be_bytes());
    payload[61] = birth.month() as u8;
    payload[62] = birth.day();
    payload
}

pub fn control(token: &Token, start: bool) -> [u8; 50] {
    let mut payload = [0; 50];
    token.pair(&mut payload);
    payload[49] = u8::from(start);
    payload
}
