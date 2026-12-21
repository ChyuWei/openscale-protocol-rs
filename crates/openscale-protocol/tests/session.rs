// Test vectors ported from openScale KeepS3HandlerTest.kt (GPL-3.0-or-later).
use ProtocolAction as A;
use ProtocolInput as I;
use openscale_protocol::{
    models::keep::{codec, s3::*},
    *,
};
const ID: &str = "0123456789abcdef01234567";
const FINAL: [u8; 13] = [3, 0x53, 0x57, 0, 8, 0x29, 0x42, 0x7c, 0, 0, 1, 0x2d, 107];
fn ctx() -> SessionContext {
    SessionContext {
        user: UserProfile {
            height_cm: Some(168),
            age: Some(26),
            birth_date: Some(Date::from_calendar_date(2000, Month::May, 20).unwrap()),
            gender: Some(Gender::Male),
            athlete: None,
        },
        persisted_state: [(TOKEN_KEY.into(), ID.into())].into(),
        ..Default::default()
    }
}

#[test]
fn debug_omits_token_profile_and_entropy() {
    let mut context = ctx();
    context.random_bytes = vec![123; 12];
    let token = codec::Token::parse(ID).unwrap();
    assert_eq!(format!("{token:?}"), "Token { .. }");
    assert_eq!(
        format!("{context:?}"),
        "SessionContext { persisted_entries: 1, .. }"
    );
    let session = KeepS3Session::new(context).unwrap();
    assert_eq!(format!("{session:?}"), "KeepS3Session { state: Idle, .. }");
}

