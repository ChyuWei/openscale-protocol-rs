// SPDX-License-Identifier: GPL-3.0-or-later
// Adapted from openScale 9161035: PicoocBroadcastHandler and YunmaiXHandler
// (C) 2026 openScale contributors; QNHandlerBroadcast, SinocareHandler and
// MiScaleHandler (C) 2025 olie.xdev. Rust port, December 2026.
// Xiaomi service data layout cross-checked against ESPHome xiaomi_miscale:
// https://github.com/esphome/esphome/blob/62d22a2954be1f9306428b3776fd6ca19874084c/esphome/components/xiaomi_miscale/xiaomi_miscale.cpp
use crate::{
    DeviceFilterSpec, DeviceInfo, LinkMode,
    MatchConfidence::{self, Exact, Heuristic},
    ModelDescriptor, Uuid,
    broadcast::{Frame, Parser},
    registry::Driver,
    uuid16,
};

// A service UUID filter can miss packets carrying only service or manufacturer data.
const fn model(
    id: &'static str,
    display_name: &'static str,
    name: Option<&'static str>,
    detect: fn(&DeviceInfo) -> Option<MatchConfidence>,
    parse: Parser,
) -> ModelDescriptor {
    ModelDescriptor {
        model_id: id,
        display_name,
        link_mode: LinkMode::Broadcast,
        required_profile_fields: &[],
        filter: DeviceFilterSpec {
            name,
            name_prefix: None,
            advertised_services: &[],
            optional_services: &[],
        },
        detect,
        driver: Driver::Broadcast(parse),
    }
}

fn named(d: &DeviceInfo, name: &str) -> bool {
    d.name
        .as_deref()
        .is_some_and(|n| n.trim().eq_ignore_ascii_case(name))
}

pub(crate) const PICOOC: ModelDescriptor = model(
    "picooc.mini_lite",
    "PICOOC Mini Lite",
    Some("PICOOC-L"),
    |d| {
        named(d, "PICOOC-L").then(|| {
            if picooc(d).is_some() {
                Exact
            } else {
                Heuristic
            }
        })
    },
    picooc,
);

fn picooc(d: &DeviceInfo) -> Option<Frame> {
    if !named(d, "PICOOC-L") {
        return None;
    }
    d.manufacturer_data.iter().find_map(|(id, data)| {
        let &[_, _, _, _, state, _, hi, lo, zh, zl, _, _, _, _] = data.as_slice() else {
            return None;
        };
        // Company ID is the first two bytes of the embedded address.
        let sum = id
            .to_le_bytes()
            .into_iter()
            .chain(data.iter().copied())
            .fold(0u8, u8::wrapping_add);
        let kg = f32::from(u16::from_be_bytes([hi, lo])) / 20.;
        if sum != 0xff || !(0.5..=300.).contains(&kg) {
            return None;
        }
        let z = u16::from_be_bytes([zh, zl]);
        Some(if state == 0x39 {
            Frame::Final(kg, (1..u16::MAX).contains(&z).then(|| f32::from(z) / 10.))
        } else {
            Frame::Live(kg)
        })
    })
}

pub(crate) const QN: ModelDescriptor = model(
    "qn.broadcast",
    "QN AABB / FITINDEX FT-26R",
    None,
    |d| qn_data(d).map(|_| Exact),
    qn,
);

fn qn_data(d: &DeviceInfo) -> Option<&[u8]> {
    let b = d.manufacturer_data.get(&0xffff)?;
    (b.len() >= 19 && b.starts_with(&[0xaa, 0xbb])).then_some(b)
}

fn qn(d: &DeviceInfo) -> Option<Frame> {
    let b = qn_data(d)?;
    let kg = f32::from(u16::from_le_bytes([b[17], b[18]])) / 100.;
    if !(0.5..=300.).contains(&kg) {
        return None;
    }
    // Only the FT-26R signature permits bit zero to mark a final reading.
    let mask = if b.get(19..22) == Some(&[0x51, 0x0e, 0x03]) {
        0x21
    } else {
        0x20
    };
    Some(if b[15] & mask != 0 {
        Frame::Final(kg, None)
    } else {
        Frame::Live(kg)
    })
}

pub(crate) const YUNMAI: ModelDescriptor = model(
    "yunmai.x",
    "Yunmai X",
    None,
    |d| {
        if yunmai(d).is_some() {
            Some(Exact)
        } else {
            d.services.contains(&uuid16(0x1320)).then_some(Heuristic)
        }
    },
    yunmai,
);

