// SPDX-License-Identifier: GPL-3.0-or-later
// Ported Dec 2026 from openScale 9161035 PicoocBroadcastHandlerTest,
// QNHandlerBroadcastFT26RTest, SinocareHandlerTest and YunmaiXHandlerTest.
// Copyright 2025 olie.xdev and 2026 openScale contributors.
// Xiaomi vectors below are synthetic.
use openscale_protocol::{ProtocolAction as A, *};

fn adv(name: &str, id: u16, data: &[u8]) -> DeviceInfo {
    DeviceInfo {
        name: Some(name.into()),
        manufacturer_data: [(id, data.to_vec())].into(),
        ..Default::default()
    }
}
fn decoder(id: &str) -> BroadcastDecoder {
    ModelRegistry::get(id).unwrap().create_decoder().unwrap()
}
fn check(id: &str, d: &DeviceInfo, kg: f32, z: Option<f32>) {
    let matches = ModelRegistry::detect(d);
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].model_id, id);
    let mut rx = decoder(id);
    let Some(A::EmitMeasurement(m)) = rx.decode(d) else {
        panic!("missing {id} reading")
    };
    assert!((m.weight_kg - kg).abs() < 0.001);
    assert_eq!(m.bioimpedance.len(), usize::from(z.is_some()));
    assert_eq!(m.bioimpedance.first().map(|r| r.impedance_ohm), z);
    assert!(m.composition.is_none() && m.timestamp_unix_secs.is_none());
    assert_eq!(rx.decode(d), None);
}
#[test]
fn registry_separates_links_and_has_unique_ids() {
    let mut ids = std::collections::BTreeSet::new();
    for m in ModelRegistry::models() {
        assert!(ids.insert(m.model_id));
        if m.link_mode == LinkMode::Gatt {
            assert!(matches!(
                m.create_decoder(),
                Err(ProtocolError::UnsupportedModel)
            ));
        } else {
            assert!(!m.confirm_gatt(&GattProfile::default()));
            assert!(matches!(
                m.create_session(SessionContext::default()),
                Err(ProtocolError::UnsupportedModel)
            ));
            assert!(m.create_decoder().is_ok());
        }
    }
}
#[test]
fn picooc_three_captures_checksum_and_missing_impedance() {
    let id = "picooc.mini_lite";
    // Address bytes replaced with a synthetic address having the same byte sum.
    for (lo, ohm, lb, sum, kg, z) in [
        (0x5e, 0x38, 4, 0x9c, 81.5, 492.),
        (0x60, 0x74, 6, 0x5c, 81.6, 498.),
        (0x76, 0x60, 0x20, 0x40, 82.7, 496.),
    ] {
        let data = [
            0, 0, 0, 0xd0, 0x39, 0x1f, 6, lo, 0x13, ohm, 0x87, lb, 0, sum,
        ];
        let d = adv("picooc-l", 1, &data);
        check(id, &d, kg, Some(z));
        assert!(decoder(id).decode(&adv("PICOOC-L", 2, &data)).is_none());
        assert!(ModelRegistry::detect(&adv("PICOOC-L1", 1, &data)).is_empty());
        let mut b = data;
        b[4] = 0x38;
        b[13] += 1;
        assert!(matches!(
            decoder(id).decode(&adv("PICOOC-L", 1, &b)),
            Some(A::EmitLiveWeight { .. })
        ));
        b = data;
        b[8..10].fill(255);
        b[13] = !b[..13].iter().copied().fold(1u8, u8::wrapping_add);
        check(id, &adv("PICOOC-L", 1, &b), kg, None);
    }
}
#[test]
fn qn_does_not_apply_fitindex_status_to_other_devices() {
    let id = "qn.broadcast";
    let mut b = [
        0xaa, 0xbb, 0, 0, 0x5e, 0, 0x53, 1, 0x72, 0, 0, 0, 255, 255, 255, 0x15, 0, 0x76, 0x1b,
        0x51, 0xe, 3, 0x23, 0,
    ];
    let d = |b: &[u8]| adv("", 65535, b);
    check(id, &d(&b), 70.30, None);
    assert!(decoder(id).decode(&adv("", 0, &b)).is_none());
    b[15] = 0x14;
    assert!(matches!(
        decoder(id).decode(&d(&b)),
        Some(A::EmitLiveWeight { .. })
    ));
    b[15] = 0x15;
    assert!(matches!(
        decoder(id).decode(&d(&b[..19])),
        Some(A::EmitLiveWeight { .. })
    ));
    b[15] = 0x20;
    check(id, &d(&b[..19]), 70.30, None);
    b[17..19].fill(0);
    assert!(decoder(id).decode(&d(&b)).is_none());
}
#[test]
fn yunmai_variants_and_completion() {
    let id = "yunmai.x";
    let mut b = [0, 0, 0, 0, 6, 0x52, 0x11, 0x7f, 3, 0x22, 0x3d, 1, 0x62, 0];
    check(id, &adv("", 0, &b), 87.65, Some(354.));
    b[9] ^= 1;
    assert!(decoder(id).decode(&adv("", 0, &b)).is_none());
    b = [0, 0, 0, 0, 0x0b, 0x74, 0x17, 4, 3, 0x1f, 0x40, 0, 0, 0x58];
    check(id, &adv("", 0, &b), 80., None);
    for state in [1, 2] {
        b[8] = state;
        b[13] = 0x58 ^ 3 ^ state;
        assert!(matches!(
            decoder(id).decode(&adv("", 0, &b)),
            Some(A::EmitLiveWeight { .. })
        ));
    }
    b[5] = 0;
    assert!(decoder(id).decode(&adv("", 0, &b)).is_none());
}
#[test]
fn sinocare_and_ifit_require_nine_matching_frames() {
    let locked = [
        0, 0, 0, 0, 0, 0x83, 0xce, 1, 2, 0x8e, 0x21, 0, 0, 0, 0, 1, 0x63,
    ];
    let end = [
        0, 0, 0, 0, 0, 0x83, 0xce, 1, 2, 0x8e, 0x21, 255, 255, 0, 0, 0, 0x62,
    ];
    let cw = [0, 0, 0, 0, 0, 0, 0xce, 0, 0, 6, 0x1d, 0, 0, 0, 0, 1, 0xd4];
    for (id, name, company, start, last, kg) in [
        ("ifit.scale", "ifit", 0, locked, end, 85.90),
        ("sinocare.weight_scale", "Weight Scale", 0, cw, cw, 74.30),
        (
            "sinocare.weight_scale",
            "Weight Scale",
            0xff64,
            cw,
            cw,
            74.30,
        ),
    ] {
        let d = adv(name, company, &start);
        assert_eq!(ModelRegistry::detect(&d)[0].model_id, id);
        let mut rx = decoder(id);
        let mut bad = start;
        bad[16] ^= 1;
        assert_eq!(rx.decode(&adv(name, company, &bad)), None);
        rx.decode(&adv(name, company, if start == cw { &locked } else { &cw }));
        for _ in 0..8 {
            assert_eq!(rx.decode(&d), Some(A::EmitLiveWeight { weight_kg: kg }));
        }
        let Some(A::EmitMeasurement(m)) = rx.decode(&adv(name, company, &last)) else {
            panic!()
        };
        assert_eq!(m.weight_kg, kg);
        assert!(rx.decode(&d).is_none());
    }
}
fn mi(uuid: u16, data: &[u8]) -> DeviceInfo {
    DeviceInfo {
        name: Some("MI SCALE2".into()),
        service_data: [(uuid16(uuid), data.to_vec())].into(),
        ..Default::default()
    }
}
#[test]
fn mi_variant_uses_service_data_and_flags() {
    let v1 = "xiaomi.mi_scale_v1";
    let v2 = "xiaomi.mi_scale_v2";
    let b = [0x22, 0xb0, 0x36, 0xea, 7, 1, 2, 3, 4, 5];
    check(v1, &mi(0x181d, &b), 70., None);
    let mut b = [2, 0x22, 0xea, 7, 1, 2, 3, 4, 5, 0xf4, 1, 0xb0, 0x36];
    check(v2, &mi(0x181b, &b), 70., Some(500.));
    assert!(ModelRegistry::detect(&mi(0x181d, &b)).is_empty());
    b[0] = 3;
    check(v2, &mi(0x181b, &b), 63.503, Some(500.));
    b[1] = 0xa2;
    assert!(decoder(v2).decode(&mi(0x181b, &b)).is_none());
    b[1] = 0;
    assert!(matches!(
        decoder(v2).decode(&mi(0x181b, &b)),
        Some(A::EmitLiveWeight { .. })
    ));
}
fn mi_v2(flags: u8, raw: u16, ohms: u16) -> DeviceInfo {
    let [lo, hi] = raw.to_le_bytes();
    let [zl, zh] = ohms.to_le_bytes();
    mi(0x181b, &[2, flags, 0xea, 7, 1, 2, 3, 4, 5, zl, zh, lo, hi])
}