fn input(data: impl Into<Vec<u8>>) -> I {
    I::Notification {
        service: SERVICE,
        characteristic: NOTIFY,
        data: data.into(),
    }
}
fn response(op: u8, bytes: &[u8]) -> I {
    let mut data = vec![2, 0x53, op, 0, bytes.len() as u8, 0x80];
    data.extend_from_slice(bytes);
    input(data)
}
fn record() -> Vec<u8> {
    let mut f = vec![3, 0x53, 0x58, 0, 61];
    f.extend_from_slice(ID.repeat(2).as_bytes());
    f.extend_from_slice(&[
        0x42, 0x7c, 0x5e, 0x25, 0x5a, 0x26, 0x27, 0xda, 0xff, 0xb4, 0xff, 0xb4, 107,
    ]);
    f
}
fn connect() -> I {
    I::Connected {
        now_unix_secs: 0x12345678,
    }
}
fn active() -> KeepS3Session {
    let mut session = KeepS3Session::new(ctx()).unwrap();
    session.handle(connect());
    session
}
fn writes(a: &[A]) -> Vec<&[u8]> {
    a.iter()
        .filter_map(|x| {
            if let A::Write {
                service: SERVICE,
                characteristic: WRITE,
                data,
                with_response: true,
            } = x
            {
                Some(data.as_slice())
            } else {
                None
            }
        })
        .collect()
}
fn timer(a: &[A]) -> TimerId {
    a.iter()
        .find_map(|x| {
            if let A::SetTimer { id, .. } = x {
                Some(*id)
            } else {
                None
            }
        })
        .unwrap()
}
fn measurements(a: &[A]) -> Vec<&Measurement> {
    a.iter()
        .filter_map(|x| {
            if let A::EmitMeasurement(m) = x {
                Some(m)
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn registry_rejects_other_models_and_incompatible_gatt() {
    let mut d = DeviceInfo {
        services: vec![SERVICE],
        ..Default::default()
    };
    for name in ["Keep_SE", "Keep_S3_extra", "Other"] {
        d.name = Some(name.into());
        assert!(ModelRegistry::detect(&d).is_empty());
    }
    d.services.clear();
    d.name = Some("keep_s3".into());
    let found = ModelRegistry::detect(&d);
    assert_eq!(found.len(), 1);
    let desc = ModelRegistry::get(found[0].model_id).unwrap();
    assert_eq!(desc.filter_spec().optional_services, &[SERVICE]);
    let mut p = GattProfile::default();
    p.services.insert(
        SERVICE,
        vec![
            GattCharacteristic {
                uuid: NOTIFY,
                notify: true,
                ..Default::default()
            },
            GattCharacteristic {
                uuid: WRITE,
                write_without_response: true,
                ..Default::default()
            },
        ],
    );
    assert!(!desc.confirm_gatt(&p));
    p.services.get_mut(&SERVICE).unwrap()[1].write = true;
    assert!(desc.confirm_gatt(&p));
    assert!(desc.create_session(ctx()).is_ok());
}

#[test]
fn profile_and_token_requirements() {
    assert!(matches!(
        KeepS3Session::new(Default::default()),
        Err(ProtocolError::MissingProfileField("height_cm"))
    ));
    let mut c = ctx();
    c.persisted_state.clear();
    assert!(matches!(
        KeepS3Session::new(c.clone()),
        Err(ProtocolError::InsufficientEntropy)
    ));
    c.random_bytes = (0..12).collect();
    let mut session = KeepS3Session::new(c).unwrap();
    let actions = session.handle(connect());
    assert_eq!(
        actions[0],
        A::PersistState {
            key: TOKEN_KEY.into(),
            value: "000102030405060708090a0b".into()
        }
    );
    // A host without storage skips the cache update and still negotiates.
    let [
        A::Subscribe { .. },
        A::Write { data, .. },
        A::SetTimer { .. },
    ] = &actions[1..]
    else {
        panic!("missing handshake: {actions:?}");
    };
    assert_eq!(data[2], 0x38);
    let next = session.handle(response(0x38, &[]));
    assert_eq!(writes(&next)[0][2], 0x0a);
    assert!(session.handle(connect()).is_empty());
    assert!(codec::Token::parse("💡").is_none());
    assert!(codec::PreviousRecord::parse("0:17000:300").is_none());
    assert!(codec::request(0, &[0; 256]).is_none());
}

#[test]
fn ordered_handshake_matches_capture() {
    let mut c = ctx();
    c.persisted_state
        .insert(PREVIOUS_KEY.into(), "305419896:17020:301".into());
    let mut session = DESCRIPTOR.create_session(c).unwrap();
    let mut actions = session.handle(connect());
    assert_eq!(
        actions[0],
        A::Subscribe {
            service: SERVICE,
            characteristic: NOTIFY
        }
    );
    assert!(session.handle(response(0x22, &[])).is_empty());
    for op in [0x38, 0x0a, 1, 5, 0xe7, 0xf5, 0xf5, 3, 0x20, 0x32, 0x36] {
        let frames = writes(&actions);
        assert_eq!(frames.len(), 1);
        let f = frames[0];
        assert_eq!(f[..4], [1, 0x53, op, 0]);
        assert_eq!(f.len(), 5 + f[4] as usize);
        match op {
            1 => assert_eq!(f[5..], [1, 2, 3, 4]),
            5 => assert_eq!(f[5..], [0]),
            0x32 | 0x36 => {
                assert_eq!(&f[5..53], ID.repeat(2).as_bytes());
                if op == 0x32 {
                    assert_eq!(
                        f[53..],
                        [
                            0x42, 0x7c, 0x12, 0x34, 0x56, 0x78, 1, 45, 0, 0, 168, 7, 208, 5, 20
                        ]
                    );
                } else {
                    assert_eq!(f[53..], [0, 1]);
                }
            }
            _ => assert_eq!(f.len(), 5),
        }
        let old = timer(&actions);
        actions = session.handle(response(
            op,
            match op {
                0xa => &[1, 2, 3, 4],
                3 => &[95],
                _ => &[],
            },
        ));
        assert!(actions.contains(&A::CancelTimer(old)));
        if op == 3 {
            assert!(actions.contains(&A::EmitBattery { percent: 95 }));
        }
        assert!(session.handle(I::TimerFired(old)).is_empty());
    }
    assert!(writes(&actions).is_empty());
    assert!(session.handle(response(0x36, &[])).is_empty());
}

#[test]
fn fallback_clock_and_handshake_failure() {
    let mut s = active();
    s.handle(response(0x38, &[]));
    let a = s.handle(response(10, &[]));
    assert_eq!(writes(&a)[0][5..], [0x12, 0x34, 0x56, 0x78]);
    let failed = s.handle(I::TimerFired(timer(&a)));
    assert!(failed.ends_with(&[A::Fail(ProtocolError::HandshakeTimeout), A::Disconnect]));
    assert!(s.handle(connect()).is_empty());
    assert!(
        active()
            .handle(input([2, 0x53, 0x38, 0, 0, 1]))
            .contains(&A::Fail(ProtocolError::HandshakeFailed))
    );
}

#[test]
fn final_record_ack_stop_and_disconnect_once() {
    let mut s = active();
    let mut live = FINAL;
    live[5] = 1;
    let progress = s.handle(input(live));
    assert_eq!(writes(&progress)[0], [4, 0x53, 0x57, 0, 0, 0x80]);
    assert!(progress.contains(&A::EmitLiveWeight { weight_kg: 85.1 }));
    let a = s.handle(input(FINAL));
    let wait = timer(&a);
    assert!(a.contains(&A::SetTimer {
        id: wait,
        delay_ms: 2000
    }));
    assert_eq!(s.handle(input(FINAL)).len(), 1);
    let actions = s.handle(input(record()));
    assert_eq!(actions[0], A::CancelTimer(wait));
    let A::EmitMeasurement(m) = &actions[1] else {
        panic!()
    };
    assert_eq!(m.weight_kg, 85.1);
    assert_eq!(m.heart_rate_bpm, Some(107));
    assert_eq!(
        m.bioimpedance
            .iter()
            .map(|r| r.impedance_ohm)
            .collect::<Vec<_>>(),
        [506., 478., 301.]
    );
    assert_eq!(m.bioimpedance[0].phase_angle_deg, Some(7.6));
    assert_eq!(m.composition.as_ref().unwrap().body_fat_percent, Some(29.5));
    assert_eq!(
        actions[2],
        A::PersistState {
            key: PREVIOUS_KEY.into(),
            value: "305419896:17020:301".into()
        }
    );
    let frames = writes(&actions);
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0], [4, 0x53, 0x58, 0, 0, 0x80]);
    assert_eq!(frames[1], frames[2]);
    assert_eq!(frames[1][53..], [0, 0]);
    assert_eq!(s.handle(input(record())).len(), 1);
    assert!(s.handle(I::TimerFired(wait)).is_empty());
    assert!(actions.contains(&A::SetTimer {
        id: timer(&actions),
        delay_ms: 6000
    }));
    assert_eq!(s.handle(I::TimerFired(timer(&actions))), [A::Disconnect]);
    assert!(s.handle(I::Disconnected).is_empty());
}

#[test]
fn fallback_only_once_on_timeout_disconnect_or_ack_error() {
    for i in 0..3 {
        let mut s = active();
        let wait = timer(&s.handle(input(FINAL)));
        let a = s.handle(
            [
                I::TimerFired(wait),
                I::Disconnected,
                I::OperationFailed(OperationError::Timeout),
            ][i]
                .clone(),
        );
        let m = measurements(&a);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].weight_kg, 85.1);
        assert!(m[0].composition.is_none());
        assert!(measurements(&s.handle(input(record()))).is_empty());
        assert!(s.handle(I::Disconnected).is_empty());
    }
}