fn yunmai(d: &DeviceInfo) -> Option<Frame> {
    d.manufacturer_data.values().find_map(|data| {
        let &[_, _, _, _, a, b, c, session, state, hi, lo, zh, zl, check] = data.as_slice() else {
            return None;
        };
        if !matches!([a, b, c], [0x0b, 0x74, 0x17] | [0x06, 0x52, 0x11])
            || session ^ state ^ hi ^ lo ^ zh ^ zl != check
        {
            return None;
        }
        let kg = f32::from(u16::from_be_bytes([hi, lo])) / 100.;
        let z = u16::from_be_bytes([zh, zl]);
        match state {
            1 | 2 if kg > 0. => Some(Frame::Live(kg)),
            3 if kg > 0. => Some(Frame::Final(kg, (z > 0).then(|| f32::from(z)))),
            _ => None,
        }
    })
}

pub(crate) const SINOCARE: ModelDescriptor = model(
    "sinocare.weight_scale",
    "Sinocare CW286",
    Some("Weight Scale"),
    |d| named(d, "Weight Scale").then_some(Heuristic),
    |d| repeated(d, "Weight Scale"),
);
pub(crate) const IFIT: ModelDescriptor = model(
    "ifit.scale",
    "IFIT",
    Some("IFIT"),
    |d| named(d, "IFIT").then_some(Heuristic),
    |d| repeated(d, "IFIT"),
);

fn repeated(d: &DeviceInfo, name: &str) -> Option<Frame> {
    if !named(d, name) {
        return None;
    }
    [0xff64, 0].into_iter().find_map(|id| {
        let data = d.manufacturer_data.get(&id)?.get(..17)?;
        if data[6..16].iter().fold(0, |v, b| v ^ b) != data[16] {
            return None;
        }
        Some(Frame::Repeated(u16::from_le_bytes([data[9], data[10]])))
    })
}

const WEIGHT: Uuid = uuid16(0x181d);
const BODY: Uuid = uuid16(0x181b);
pub(crate) const MI_V1: ModelDescriptor = model(
    "xiaomi.mi_scale_v1",
    "Mi Scale V1",
    None,
    |d| mi_data(d, WEIGHT, 10).map(|_| Heuristic),
    |d| mi(d, WEIGHT),
);
pub(crate) const MI_V2: ModelDescriptor = model(
    "xiaomi.mi_scale_v2",
    "Mi Scale V2",
    None,
    |d| mi_data(d, BODY, 13).map(|_| Heuristic),
    |d| mi(d, BODY),
);

fn mi_data(d: &DeviceInfo, service: Uuid, len: usize) -> Option<&[u8]> {
    let b = d.service_data.get(&service)?;
    // MI SCALE2 can advertise either layout. Never infer the variant from the name.
    let name = d.name.as_deref()?.trim().to_ascii_uppercase();
    (b.len() == len
        && (name == "MI SCALE2"
            || name.starts_with("MI_SCALE")
            || name.starts_with("MIBCS")
            || name.starts_with("MIBFS")))
    .then_some(b)
}

fn mi(d: &DeviceInfo, service: Uuid) -> Option<Frame> {
    let (flags, pounds, raw, z) = if service == WEIGHT {
        let b = mi_data(d, WEIGHT, 10)?;
        // Region-specific catty conversion is not supported.
        if b[0] & 0x10 != 0 {
            return None;
        }
        (b[0], b[0] & 1 != 0, u16::from_le_bytes([b[1], b[2]]), None)
    } else {
        let b = mi_data(d, BODY, 13)?;
        if b[1] & 0x40 != 0 || !matches!(b[0], 2 | 3) {
            return None;
        }
        let ohms = u16::from_le_bytes([b[9], b[10]]);
        (
            b[1],
            b[0] == 3,
            u16::from_le_bytes([b[11], b[12]]),
            (b[1] & 2 != 0 && (1..3000).contains(&ohms)).then(|| f32::from(ohms)),
        )
    };
    if flags & 0x80 != 0 {
        return (service == BODY).then_some(Frame::Removed);
    }
    if raw == 0 {
        return None;
    }
    let kg = if pounds {
        f32::from(raw) / 100. * 0.453_592_37
    } else {
        f32::from(raw) / 200.
    };
    if kg > 300. {
        return None;
    }
    Some(if flags & 0x20 == 0 {
        Frame::Live(kg)
    } else if service == BODY && z.is_none() {
        // Weight can lock several seconds before the impedance reading arrives.
        Frame::PendingImpedance(kg)
    } else {
        Frame::Final(kg, z)
    })
}