#[test]
fn mi_v2_waits_for_valid_impedance_and_publishes_once() {
    let mut rx = decoder("xiaomi.mi_scale_v2");
    for (flags, ohms) in [(0x20, 450), (0x20, 0), (0x22, 0), (0x22, 3000)] {
        assert_eq!(
            rx.decode(&mi_v2(flags, 14000, ohms)),
            Some(A::EmitLiveWeight { weight_kg: 70. })
        );
        assert_eq!(rx.pending_weight_kg(), Some(70.));
    }
    let ready = mi_v2(0x22, 14000, 500);
    let Some(A::EmitMeasurement(m)) = rx.decode(&ready) else {
        panic!("missing final reading")
    };
    assert_eq!(m.weight_kg, 70.);
    assert_eq!(m.bioimpedance[0].impedance_ohm, 500.);
    assert_eq!(rx.pending_weight_kg(), None);
    assert_eq!(rx.flush_pending(), None);
    assert_eq!(rx.decode(&ready), None);
}

#[test]
fn mi_v2_timeout_or_removal_flushes_only_the_last_stable_weight() {
    for removed in [false, true] {
        let mut rx = decoder("xiaomi.mi_scale_v2");
        assert_eq!(rx.flush_pending(), None);
        rx.decode(&mi_v2(0x20, 14000, 0));
        rx.decode(&mi_v2(0x20, 14200, 0));
        let action = if removed {
            rx.decode(&mi_v2(0x80, 0, 0))
        } else {
            rx.flush_pending()
        };
        assert_eq!(
            action,
            Some(A::EmitMeasurement(Measurement {
                weight_kg: 71.,
                ..Default::default()
            }))
        );
        assert_eq!(rx.flush_pending(), None);
        assert_eq!(rx.decode(&mi_v2(0x22, 14200, 500)), None);
    }
}

#[test]
fn mi_v2_renewed_motion_cancels_the_pending_weight() {
    let mut rx = decoder("xiaomi.mi_scale_v2");
    rx.decode(&mi_v2(0x20, 14000, 0));
    rx.decode(&mi_v2(0, 14100, 0));
    assert_eq!(rx.pending_weight_kg(), None);
    assert_eq!(rx.flush_pending(), None);
    assert_eq!(rx.decode(&mi_v2(0x80, 0, 0)), None);
    assert!(matches!(
        rx.decode(&mi_v2(0x22, 14200, 500)),
        Some(A::EmitMeasurement(_))
    ));
}

#[test]
fn short_and_unrelated_packets_do_not_publish() {
    for m in ModelRegistry::models()
        .iter()
        .filter(|m| m.link_mode == LinkMode::Broadcast)
    {
        let mut rx = m.create_decoder().unwrap();
        for n in 0..=32 {
            let mut d = adv(m.filter_spec().name.unwrap_or("MI SCALE2"), 0, &vec![0; n]);
            d.service_data.insert(uuid16(0x181d), vec![0; n]);
            d.service_data.insert(uuid16(0x181b), vec![0; n]);
            assert_eq!(rx.decode(&d), None);
        }
    }
}