#[test]
fn record_without_final_event_and_missing_gender() {
    let mut c = ctx();
    c.user.gender = None;
    let mut s = KeepS3Session::new(c).unwrap();
    s.handle(connect());
    let mut f = record();
    f[53..].copy_from_slice(&[
        0x42, 0x68, 0x82, 0x27, 0xe5, 0x6c, 0x66, 0xac, 0xff, 0xb3, 0xff, 0xb3, 97,
    ]);
    let a = s.handle(input(f));
    let m = measurements(&a)[0];
    assert_eq!(m.weight_kg, 85.0);
    assert_eq!(m.bioimpedance[0].impedance_ohm, 502.);
    assert_eq!(m.bioimpedance[1].impedance_ohm, 475.);
    assert!(m.composition.is_none());
    let failed = s.handle(I::OperationFailed(OperationError::NotConnected));
    assert!(measurements(&failed).is_empty());
    assert!(failed.contains(&A::Disconnect));
}

#[test]
fn truncated_and_foreign_frames_do_not_publish_or_advance() {
    let mut s = active();
    for f in [record(), FINAL.to_vec(), vec![2, 0x53, 0x38, 0, 0, 0x80]] {
        for n in 0..f.len() {
            let a = s.handle(input(&f[..n]));
            assert!(
                a.iter()
                    .all(|x| matches!(x,A::Write{data,..} if data[0]==4))
            );
        }
        assert!(
            s.handle(I::Notification {
                service: SERVICE,
                characteristic: WRITE,
                data: f
            })
            .is_empty()
        );
    }
    assert!(codec::decode_encoded_impedance([255; 3]).is_none());
    assert_eq!(writes(&s.handle(response(0x38, &[])))[0][2], 10);
}

#[test]
fn reconnect_restores_token_and_raw_device_impedance() {
    let mut first = active();
    first.handle(input(FINAL));
    let mut c = ctx();
    for a in first.handle(input(record())) {
        if let A::PersistState { key, value } = a {
            c.persisted_state.insert(key, value);
        }
    }
    let mut second = KeepS3Session::new(c).unwrap();
    let start = second.handle(connect());
    assert!(matches!(start[0], A::Subscribe { .. }));
    for op in [0x38, 0x0a, 1, 5, 0xe7, 0xf5, 0xf5, 3] {
        second.handle(response(op, &[]));
    }
    let a = second.handle(response(0x20, &[]));
    let f = writes(&a)[0];
    assert_eq!(&f[5..53], ID.repeat(2).as_bytes());
    assert_eq!(&f[53..61], &[0x42, 0x7c, 0x12, 0x34, 0x56, 0x78, 1, 45]);
}
