use anyhow::{Result, anyhow};
use blekit::{BleDevice, BleError, NotificationStream, WriteMode};
use openscale_protocol::{
    GattScaleSession, OperationError, ProtocolAction as A, ProtocolInput as I, TimerId,
};
use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::{Instant, timeout, timeout_at};

fn operation_error(error: BleError) -> OperationError {
    match error {
        BleError::Timeout => OperationError::Timeout,
        BleError::NotConnected => OperationError::NotConnected,
        BleError::DeviceNotFound | BleError::CharacteristicNotFound { .. } => {
            OperationError::NotFound
        }
        BleError::PermissionDenied => OperationError::PermissionDenied,
        BleError::Unsupported(_) => OperationError::Unsupported,
        _ => OperationError::Other,
    }
}

trait Link {
    async fn execute(&mut self, action: A) -> Result<Option<I>, BleError>;
    async fn next(&mut self) -> Option<I>;
}

struct BleLink<'a> {
    device: &'a mut BleDevice,
    stream: NotificationStream,
}

impl Link for BleLink<'_> {
    async fn execute(&mut self, action: A) -> Result<Option<I>, BleError> {
        match action {
            A::Subscribe {
                service,
                characteristic,
            } => self.device.subscribe(service, characteristic).await?,
            A::Write {
                service,
                characteristic,
                data,
                with_response,
            } => {
                let mode = if with_response {
                    WriteMode::WithResponse
                } else {
                    WriteMode::WithoutResponse
                };
                self.device
                    .write(service, characteristic, &data, mode)
                    .await?;
            }
            A::Read {
                service,
                characteristic,
            } => {
                let data = self.device.read(service, characteristic).await?;
                return Ok(Some(I::ReadResponse {
                    service,
                    characteristic,
                    data,
                }));
            }
            _ => return Err(BleError::Unsupported("unknown GATT action")),
        }
        Ok(None)
    }

    async fn next(&mut self) -> Option<I> {
        self.stream.next().await.map(|n| I::Notification {
            service: n.service,
            characteristic: n.characteristic,
            data: n.value,
        })
    }
}

pub async fn run(
    device: &mut BleDevice,
    session: &mut dyn GattScaleSession,
    emit: impl FnMut(A),
) -> Result<bool> {
    let stream = device.take_notifications()?;
    drive(&mut BleLink { device, stream }, session, emit).await
}

