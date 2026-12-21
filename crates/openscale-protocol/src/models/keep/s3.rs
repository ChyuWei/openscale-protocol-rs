// SPDX-License-Identifier: GPL-3.0-or-later
// Adapted from KeepS3Handler.kt, Copyright (C) 2026 openScale contributors.
use super::codec::{self, Event, FinalRecord, PreviousRecord, Token};
use crate::{
    BioimpedanceReading, DeviceFilterSpec, GattScaleSession, LinkMode, MatchConfidence,
    Measurement, ModelDescriptor, ProtocolAction as Action, ProtocolError as Error,
    ProtocolInput as Input, SessionContext, TimerId, UserProfile, Uuid, bia, uuid16,
};

pub const SERVICE: Uuid = uuid16(0x00ff);
pub const NOTIFY: Uuid = uuid16(0xff01);
pub const WRITE: Uuid = uuid16(0xff02);
pub const TOKEN_KEY: &str = "id24";
pub const PREVIOUS_KEY: &str = "last_device_impedance";

pub const DESCRIPTOR: ModelDescriptor = ModelDescriptor {
    model_id: "keep.s3",
    display_name: "Keep S3",
    link_mode: LinkMode::Gatt,
    required_profile_fields: &["height_cm", "birth_date"],
    filter: DeviceFilterSpec {
        name: Some("Keep_S3"),
        name_prefix: None,
        advertised_services: &[],
        optional_services: &[SERVICE],
    },
    detect: |device| {
        device
            .name
            .as_deref()?
            .eq_ignore_ascii_case("Keep_S3")
            .then_some(MatchConfidence::Exact)
    },
    driver: crate::registry::Driver::Gatt {
        confirm: |profile| {
            profile.services.get(&SERVICE).is_some_and(|chars| {
                chars.iter().any(|ch| ch.uuid == NOTIFY && ch.notify)
                    && chars.iter().any(|ch| ch.uuid == WRITE && ch.write)
            })
        },
        factory: |context| Ok(Box::new(KeepS3Session::new(context)?)),
    },
};

const SET_TIME: u8 = 0x01;
const BATTERY: u8 = 0x03;
const UNIT: u8 = 0x05;
const PROFILE: u8 = 0x32;
const CONTROL: u8 = 0x36;
// The two consecutive 0xf5 exchanges are intentional.
const INIT: [u8; 11] = [
    0x38, 0x0a, SET_TIME, UNIT, 0xe7, 0xf5, 0xf5, BATTERY, 0x20, PROFILE, CONTROL,
];
const WAIT_RECORD: TimerId = TimerId(1);
const DISCONNECT: TimerId = TimerId(2);
fn init_timer(step: usize) -> TimerId {
    TimerId(10 + step as u32)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Init(usize),
    Measuring,
    Draining,
    Ended,
}

pub struct KeepS3Session {
    state: State,
    user: UserProfile,
    token: Token,
    store_token: bool,
    profile: [u8; 63],
    connected_at: u32,
    pending: Option<Event>,
    latest_impedance: u16,
}

impl std::fmt::Debug for KeepS3Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeepS3Session")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

fn write(data: Vec<u8>) -> Action {
    Action::Write {
        service: SERVICE,
        characteristic: WRITE,
        data,
        with_response: true,
    }
}
fn command(op: u8, bytes: &[u8]) -> Action {
    write(codec::request(op, bytes).expect("S3 commands use at most 63 payload bytes"))
}

