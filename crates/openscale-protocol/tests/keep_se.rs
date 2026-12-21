use ProtocolAction as A;
use ProtocolInput as I;
use openscale_protocol::{models::keep::se, *};

fn device() -> DeviceInfo {
    DeviceInfo {
        name: Some("Keep_SE_01".into()),
        services: vec![uuid16(0xff)],
        manufacturer_data: [(
            0x1808,
            vec![
                0, 0, 0, 0, 0, 0, 0x65, 0, 0, 1, 0x32, 0xc8, 0, 0, 0, 0, 0, 0,
            ],
        )]
        .into(),
        ..Default::default()
    }
}

#[test]
fn advertisement_is_a_single_sample() {
    let mut d = device();
    assert_eq!(ModelRegistry::detect(&d)[0].model_id, se::ID);
    let m = se::advertised_sample(&d).unwrap();
    assert_eq!(m.weight_kg, 65.);
    assert_eq!(m.device_time, 0x65000001);
    d.name = Some("Keep_S3".into());
    assert!(se::advertised_sample(&d).is_none());
    d.name = Some("Keep_SE_01".into());
    d.manufacturer_data.get_mut(&0x1808).unwrap().pop();
    assert!(se::advertised_sample(&d).is_none());
}

#[test]
fn live_weight_during_queries() {
    let desc = ModelRegistry::get(se::ID).unwrap();
    let mut session = desc.create_session(Default::default()).unwrap();
    let service = uuid16(0xff);
    let characteristic = uuid16(0xff01);
    let actions = session.handle(I::Connected { now_unix_secs: 0 });
    assert_eq!(
        actions[0],
        A::Subscribe {
            service,
            characteristic
        }
    );
    query(&actions, 0x0a);
    let mut data = vec![
        3, 0x53, 0x56, 0, 14, 0x65, 0, 0, 1, 0x32, 0xc8, 0, 0, 0, 0, 0, 0, 0, 2,
    ];
    for n in 0..data.len() {
        assert!(se::parse_event(&data[..n]).is_none());
    }
    let frame = I::Notification {
        service,
        characteristic,
        data: data.clone(),
    };
    assert_eq!(
        session.handle(frame.clone()),
        [A::EmitLiveWeight { weight_kg: 65. }, ack()]
    );
    data[2] = 0x57;
    assert!(se::parse_event(&data).is_none());
    session.handle(I::Disconnected);
    assert!(session.handle(frame).is_empty());
}

fn query(actions: &[A], op: u8) {
    assert!(actions.contains(&A::Write {
        service: uuid16(0xff),
        characteristic: uuid16(0xff02),
        data: vec![1, 0x53, op, 0, 0],
        with_response: false
    }));
    assert!(actions.contains(&A::SetTimer {
        id: TimerId(op.into()),
        delay_ms: 3000
    }));
}
fn notify(data: &[u8]) -> I {
    I::Notification {
        service: uuid16(0xff),
        characteristic: uuid16(0xff01),
        data: data.to_vec(),
    }
}
#[test]
fn info_matches_cached_sample_and_assembles_fragments() {
    let mut s = se::info_session();
    query(&s.handle(I::Connected { now_unix_secs: 0 }), 10);
    let a = s.handle(notify(&[2, 83, 10, 0, 4, 128, 0x65, 0, 0, 2]));
    assert!(a.contains(&A::EmitDeviceTime {
        unix_secs: 0x65000002
    }));
    query(&a, 3);
    assert!(s.handle(I::TimerFired(TimerId(10))).is_empty());
    let a = s.handle(notify(&[2, 83, 3, 0, 1, 128, 20]));
    assert!(a.contains(&A::EmitBattery { percent: 20 }));
    query(&a, 32);
    let mut reply = vec![2, 83, 32, 0, 12, 128];
    reply.extend_from_slice(&device().manufacturer_data[&0x1808][6..]);
    let a = s.handle(notify(&reply));
    assert!(a.contains(&A::EmitCachedMeasurement(Measurement {
        weight_kg: 65.,
        timestamp_unix_secs: Some(0x65000001),
        ..Default::default()
    })));
    query(&a, 0xe7);
    let start = [2, b'K', 0xe7, 0, 6, 128, b'a', b';'];
    let end = [2, b'P', 2, b';', 0];
    assert!(s.handle(notify(&start)).is_empty());
    assert!(s.handle(notify(&end)).is_empty());
    assert!(s.handle(notify(&start)).is_empty());
    assert!(s.handle(notify(&[2, b'E', 1, b'b', b'c'])).is_empty());
    assert_eq!(
        s.handle(notify(&end)),
        [
            A::CancelTimer(TimerId(231)),
            A::EmitDeviceInfo {
                fields: vec!["a".into(), "bc".into()]
            },
            A::Disconnect
        ]
    );
    assert!(s.handle(notify(&reply)).is_empty());
}

