//! Keep SE25. Query metadata and offline records, then handle 0x56 pushes.
//! Act on the stable byte directly. Unknown flags require history confirmation.
mod wire;
use super::codec;
use crate::{
    DeviceFilterSpec, DeviceInfo, GattScaleSession, LinkMode, MatchConfidence, ModelDescriptor,
    OperationError, ProtocolAction as A, ProtocolError, ProtocolInput as I, TimerId, UserProfile,
    Uuid, uuid16,
};

use wire::ResponseParts;
pub use wire::{DeviceDetails, Record, Stability, Unit, WeightEvent, parse_history};

const SERVICE: Uuid = uuid16(0xff);
const NOTIFY: Uuid = uuid16(0xff01);
const BATTERY_SERVICE: Uuid = uuid16(0x180f);
const COMPANY: u16 = 0x1808;
pub const ID: &str = "keep.se";

fn detect(d: &DeviceInfo) -> Option<MatchConfidence> {
    let name = d.name.as_deref()?.to_ascii_lowercase();
    let suffix = name.strip_prefix("keep_se_")?;
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(
        if d.services.contains(&SERVICE) && d.manufacturer_data.contains_key(&COMPANY) {
            MatchConfidence::Exact
        } else {
            MatchConfidence::Heuristic
        },
    )
}

pub const DESCRIPTOR: ModelDescriptor = ModelDescriptor {
    model_id: ID,
    display_name: "Keep SE",
    link_mode: LinkMode::Gatt,
    required_profile_fields: &[],
    filter: DeviceFilterSpec {
        name: None,
        name_prefix: Some("Keep_SE_"),
        advertised_services: &[],
        optional_services: &[SERVICE, BATTERY_SERVICE],
    },
    detect,
    driver: crate::registry::Driver::Gatt {
        confirm: |p| {
            p.services.get(&SERVICE).is_some_and(|chars| {
                chars.iter().any(|ch| ch.uuid == NOTIFY && ch.notify)
                    && chars
                        .iter()
                        .any(|ch| ch.uuid == uuid16(0xff02) && ch.write_without_response)
            })
        },
        factory: |ctx| Ok(Box::new(Session::new(ctx.user, Mode::Listen))),
    },
};

#[derive(Debug, Copy, Clone, PartialEq)]
pub struct Sample {
    pub device_time: u32,
    pub weight_kg: f32,
}

pub fn advertised_record(d: &DeviceInfo) -> Option<Record> {
    detect(d)?;
    let bytes = d.manufacturer_data.get(&COMPANY)?;
    Record::parse(bytes.get(6..)?)
}

pub fn advertised_sample(d: &DeviceInfo) -> Option<Sample> {
    Some(advertised_record(d)?.sample)
}

pub fn parse_event(bytes: &[u8]) -> Option<Sample> {
    Some(WeightEvent::parse(bytes)?.record.sample)
}

const CLOCK: u8 = 0x0a;
const BATTERY: u8 = 0x03;
const HISTORY: u8 = 0x20;
const INFO: u8 = 0xe7;

/// Fetch metadata and offline measurements and disconnect without weighing.
pub fn info_session() -> impl GattScaleSession {
    Session::new(UserProfile::default(), Mode::Info)
}

/// Fetch every valid record returned by 0x20, in device order. This session
/// never issues the separate delete command or writes profile information.
pub fn history_session(user: UserProfile) -> impl GattScaleSession {
    Session::new(user, Mode::History)
}

const CHECK_RECORD: TimerId = TimerId(0x100);
const READ_RECORD: TimerId = TimerId(0x101);