impl KeepS3Session {
    pub fn new(context: SessionContext) -> Result<Self, Error> {
        let SessionContext {
            user,
            random_bytes,
            persisted_state,
        } = context;
        let height = user
            .height_cm
            .ok_or(Error::MissingProfileField("height_cm"))?;
        let birth = user
            .birth_date
            .ok_or(Error::MissingProfileField("birth_date"))?;
        if !(1..=255).contains(&height) {
            return Err(Error::InvalidProfileField("height_cm"));
        }
        if birth.year() < 1 {
            return Err(Error::InvalidProfileField("birth_date"));
        }
        let stored = persisted_state.get(TOKEN_KEY).map(String::as_str);
        let token = stored
            .and_then(Token::parse)
            .or_else(|| Token::generate(&random_bytes))
            .ok_or(Error::InsufficientEntropy)?;
        let previous = persisted_state
            .get(PREVIOUS_KEY)
            .and_then(|s| PreviousRecord::parse(s));
        let profile = codec::build_profile_payload(&token, previous, height as u8, birth);
        Ok(Self {
            state: State::Idle,
            user,
            store_token: stored != Some(token.as_str()),
            token,
            profile,
            connected_at: 0,
            pending: None,
            latest_impedance: 0,
        })
    }

    fn start_step(&mut self, index: usize, reply: &[u8], out: &mut Vec<Action>) {
        let Some(&op) = INIT.get(index) else {
            self.state = State::Measuring;
            return;
        };
        self.state = State::Init(index);
        out.push(match op {
            SET_TIME if reply.len() == 4 => command(op, reply),
            SET_TIME => command(op, &self.connected_at.to_be_bytes()),
            UNIT => command(op, &[0]),
            PROFILE => command(op, &self.profile),
            CONTROL => command(op, &codec::control(&self.token, true)),
            _ => command(op, &[]),
        });
        out.push(Action::SetTimer {
            id: init_timer(index),
            delay_ms: 5000,
        });
    }

    fn reply(&mut self, frame: &[u8], out: &mut Vec<Action>) {
        let State::Init(index) = self.state else {
            return;
        };
        let Some((opcode, status, data)) = codec::response(frame) else {
            return;
        };
        if opcode != INIT[index] {
            return;
        }
        if status != codec::OK {
            self.fail(Error::HandshakeFailed, out);
            return;
        }
        out.push(Action::CancelTimer(init_timer(index)));
        if opcode == BATTERY
            && let &[percent @ 0..=100] = data
        {
            out.push(Action::EmitBattery { percent });
        }
        self.start_step(index + 1, data, out);
    }

    fn event(&mut self, frame: &[u8], out: &mut Vec<Action>) {
        let [
            3,
            codec::MAGIC,
            op @ (codec::EVENT | codec::RECORD),
            0,
            _,
            ..,
        ] = frame
        else {
            return;
        };
        // The reference acknowledges recognized event envelopes, even if their
        // payload is truncated. Invalid bytes must not mutate measurement state.
        let ack = write(codec::ack(*op));
        if self.state == State::Draining {
            out.push(ack);
            return;
        }
        if let Some(record) = codec::parse_final_record(frame)
            && (record.weight_raw > 0 || self.pending.is_some())
        {
            self.end_init(out);
            if self.pending.is_some() {
                out.push(Action::CancelTimer(WAIT_RECORD));
            }
            self.publish(Some(record), out);
            out.push(ack);
            self.stop(out);
            return;
        }
        out.push(ack);
        let Some(event) = codec::parse_measurement_event(frame) else {
            return;
        };
        if event.device_impedance > 0 {
            self.latest_impedance = event.device_impedance;
        }
        if event.weight_raw == 0 {
            return;
        }
        match event.stage {
            0 | 1 => out.push(Action::EmitLiveWeight {
                weight_kg: f32::from(event.weight_raw) / 200.,
            }),
            codec::FINAL => {
                self.end_init(out);
                if self.pending.replace(event).is_none() {
                    out.push(Action::SetTimer {
                        id: WAIT_RECORD,
                        delay_ms: 2000,
                    });
                }
            }
            _ => {}
        }
    }

    fn end_init(&mut self, out: &mut Vec<Action>) {
        if let State::Init(i) = self.state {
            out.push(Action::CancelTimer(init_timer(i)));
            self.state = State::Measuring
        }
    }