#[test]
fn optional_queries_advance_after_rejection_invalid_data_or_timeout() {
    let mut s = se::info_session();
    s.handle(I::Connected { now_unix_secs: 0 });
    query(&s.handle(notify(&[2, 83, 10, 0, 0, 1])), 3);
    let a = s.handle(notify(&[2, 83, 3, 0, 1, 128, 101]));
    assert!(!a.iter().any(|a| matches!(a, A::EmitBattery { .. })));
    query(&a, 32);
    query(&s.handle(I::TimerFired(TimerId(32))), 231);
    assert_eq!(s.handle(I::TimerFired(TimerId(231))), [A::Disconnect]);
}

#[test]
fn live_session_keeps_listening_after_all_queries_time_out() {
    let mut s = se::DESCRIPTOR.create_session(Default::default()).unwrap();
    s.handle(I::Connected { now_unix_secs: 0 });
    for op in [10, 3, 32, 231] {
        assert!(
            !s.handle(I::TimerFired(TimerId(op)))
                .contains(&A::Disconnect)
        );
    }
    assert_eq!(
        s.handle(notify(&[
            3, 83, 86, 0, 14, 0x65, 0, 0, 1, 0x32, 0xc8, 0, 0, 0, 0, 0, 0, 0, 0
        ])),
        [A::EmitLiveWeight { weight_kg: 65. }, ack()]
    );
    assert!(
        s.handle(I::OperationFailed(OperationError::NotConnected))
            .contains(&A::Disconnect)
    );
}

#[test]
fn settings_match_se_wire_format() {
    for (setting, op, bytes) in [
        (se::Setting::Clock(0x65432101), 1, vec![0x65, 0x43, 0x21, 1]),
        (se::Setting::Kilograms, 5, vec![0]),
        (se::Setting::Jin, 5, vec![1]),
        (se::Setting::Pounds, 5, vec![2]),
    ] {
        let mut frame = vec![1, 83, op, 0, bytes.len() as u8];
        frame.extend(bytes);
        assert_eq!(
            setting.write(),
            A::Write {
                service: uuid16(255),
                characteristic: uuid16(0xff02),
                data: frame,
                with_response: false
            }
        );
        assert_eq!(setting.accepted(&[2, 83, op, 0, 0, 128]), Some(true));
        assert_eq!(setting.accepted(&[2, 83, op, 0, 0, 1]), Some(false));
        assert_eq!(setting.accepted(&[2, 83, 3, 0, 0, 128]), None);
        assert_eq!(setting.accepted(&[2, 83, op, 0, 1, 128]), None);
    }
}