/// Explicit configuration writes. Neither info nor listening changes settings.
/// Subscribe to FF01 before sending the write and check the application reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    Clock(u32),
    Kilograms,
    Jin,
    Pounds,
}
impl Setting {
    fn op(self) -> u8 {
        match self {
            Self::Clock(_) => 1,
            Self::Kilograms | Self::Jin | Self::Pounds => 5,
        }
    }
    pub fn write(self) -> A {
        match self {
            Self::Clock(t) => write(self.op(), &t.to_be_bytes()),
            Self::Kilograms => write(self.op(), &[0]),
            Self::Jin => write(self.op(), &[1]),
            Self::Pounds => write(self.op(), &[2]),
        }
    }
    /// None for unrelated/malformed frames. A non-OK status is a rejection.
    pub fn accepted(self, frame: &[u8]) -> Option<bool> {
        let (op, status, []) = codec::response(frame)? else {
            return None;
        };
        (op == self.op()).then_some(status == codec::OK)
    }
}
fn write(op: u8, payload: &[u8]) -> A {
    send(codec::request(op, payload).expect("fixed SE payload fits in one frame"))
}
fn send(data: Vec<u8>) -> A {
    A::Write {
        service: SERVICE,
        characteristic: uuid16(0xff02),
        data,
        with_response: false,
    }
}
fn request(op: u8, id: TimerId) -> [A; 2] {
    [write(op, &[]), A::SetTimer { id, delay_ms: 3000 }]
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Listen,
    Info,
    History,
}
impl Mode {
    fn queries(self) -> &'static [u8] {
        match self {
            Self::History => &[HISTORY],
            Self::Listen | Self::Info => &[CLOCK, BATTERY, HISTORY, INFO],
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Query(usize),
    Listening,
    Waiting,
    Checking { changed: bool },
    Ended,
}

struct Session {
    mode: Mode,
    phase: Phase,
    user: UserProfile,
    parts: ResponseParts,
    baseline: Option<u32>,
    pending: Option<Sample>,
}
impl Session {
    fn new(user: UserProfile, mode: Mode) -> Self {
        Self {
            user,
            mode,
            phase: Phase::Idle,
            parts: ResponseParts::default(),
            baseline: None,
            pending: None,
        }
    }

    fn timer(&self) -> Option<TimerId> {
        match self.phase {
            Phase::Query(i) => Some(TimerId(self.mode.queries()[i].into())),
            Phase::Waiting => Some(CHECK_RECORD),
            Phase::Checking { .. } => Some(READ_RECORD),
            _ => None,
        }
    }

    fn next(&mut self, i: usize, out: &mut Vec<A>) {
        self.parts = ResponseParts::default();
        if let Some(&op) = self.mode.queries().get(i) {
            self.phase = Phase::Query(i);
            out.extend(request(op, TimerId(op.into())));
        } else if self.mode != Mode::Listen {
            self.phase = Phase::Ended;
            out.push(A::Disconnect);
        } else {
            self.phase = Phase::Listening;
            self.schedule(out);
        }
    }

    fn schedule(&mut self, out: &mut Vec<A>) {
        if self.pending.is_some() && self.baseline.is_some() {
            self.phase = Phase::Waiting;
            out.push(A::SetTimer {
                id: CHECK_RECORD,
                delay_ms: 2000,
            });
        }
    }