    fn publish(&mut self, record: Option<FinalRecord>, out: &mut Vec<Action>) {
        let event = self.pending.take();
        let Some(weight) = event
            .map(|e| e.weight_raw)
            .or_else(|| record.as_ref().map(|r| r.weight_raw))
        else {
            return;
        };
        let hr = event
            .map(|e| e.heart_rate)
            .filter(|&v| v > 0)
            .or_else(|| record.as_ref().map(|r| r.heart_rate).filter(|&v| v > 0));
        let mut m = Measurement {
            weight_kg: f32::from(weight) / 200.,
            heart_rate_bpm: hr,
            bioimpedance: record.map(|r| r.readings).unwrap_or_default(),
            ..Measurement::default()
        };
        let z = event.map_or(self.latest_impedance, |e| e.device_impedance);
        if z > 0 {
            m.bioimpedance.push(BioimpedanceReading {
                frequency_khz: None,
                impedance_ohm: f32::from(z),
                phase_angle_deg: None,
            });
        }
        m.composition = bia::keep_s3::calculate(&self.user, &m);
        out.push(Action::EmitMeasurement(m));
        // The session's only clock sample is Connected. Keep the live result
        // unstamped so its host can assign the actual receipt time separately.
        if z > 0 && self.connected_at > 0 {
            out.push(Action::PersistState {
                key: PREVIOUS_KEY.into(),
                value: format!("{}:{weight}:{z}", self.connected_at),
            });
        }
    }

    fn stop(&mut self, out: &mut Vec<Action>) {
        self.state = State::Draining;
        let stop = command(CONTROL, &codec::control(&self.token, false));
        out.extend([
            stop.clone(),
            stop,
            Action::SetTimer {
                id: DISCONNECT,
                delay_ms: 6000,
            },
        ]);
    }

    fn fail(&mut self, err: Error, out: &mut Vec<Action>) {
        self.end_init(out);
        if self.pending.is_some() {
            out.push(Action::CancelTimer(WAIT_RECORD));
            self.publish(None, out);
        }
        if self.state == State::Draining {
            out.push(Action::CancelTimer(DISCONNECT));
        }
        self.state = State::Ended;
        out.extend([Action::Fail(err), Action::Disconnect]);
    }
}

impl GattScaleSession for KeepS3Session {
    fn handle(&mut self, input: Input) -> Vec<Action> {
        let mut out = vec![];
        if self.state == State::Ended {
            return out;
        }
        match input {
            Input::Disconnected => {
                self.publish(None, &mut out);
                self.state = State::Ended;
            }
            Input::Connected { now_unix_secs } if self.state == State::Idle => {
                self.connected_at = now_unix_secs.min(u32::MAX as u64) as u32;
                self.user.age = self.user.age_at(Some(now_unix_secs));
                if self.store_token {
                    out.push(Action::PersistState {
                        key: TOKEN_KEY.into(),
                        value: self.token.as_str().into(),
                    });
                }
                out.push(Action::Subscribe {
                    service: SERVICE,
                    characteristic: NOTIFY,
                });
                self.start_step(0, &[], &mut out);
            }
            _ if self.state == State::Idle => {}
            Input::Notification {
                service: SERVICE,
                characteristic: NOTIFY,
                data,
            } => {
                if data.first() == Some(&2) {
                    self.reply(&data, &mut out)
                } else {
                    self.event(&data, &mut out)
                }
            }
            Input::OperationFailed(e) => self.fail(Error::OperationFailed(e), &mut out),
            Input::TimerFired(WAIT_RECORD) if self.pending.is_some() => {
                self.publish(None, &mut out);
                self.stop(&mut out);
            }
            Input::TimerFired(DISCONNECT) if self.state == State::Draining => {
                self.state = State::Ended;
                out.push(Action::Disconnect);
            }
            Input::TimerFired(id) if matches!(self.state,State::Init(i) if id==init_timer(i)) => {
                self.fail(Error::HandshakeTimeout, &mut out)
            }
            _ => {}
        }
        out
    }
}