// True when the session requested disconnect, false on link loss or deadline.
async fn drive(
    link: &mut impl Link,
    session: &mut dyn GattScaleSession,
    mut emit: impl FnMut(A),
) -> Result<bool> {
    let now_unix_secs = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut inputs = VecDeque::from([I::Connected { now_unix_secs }]);
    let mut timers = BTreeMap::<TimerId, Instant>::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut failure = None;
    let mut done = false;
    loop {
        let input = if let Some(input) = inputs.pop_front() {
            input
        } else if done || failure.is_some() || Instant::now() >= deadline {
            I::Disconnected
        } else {
            let next = timers.iter().map(|(&id, &at)| (at, id)).min();
            let until = next.map_or(deadline, |(at, _)| at.min(deadline));
            let incoming = if Instant::now() >= until {
                None
            } else {
                timeout_at(until, link.next()).await.ok()
            };
            match (incoming, next) {
                (Some(Some(input)), _) => input,
                (None, Some((at, id))) if at < deadline => {
                    timers.remove(&id);
                    I::TimerFired(id)
                }
                _ => I::Disconnected,
            }
        };
        let terminal = matches!(input, I::Disconnected);
        for action in session.handle(input) {
            match action {
                A::Subscribe { .. } | A::Read { .. } | A::Write { .. } if !terminal => {
                    let result = timeout(Duration::from_secs(5), link.execute(action))
                        .await
                        .map_err(|_| OperationError::Timeout)
                        .and_then(|r| r.map_err(operation_error));
                    match result {
                        Ok(Some(input)) => inputs.push_back(input),
                        Ok(None) => {}
                        Err(e) => {
                            inputs.push_front(I::OperationFailed(e));
                            break;
                        }
                    }
                }
                A::SetTimer { id, delay_ms } => {
                    timers.insert(
                        id,
                        Instant::now()
                            .checked_add(Duration::from_millis(delay_ms))
                            .unwrap_or(deadline),
                    );
                }
                A::CancelTimer(id) => {
                    timers.remove(&id);
                }
                A::Disconnect => done = true,
                A::Fail(e) => {
                    failure.get_or_insert_with(|| anyhow!(e));
                }
                A::PersistState { .. } => {} // This host has no state store.
                A::EmitMeasurement(_)
                | A::EmitCachedMeasurement(_)
                | A::EmitLiveWeight { .. }
                | A::EmitDeviceTime { .. }
                | A::EmitDeviceInfo { .. }
                | A::EmitBattery { .. } => emit(action),
                _ => {
                    failure.get_or_insert_with(|| anyhow!("未支持的协议动作 {action:?}"));
                }
            }
        }
        if terminal {
            return failure.map_or(Ok(done), Err);
        }
        if done || failure.is_some() {
            inputs.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openscale_protocol::{Measurement, ProtocolError, uuid16};

    #[test]
    fn backend_timeout_reaches_session() {
        assert!(matches!(
            operation_error(BleError::Timeout),
            OperationError::Timeout
        ));
    }

    #[derive(Default)]
    struct Fake {
        calls: Vec<A>,
        fail: bool,
        pending: Option<I>,
    }
    impl Link for Fake {
        async fn execute(&mut self, a: A) -> Result<Option<I>, BleError> {
            self.calls.push(a.clone());
            if self.fail {
                return Err(BleError::PermissionDenied);
            }
            Ok(match a {
                A::Read {
                    service,
                    characteristic,
                } => Some(I::ReadResponse {
                    service,
                    characteristic,
                    data: vec![17],
                }),
                _ => None,
            })
        }
        async fn next(&mut self) -> Option<I> {
            self.pending.take()
        }
    }
    struct Script<F>(F);
    impl<F: FnMut(I) -> Vec<A>> GattScaleSession for Script<F> {
        fn handle(&mut self, i: I) -> Vec<A> {
            self.0(i)
        }
    }
    fn write(with_response: bool) -> A {
        A::Write {
            service: uuid16(1),
            characteristic: uuid16(2),
            data: vec![3],
            with_response,
        }
    }
    #[tokio::test]
    async fn timers_replace_cancel_and_fire_independently() {
        let mut fired = vec![];
        let mut s = Script(|i| match i {
            I::Connected { .. } => vec![
                A::CancelTimer(TimerId(9)),
                A::SetTimer {
                    id: TimerId(1),
                    delay_ms: 5000,
                },
                A::SetTimer {
                    id: TimerId(2),
                    delay_ms: 0,
                },
                A::SetTimer {
                    id: TimerId(3),
                    delay_ms: 0,
                },
                A::CancelTimer(TimerId(2)),
                A::CancelTimer(TimerId(2)),
                A::SetTimer {
                    id: TimerId(1),
                    delay_ms: 0,
                },
            ],
            I::TimerFired(id) => {
                fired.push(id.0);
                vec![]
            }
            I::Disconnected => vec![],
            _ => panic!(),
        });
        assert!(!drive(&mut Fake::default(), &mut s, |_| {}).await.unwrap());
        fired.sort_unstable();
        assert_eq!(fired, [1, 3]);
    }
    #[tokio::test]
    async fn read_then_write_and_flush_on_link_loss() {
        let mut link = Fake::default();
        let mut output = vec![];
        let mut s = Script(|i| match i {
            I::Connected { .. } => vec![A::Read {
                service: uuid16(1),
                characteristic: uuid16(2),
            }],
            I::ReadResponse { data, .. } if data == [17] => vec![write(true), write(false)],
            I::Disconnected => vec![
                A::EmitMeasurement(Measurement::default()),
                A::PersistState {
                    key: "test".into(),
                    value: "".into(),
                },
            ],
            _ => panic!(),
        });
        assert!(!drive(&mut link, &mut s, |a| output.push(a)).await.unwrap());
        assert_eq!(link.calls[1..], [write(true), write(false)]);
        assert_eq!(output, [A::EmitMeasurement(Measurement::default())]);
    }
    #[tokio::test]
    async fn abort_failed_batch_and_finalize_once() {
        let mut link = Fake {
            fail: true,
            ..Default::default()
        };
        let mut ends = 0;
        let mut output = vec![];
        let mut s = Script(|i| match i {
            I::Connected { .. } => vec![
                A::Subscribe {
                    service: uuid16(1),
                    characteristic: uuid16(2),
                },
                write(false),
            ],
            I::OperationFailed(e) => {
                assert_eq!(e, OperationError::PermissionDenied);
                vec![A::Fail(ProtocolError::OperationFailed(e)), A::Disconnect]
            }
            I::Disconnected => {
                ends += 1;
                vec![A::EmitMeasurement(Measurement::default())]
            }
            _ => panic!(),
        });
        assert!(drive(&mut link, &mut s, |a| output.push(a)).await.is_err());
        assert_eq!(ends, 1);
        assert_eq!(link.calls.len(), 1);
        assert_eq!(output.len(), 1);
    }

    #[tokio::test]
    async fn s3_flushes_pending_final_weight_when_notifications_end() {
        use openscale_protocol::{Date, Month, SessionContext, UserProfile, models::keep::s3};
        let mut link = Fake {
            pending: Some(I::Notification {
                service: s3::SERVICE,
                characteristic: s3::NOTIFY,
                data: vec![3, 0x53, 0x57, 0, 8, 0x29, 0x42, 0x7c, 0, 0, 1, 45, 107],
            }),
            ..Default::default()
        };
        let mut s = s3::KeepS3Session::new(SessionContext {
            user: UserProfile {
                height_cm: Some(168),
                birth_date: Some(Date::from_calendar_date(2000, Month::May, 20).unwrap()),
                ..Default::default()
            },
            random_bytes: vec![1; 12],
            ..Default::default()
        })
        .unwrap();
        let mut out = vec![];
        let done = drive(&mut link, &mut s, |a| out.push(a)).await.unwrap();
        assert!(!done);
        assert!(matches!(&out[..],[A::EmitMeasurement(m)] if m.weight_kg==85.1));
    }
}