fn stored(time: u8, lo: u8) -> I {
    notify(&[
        2, 83, 32, 0, 12, 128, 0x65, 0, 0, time, 0x32, lo, 0, 0, 0, 0, 0, 0,
    ])
}
fn live() -> I {
    notify(&[
        3, 83, 86, 0, 14, 0x65, 0, 0, 2, 0x32, 0xc8, 0, 0, 0, 0, 0, 0, 0, 0,
    ])
}
fn listening() -> Box<dyn GattScaleSession> {
    let mut s = se::DESCRIPTOR.create_session(Default::default()).unwrap();
    s.handle(I::Connected { now_unix_secs: 0 });
    s.handle(I::TimerFired(TimerId(10)));
    s.handle(I::TimerFired(TimerId(3)));
    s.handle(stored(1, 0xc8));
    s.handle(I::TimerFired(TimerId(231)));
    s
}
fn timer(a: &[A]) -> TimerId {
    let Some(A::SetTimer { id, .. }) = a.iter().find(|a| matches!(a, A::SetTimer { .. })) else {
        panic!("missing timer {a:?}")
    };
    *id
}
#[test]
fn only_a_new_matching_stored_record_confirms_the_weight_once() {
    let mut s = listening();
    for reply in [stored(1, 0xc8), stored(2, 0xaa), stored(2, 0xc8)] {
        let a = s.handle(live());
        assert_eq!(a[0], A::EmitLiveWeight { weight_kg: 65.0 });
        let read = s.handle(I::TimerFired(timer(&a)));
        assert!(matches!(&read[0],A::Write{data,..} if data==&[1,83,32,0,0]));
        let result = s.handle(reply.clone());
        if reply == stored(2, 0xc8) {
            assert!(
                matches!(&result[..],[A::CancelTimer(_),A::EmitMeasurement(m),A::Disconnect] if m.weight_kg==65.0 && m.timestamp_unix_secs==Some(0x65000002))
            );
        } else {
            assert!(matches!(&result[..], [A::CancelTimer(_)]));
        }
    }
    assert!(s.handle(stored(2, 0xc8)).is_empty());
    assert!(s.handle(live()).is_empty());
}
#[test]
fn live_notification_during_query_gets_another_check_after_timeout() {
    let mut s = listening();
    let id = timer(&s.handle(live()));
    let deadline = timer(&s.handle(I::TimerFired(id)));
    assert_eq!(
        s.handle(live()),
        [A::EmitLiveWeight { weight_kg: 65. }, ack()]
    );
    assert_eq!(timer(&s.handle(I::TimerFired(deadline))), id);
    assert!(s.handle(stored(2, 0xc8)).is_empty());
    assert!(s.handle(I::Disconnected).is_empty());
}

fn ack() -> A {
    A::Write {
        service: uuid16(255),
        characteristic: uuid16(0xff02),
        with_response: false,
        data: vec![4, 83, 0x56, 0, 0, 128],
    }
}

// Synthetic 85.1 kg record with the two encoded bands from the Keep test vectors.
const ROW: [u8; 12] = [
    0x65, 0, 0, 1, 0x42, 0x7c, 0x5e, 0x25, 0x5a, 0x26, 0x27, 0xda,
];

fn user() -> UserProfile {
    UserProfile {
        gender: Some(Gender::Male),
        height_cm: Some(168),
        age: Some(26),
        ..Default::default()
    }
}

fn event(unit: u8, stable: u8) -> Vec<u8> {
    let mut frame = vec![3, 83, 86, 0, 14];
    frame.extend(ROW);
    frame.extend([unit, stable]);
    frame
}

#[test]
fn event_fields_and_advertisement_agree_with_history() {
    let mut d = device();
    d.manufacturer_data.get_mut(&0x1808).unwrap()[6..].copy_from_slice(&ROW);
    let record = se::advertised_record(&d).unwrap();
    assert_eq!(se::parse_history(&ROW), Some(vec![record]));
    for (raw, expected) in [
        (0, se::Unit::Kilograms),
        (1, se::Unit::Jin),
        (2, se::Unit::Pounds),
        (3, se::Unit::Unknown(3)),
    ] {
        let e = se::WeightEvent::parse(&event(raw, 2)).unwrap();
        assert_eq!(e.unit, expected);
        assert_eq!(e.record, record);
        assert_eq!(e.stability, se::Stability::Unstable);
    }
    let m = record.measurement(&user());
    assert_eq!(m.weight_kg, 85.1);
    assert_eq!(m.bioimpedance.len(), 2);
    assert_eq!(m.bioimpedance[0].frequency_khz, Some(50));
    assert_eq!(m.bioimpedance[1].frequency_khz, Some(100));
    assert_eq!(m.bioimpedance[0].impedance_ohm, 506.);
    assert_eq!(m.bioimpedance[1].impedance_ohm, 478.);
    assert_eq!(m.heart_rate_bpm, None);
    assert!(m.bioimpedance.iter().all(|z| z.phase_angle_deg.is_none()));
    assert_eq!(m.composition.unwrap().body_fat_percent, Some(29.5));
    assert!(
        record
            .measurement(&Default::default())
            .composition
            .is_none()
    );
}