    fn response(&mut self, op: u8, bytes: &[u8], out: &mut Vec<A>) -> Result<(), OperationError> {
        match (op, bytes) {
            (CLOCK, [a, b, c, d]) => {
                let t = u32::from_be_bytes([*a, *b, *c, *d]);
                if !matches!(t, 0 | u32::MAX) {
                    out.push(A::EmitDeviceTime {
                        unix_secs: t.into(),
                    })
                }
            }
            (BATTERY, &[percent @ 0..=100]) => out.push(A::EmitBattery { percent }),
            (HISTORY, _) => {
                let records = parse_history(bytes).ok_or(OperationError::Other)?;
                // Valid timestamps are positive. None means the query failed or never ran.
                self.baseline = Some(
                    records
                        .iter()
                        .map(|r| r.sample.device_time)
                        .max()
                        .unwrap_or(0),
                );
                out.extend(
                    records
                        .iter()
                        .map(|r| A::EmitCachedMeasurement(r.measurement(&self.user))),
                );
            }
            (INFO, _) => {
                if let Some(d) = DeviceDetails::parse(bytes) {
                    out.push(A::EmitDeviceInfo {
                        fields: [d.serial, d.firmware, d.hardware, d.mac]
                            .map(str::to_owned)
                            .into(),
                    });
                } else if let Ok(s) = std::str::from_utf8(bytes) {
                    let s = s.trim_end_matches('\0').trim_end_matches(';');
                    if !s.is_empty() && !s.chars().any(char::is_control) {
                        out.push(A::EmitDeviceInfo {
                            fields: s.split(';').map(str::to_owned).collect(),
                        });
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn receive(&mut self, data: &[u8], out: &mut Vec<A>) {
        let op = match self.phase {
            Phase::Query(i) => self.mode.queries()[i],
            Phase::Checking { .. } => HISTORY,
            _ => return,
        };
        let before = self.parts.progress();
        let Some((status, payload)) = self.parts.push(op, data) else {
            // Use an inactivity timeout for large history transfers. Only
            // accepted data extends it, never bad indexes or unrelated frames.
            if op == HISTORY
                && self.parts.progress() > before
                && let Some(id) = self.timer()
            {
                out.push(A::SetTimer { id, delay_ms: 3000 });
            }
            return;
        };
        if let Some(id) = self.timer() {
            out.push(A::CancelTimer(id));
        }
        if let Phase::Checking { changed } = self.phase {
            self.checked(
                (status == codec::OK).then_some(payload.as_slice()),
                changed,
                out,
            );
            return;
        }
        let Phase::Query(i) = self.phase else { return };
        let result = match status {
            codec::OK => self.response(op, &payload, out),
            1 => Err(OperationError::Unsupported),
            _ => Err(OperationError::Other),
        };
        // A failed optional query cannot prevent listening. A dedicated
        // history reader must distinguish a rejected read from an empty list.
        if self.mode == Mode::History
            && let Err(e) = result
        {
            out.push(A::Fail(ProtocolError::OperationFailed(e)));
        }
        self.next(i + 1, out);
    }

    fn checked(&mut self, payload: Option<&[u8]>, changed: bool, out: &mut Vec<A>) {
        self.phase = Phase::Listening;
        self.parts = ResponseParts::default();
        if changed {
            self.schedule(out);
            return;
        }
        if let (Some(records), Some(old), Some(live)) =
            (payload.and_then(parse_history), self.baseline, self.pending)
            && let Some(r) = records.iter().max_by_key(|r| r.sample.device_time)
            && r.sample.device_time > old
            && r.sample.weight_kg == live.weight_kg
        {
            self.phase = Phase::Ended;
            out.extend([A::EmitMeasurement(r.measurement(&self.user)), A::Disconnect]);
        }
    }

    fn event(&mut self, e: WeightEvent, out: &mut Vec<A>) {
        if self.mode != Mode::Listen {
            out.push(send(codec::ack(0x56)));
            return;
        }
        if e.stability == Stability::Stable {
            if let Some(id) = self.timer() {
                out.push(A::CancelTimer(id));
            }
            self.phase = Phase::Ended;
            // Deliver the record before the ACK so a failing write cannot lose it.
            out.extend([
                A::EmitMeasurement(e.record.measurement(&self.user)),
                send(codec::ack(0x56)),
                A::Disconnect,
            ]);
            return;
        }
        out.push(A::EmitLiveWeight {
            weight_kg: e.record.sample.weight_kg,
        });
        self.pending = matches!(e.stability, Stability::Unknown(_)).then_some(e.record.sample);
        match self.phase {
            Phase::Checking { .. } => self.phase = Phase::Checking { changed: true },
            Phase::Waiting if self.pending.is_none() => {
                self.phase = Phase::Listening;
                out.push(A::CancelTimer(CHECK_RECORD));
            }
            Phase::Listening | Phase::Waiting => self.schedule(out),
            _ => {}
        }
        out.push(send(codec::ack(0x56)));
    }
}
impl GattScaleSession for Session {
    fn handle(&mut self, input: I) -> Vec<A> {
        let mut out = Vec::new();
        if self.phase == Phase::Ended {
            return out;
        }
        match input {
            I::Disconnected => self.phase = Phase::Ended,
            I::Connected { .. } if self.phase == Phase::Idle => {
                out.push(A::Subscribe {
                    service: SERVICE,
                    characteristic: NOTIFY,
                });
                self.next(0, &mut out);
            }
            _ if self.phase == Phase::Idle => {}
            I::OperationFailed(e) => {
                self.phase = Phase::Ended;
                out.extend([A::Fail(ProtocolError::OperationFailed(e)), A::Disconnect]);
            }
            I::TimerFired(id) if self.timer() == Some(id) => match self.phase {
                Phase::Waiting => {
                    self.phase = Phase::Checking { changed: false };
                    out.extend(request(HISTORY, READ_RECORD));
                }
                Phase::Checking { changed } => self.checked(None, changed, &mut out),
                Phase::Query(i) if self.mode != Mode::History => self.next(i + 1, &mut out),
                Phase::Query(_) => {
                    self.phase = Phase::Ended;
                    out.extend([
                        A::Fail(ProtocolError::OperationFailed(OperationError::Timeout)),
                        A::Disconnect,
                    ]);
                }
                _ => {}
            },
            I::Notification {
                service: SERVICE,
                characteristic: NOTIFY,
                data,
            } => {
                if let Some(e) = WeightEvent::parse(&data) {
                    self.event(e, &mut out);
                } else if let [3, codec::MAGIC, 0x53, 0, 1, percent @ 0..=100] = data[..] {
                    out.extend([A::EmitBattery { percent }, send(codec::ack(0x53))]);
                } else {
                    self.receive(&data, &mut out);
                }
            }
            _ => {}
        }
        out
    }
}