#[test]
fn missing_band_preserves_weight_without_faking_composition() {
    let mut row = ROW;
    row[9..].fill(0);
    let m = se::Record::parse(&row).unwrap().measurement(&user());
    assert!(m.composition.is_none());
    assert_eq!(m.bioimpedance.len(), 1);
    assert_eq!(m.weight_kg, 85.1);
    row[6..].fill(0);
    let m = se::Record::parse(&row).unwrap().measurement(&user());
    assert!(m.bioimpedance.is_empty());
    assert!(m.composition.is_none());
}

#[test]
fn stable_push_publishes_before_ack_and_disconnect_even_during_initialization() {
    let mut s = se::DESCRIPTOR
        .create_session(SessionContext {
            user: user(),
            ..Default::default()
        })
        .unwrap();
    let first = timer(&s.handle(I::Connected { now_unix_secs: 0 }));
    let e = event(0, 1);
    assert_eq!(
        se::WeightEvent::parse(&e).unwrap().stability,
        se::Stability::Stable
    );
    let m = se::Record::parse(&ROW).unwrap().measurement(&user());
    assert_eq!(
        s.handle(notify(&e)),
        [
            A::CancelTimer(first),
            A::EmitMeasurement(m),
            ack(),
            A::Disconnect
        ]
    );
    assert!(s.handle(notify(&e)).is_empty());
    assert!(s.handle(I::Disconnected).is_empty());
}

#[test]
fn unstable_never_finishes_and_cancels_legacy_confirmation() {
    let mut s = listening();
    let id = timer(&s.handle(live()));
    assert_eq!(
        s.handle(notify(&event(2, 2))),
        [
            A::EmitLiveWeight { weight_kg: 85.1 },
            A::CancelTimer(id),
            ack()
        ]
    );
    assert!(s.handle(I::TimerFired(id)).is_empty());
    assert!(s.handle(stored(2, 0xc8)).is_empty());
}

#[test]
fn fragmented_history_uses_16_bit_size_preserves_order_and_skips_empty_slots() {
    let mut s = se::history_session(user());
    let a = s.handle(I::Connected { now_unix_secs: 0 });
    query(&a, 0x20);
    let mut bytes = Vec::new();
    for i in 1..=23 {
        let mut row = ROW;
        row[3] = i;
        bytes.extend(row);
    }
    bytes.extend([0; 12]);
    let mut first = vec![2, b'K', 32, 1, 32, 128];
    first.extend(&bytes[..14]);
    let refresh = [A::SetTimer {
        id: TimerId(32),
        delay_ms: 3000,
    }];
    assert_eq!(s.handle(notify(&first)), refresh);
    let mut result = vec![];
    for (i, chunk) in bytes[14..].chunks(17).enumerate() {
        let mut frame = vec![
            2,
            if 14 + (i + 1) * 17 >= bytes.len() {
                b'P'
            } else {
                b'E'
            },
            i as u8 + 1,
        ];
        frame.extend(chunk);
        let a = s.handle(notify(&frame));
        if frame[1] == b'E' {
            assert_eq!(a, refresh);
        } else {
            result.extend(a);
        }
    }
    assert_eq!(result.len(), 25);
    assert_eq!(result[0], A::CancelTimer(TimerId(32)));
    for (i, action) in result.iter().enumerate().take(24).skip(1) {
        let A::EmitCachedMeasurement(m) = action else {
            panic!()
        };
        assert_eq!(m.timestamp_unix_secs, Some(0x65000000 + i as u64));
        assert_eq!(m.composition.as_ref().unwrap().body_fat_percent, Some(29.5));
    }
    assert_eq!(result.last(), Some(&A::Disconnect));
}

#[test]
fn history_distinguishes_empty_rejected_timeout_and_truncation() {
    assert!(se::parse_history(&ROW[..11]).is_none());
    for (input, expected) in [
        (notify(&[2, 83, 32, 0, 0, 128]), None),
        (
            notify(&[2, 83, 32, 0, 0, 1]),
            Some(OperationError::Unsupported),
        ),
        (
            notify(&[2, 83, 32, 0, 1, 128, 1]),
            Some(OperationError::Other),
        ),
        (I::TimerFired(TimerId(32)), Some(OperationError::Timeout)),
    ] {
        let mut s = se::history_session(Default::default());
        s.handle(I::Connected { now_unix_secs: 0 });
        let a = s.handle(input);
        assert_eq!(a.last(), Some(&A::Disconnect));
        assert_eq!(
            a.iter().find_map(|a| match a {
                A::Fail(ProtocolError::OperationFailed(e)) => Some(*e),
                _ => None,
            }),
            expected
        );
        assert!(
            !a.iter()
                .any(|a| matches!(a, A::Write { .. } | A::EmitCachedMeasurement(_)))
        );
    }
}

#[test]
fn info_trailer_is_binary_and_battery_push_does_not_advance_query() {
    let d = se::DeviceDetails::parse(b"SN;1.1.4;1.0;112233445566;\xff").unwrap();
    assert_eq!(d.flags, 255);
    assert_eq!(d.firmware, "1.1.4");
    assert_eq!(d.hardware, "1.0");
    let mut s = se::info_session();
    s.handle(I::Connected { now_unix_secs: 0 });
    assert!(
        matches!(s.handle(notify(&[3,83,83,0,1,0])).as_slice(),[A::EmitBattery{percent:0},A::Write{data,..}] if data==&[4,83,83,0,0,128])
    );
    query(&s.handle(I::TimerFired(TimerId(10))), 3);
}

#[test]
fn rejected_fragment_sequence_cannot_publish_a_partial_history() {
    let mut s = se::history_session(user());
    s.handle(I::Connected { now_unix_secs: 0 });
    let mut start = vec![2, b'K', 32, 0, 24, 128];
    start.extend(ROW);
    assert_eq!(timer(&s.handle(notify(&start))), TimerId(32));
    let mut end = vec![2, b'P', 2];
    end.extend(ROW);
    assert!(s.handle(notify(&end)).is_empty());
    end[2] = 1;
    assert!(s.handle(notify(&end)).is_empty());
    s.handle(notify(&start));
    assert_eq!(
        s.handle(notify(&end))
            .iter()
            .filter(|a| matches!(a, A::EmitCachedMeasurement(_)))
            .count(),
        2
    );
}

#[test]
fn history_mode_never_starts_a_weighing_or_uploads_a_profile() {
    let mut s = se::history_session(user());
    assert_eq!(
        s.handle(I::Connected { now_unix_secs: 0 }),
        [
            A::Subscribe {
                service: uuid16(255),
                characteristic: uuid16(0xff01)
            },
            A::Write {
                service: uuid16(255),
                characteristic: uuid16(0xff02),
                data: vec![1, 83, 32, 0, 0],
                with_response: false
            },
            A::SetTimer {
                id: TimerId(32),
                delay_ms: 3000
            }
        ]
    );
    assert_eq!(s.handle(notify(&event(0, 1))), [ack()]);
    assert!(matches!(
        s.handle(stored(1, 0xc8)).as_slice(),
        [
            A::CancelTimer(_),
            A::EmitCachedMeasurement(_),
            A::Disconnect
        ]
    ));
}

#[test]
fn first_weighing_can_be_confirmed_after_successful_empty_history_only() {
    for (status, empty) in [(128, true), (1, false)] {
        let mut s = se::DESCRIPTOR.create_session(Default::default()).unwrap();
        s.handle(I::Connected { now_unix_secs: 0 });
        s.handle(I::TimerFired(TimerId(10)));
        s.handle(I::TimerFired(TimerId(3)));
        s.handle(notify(&[2, 83, 32, 0, 0, status]));
        s.handle(I::TimerFired(TimerId(231)));
        let a = s.handle(live());
        if empty {
            let query = s.handle(I::TimerFired(timer(&a)));
            assert!(matches!(&query[0],A::Write{data,..} if data==&[1,83,32,0,0]));
            assert!(
                matches!(s.handle(stored(2,0xc8)).as_slice(), [A::CancelTimer(_),A::EmitMeasurement(m),A::Disconnect] if m.weight_kg==65.)
            );
        } else {
            assert!(!a.iter().any(|a| matches!(a, A::SetTimer { .. })));
        }
    }
}
