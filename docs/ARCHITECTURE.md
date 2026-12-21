# `openscale-protocol-rs` Architecture

> **Overview**: A Rust workspace providing `openscale-protocol`—a pure, synchronous, I/O-free (Sans-I/O) BLE smart-scale protocol & body-composition library derived from [openScale](https://github.com/oliexdev/openScale)—alongside `openscale-cli`, a runnable client built on top of `blekit`.

---

## 1. Goals, Non-Goals & Target Positioning

### Goals
1. **Pure Sans-I/O protocol core (`openscale-protocol`)**: Zero Bluetooth, async runtime, clock, RNG, or storage I/O inside the protocol library. Every protocol handler is a deterministic state machine driven purely by explicit inputs and returning explicit actions.
2. **Model-agnostic abstractions**: Device detection, session instantiation, measurement models, timer IDs, error types, and persistence namespaces are designed for many scale brands so callers (like `openscale-cli`) remain decoupled from individual models.
3. **Clean workspace separation**: Keep `openscale-protocol` publishable as a standalone, minimal-dependency library crate (`GPL-3.0-or-later`), while `openscale-cli` lives in the same workspace for hardware validation and personal tooling.

### Target Positioning
* **Keep S3 (Reference Implementation & Test Baseline)**: Capture-verified protocol and offline BIA routine ported from `openScale`, used to validate the Sans-I/O state machine, codec, and BIA abstractions against real test vectors.
* **Keep SE** uses a dedicated session for the SE25 device. It shares Keep framing, the impedance decoder and the offline BHKeep model with S3.
* All vendor-specific details (handshake steps, tokens, timers, proprietary encodings) remain strictly encapsulated in `models`.

### Non-Goals
* **No Bluetooth transport implementation**: `openscale-protocol` never scans, connects, or sends BLE packets itself. Transport concerns belong to external crates (such as `blekit`).
* **No UI, database, or cloud sync**: Persistence, user management, and presentation belong to host applications.
* **No Bluetooth Classic (SPP) in v0.1**: The architecture is designed for both BLE GATT and BLE broadcast scales; the SE driver supports GATT and can also read a cached sample from manufacturer advertisements.

---

## 2. Workspace & Layered Architecture

```mermaid
flowchart TD
    subgraph Workspace["openscale-protocol-rs (Cargo Workspace)"]
        CLI["crates/openscale-cli (bin)\nReference CLI client"]
        Proto["crates/openscale-protocol (lib, publishable)\nRegistry / Detection + Sans-I/O Protocols + Generic Measurement + BIA"]
    end

    BLE["blekit (external crate)\nCross-platform BLE GATT + native Scanner"]

    CLI --> Proto
    CLI --> BLE
```

### Separation of Responsibilities
* **`openscale-protocol` (Library)**:
  * Transport-independent device detection, optional post-connect confirmation, and session factory (`ModelRegistry` / `ModelDescriptor`).
  * Pure wire codecs (frame encode/decode, checksums, unit scaling).
  * Per-model GATT protocol state machines (`GattScaleSession`) and broadcast decoders (`BroadcastDecoder`).
  * Standalone offline body-composition (BIA) calculators operating on raw `Measurement` + `UserProfile`.
* **`openscale-cli` (Binary)**:
  * A lightweight reference client in the same workspace bridging `openscale-protocol` with `blekit` (CLI details evolve independently and are not constrained by this document).

---

## 3. Architecture Decision Records (ADRs)

### ADR-1: Pure Sans-I/O State Machine with Explicit Operation Feedback
* **Context**: Smart-scale GATT protocols require multi-step handshakes, per-event ACKs, timeouts, and teardown sequences. If I/O errors are silently handled or retried in the CLI runner, protocol-specific recovery logic leaks out of the protocol crate.
* **Decision**: Model every GATT scale protocol as a synchronous, object-safe state machine:
  ```rust
  pub trait GattScaleSession {
      fn handle(&mut self, input: ProtocolInput) -> Vec<ProtocolAction>;
  }
  ```
  * **Responsibility split**: The host runner executes emitted actions in order and reports any required BLE operation failure back via `ProtocolInput::OperationFailed(OperationError)`. The `GattScaleSession` owns the protocol-level decision (e.g., emitting `ProtocolAction::Fail` + `Disconnect` in v0.1).
  * **Transport-independent errors**: `openscale-protocol` never depends on `blekit::BleError`. It defines its own `OperationError` (host execution failures) and `ProtocolError` (protocol-level unrecoverable errors); the runner translates backend errors into `OperationError`.
  * **v0.1 simplicity (no per-operation correlation IDs)**: Because v0.1 treats required BLE operation failures as session-terminating, actions do not carry `OperationId`s; correlation IDs can be introduced later only if a protocol genuinely needs per-operation retry/recovery.
  * **Opaque `TimerId(pub u32)`**: Timers are identified by a protocol-private `u32` rather than a global public enum, so adding new models never modifies public types.

### ADR-2: Explicit Injection of Time, Entropy, Profile Requirements & Scoped Persistence
* **Context**: Different scales vary widely in what user profile fields, timestamps, and persisted state they need.
* **Decision**: Never call global OS clock, RNG, or filesystem APIs inside `openscale-protocol`:
  * **Profile requirements (`UserProfile`)**: All fields (`height_cm`, `age`/`birth_date`, `gender`, `athlete`) are `Option`. Behavior when profile fields are missing is model-defined via `ModelDescriptor` rather than promised uniformly:

    | Model Requirement | Behavior When Profile Fields Are Missing |
    | :--- | :--- |
    | Measurement needs no profile | Normal measurement |
    | Only offline BIA needs profile | Returns raw `Measurement` (weight + impedance) without local BIA |
    | Handshake requires profile fields | `create_session()` returns `Err(ProtocolError::MissingProfileField(...))` |

  * **Single source of time**:
    * Handshake/init clock time is injected **only** via `ProtocolInput::Connected { now_unix_secs }` (not duplicated in `SessionContext`).
    * Historical timestamps reported by a scale are decoded into `Measurement.timestamp_unix_secs`.
    * For live weigh-ins where the scale omits a timestamp, `Measurement.timestamp_unix_secs` is `None` and the host stamps the measurement time upon receiving `EmitMeasurement`.
  * **Entropy & scoped persistence**: `SessionContext` supplies `random_bytes` and initial persisted key-value entries scoped by the host to `(model_id, device_id, user_id)` to prevent cross-device or cross-user contamination. Updates are emitted via `ProtocolAction::PersistState { key, value }`.

### ADR-3: Two-Stage Device Detection, Registry Factory & Link-Mode Separation
* **Context**: Supporting multiple scale brands requires matching devices by advertisement fields and instantiating the right protocol without hard-coding a `match model_id` table in the CLI. Moreover, advertisement data alone may not disambiguate closely related models (such as Keep SE vs. Keep S3).
* **Decision**:
  * **End-to-end model-agnostic pipeline**:
    ```text
    ModelDescriptor::filter_spec() -> [host discovery filter & Web Bluetooth optional_services]
    DeviceInfo -> ModelRegistry::detect() -> Vec<ModelMatch>
               -> ModelRegistry::get(model_id) -> &ModelDescriptor
               -> Gatt: confirm_gatt(profile) -> create_session(context)
               -> Broadcast: create_decoder() -> decode(advertisement)
    ```
  * **Discovery hints (`filter_spec`)**: Each `ModelDescriptor` exposes `filter_spec()` (name/prefix hints, advertised services, and required GATT service UUIDs for Web Bluetooth `optionalServices`) so hosts can construct discovery filters without hard-coding vendor UUIDs.
  * **Optional stage-2 GATT confirmation & ambiguity preservation**: After connecting, a host may pass discovered service/characteristic UUIDs (`GattProfile`) to `descriptor.confirm_gatt(&profile)`. Note that `confirm_gatt()` only proves GATT structural compatibility—not application-protocol compatibility. If multiple candidates still pass confirmation (e.g., models sharing `0x00FF / 0xFF01 / 0xFF02`), the ambiguity is preserved and hosts must **not** auto-select the first candidate to issue stateful writes; explicit user selection is required.
  * **Safety policy for `Heuristic` matches**: Models that write user profiles or stateful commands during handshake must **not** be auto-started from a `Heuristic` match alone without either passing unambiguous confirmation or receiving explicit user confirmation.
  * **Link-mode separation**: GATT sessions (`GattScaleSession`) remain separate from broadcast-only decoders (`BroadcastDecoder`). Calling the wrong factory returns `UnsupportedModel`. A decoder processes fresh advertisements from one physical device until it emits a single final measurement. It can emit provisional weights earlier. Create a fresh decoder for each weigh-in. Sinocare and IFIT require nine matching nonzero readings, so hosts must exclude cache replays and duplicate callbacks from the same packet.
  * **Broadcast identification**: PICOOC uses an exact name and a checksummed manufacturer record. QN requires the AABB header under company ID FFFF. Yunmai X uses a signature and XOR checksum, with service 1320 as a discovery hint. The host must isolate transmitters because `DeviceInfo` has no address field. Xiaomi requires a recognized name plus service data (181D, 10 bytes or 181B, 13 bytes). The experimental decoders accept kg and lb, omit local-clock timestamps without a timezone, and perform no GATT synchronization.

### ADR-4: Layered Measurement Model, Decoupled BIA & Protocol Reuse Granularity
* **Context**: Scales report diverse telemetry (weight only, single-frequency impedance, multi-frequency impedance with phase angles, heart rate, or scale-computed body fat), and models within the same brand family (such as Keep SE and Keep S3) often share wire framing or BIA formulas while differing in handshake steps or payload fields.
* **Decision**:
  * **Three-layer `Measurement` model**:
    1. **Base telemetry**: `weight_kg`, `heart_rate_bpm`, `timestamp_unix_secs`.
    2. **Raw bioimpedance readings**: `Vec<BioimpedanceReading>` (`frequency_khz: Option<u16>`, `impedance_ohm: f32`, `phase_angle_deg: Option<f32>`), avoiding hard-coded frequency fields in the public API.
    3. **Body composition**: `Option<BodyComposition>` tagged with `CompositionSource::DeviceReported` or `CompositionSource::LocalEstimated { algorithm }`. Each metric is optional. Use `None` for unavailable values and preserve measured zeros.
  * **Four levels of protocol reuse**: By cleanly separating wire codecs, session state machines, and offline BIA calculators, `openscale-protocol` supports four reuse granularities:
    1. **Same protocol, different models**: Share both `codec` and `session`, differentiated only by `ModelDescriptor` configuration.
    2. **Same wire framing, different interaction flow**: Share `codec` (e.g., frame headers, checksums, field decoders) while implementing separate `session` state machines.
    3. **Different protocols, same body-composition model**: Share standalone `bia::*` pure functions `calculate(&UserProfile, &Measurement) -> Option<BodyComposition>`.
    4. **Completely independent protocols**: Self-contained modules under `models::<vendor>` with no forced coupling.
  * **Preserving raw measurements**: Sessions always preserve raw `Measurement` readings (and may optionally attach a default `LocalEstimated` composition), allowing callers to re-run any BIA algorithm independently later.

### ADR-5: Public API Evolution (`#[non_exhaustive]`) & Licensing
* **API evolution**: Extensible public enums (`ProtocolInput`, `ProtocolAction`, `OperationError`, `ProtocolError`, `CompositionSource`, `LinkMode`) are annotated with `#[non_exhaustive]` so new scale models can add variants without breaking downstream crates.
* **Licensing**: Protocol implementations and offline BIA routines are ported from [openScale](https://github.com/oliexdev/openScale) (`GPL-3.0-or-later`). `openscale-protocol-rs` is therefore licensed under `GPL-3.0-or-later` and kept separate from `blekit` (`MIT OR Apache-2.0`).

---

## 4. Core Protocol Contracts

### Device Detection & Session Factory (`registry`)

```rust
pub struct DeviceInfo {
    pub name: Option<String>,
    pub services: Vec<Uuid>,
    pub manufacturer_data: BTreeMap<u16, Vec<u8>>,
    pub service_data: BTreeMap<Uuid, Vec<u8>>,
}

pub struct GattCharacteristic {
    pub uuid: Uuid,
    pub read: bool,
    pub write: bool,
    pub write_without_response: bool,
    pub notify: bool,
    pub indicate: bool,
}

pub struct GattProfile {
    pub services: BTreeMap<Uuid, Vec<GattCharacteristic>>,
}

#[non_exhaustive]
pub enum LinkMode { Gatt, Broadcast }

pub enum MatchConfidence { Exact, Heuristic }

pub struct ModelMatch {
    pub model_id: &'static str,
    pub display_name: &'static str,
    pub link_mode: LinkMode,
    pub confidence: MatchConfidence,
}
```

### Error Types

| Type | Responsibility | Variants (v0.1, `#[non_exhaustive]`) |
| :--- | :--- | :--- |
| `OperationError` | Host failed to execute a requested action | `NotConnected`, `Timeout`, `NotFound`, `PermissionDenied`, `Unsupported`, `Other` |
| `ProtocolError` | Protocol itself cannot start or continue | `MissingProfileField(&'static str)`, `InvalidProfileField(&'static str)`, `InsufficientEntropy`, `HandshakeFailed`, `HandshakeTimeout`, `OperationFailed(OperationError)`, `UnsupportedModel` |

### Inputs (`ProtocolInput`) & Actions (`ProtocolAction`)

| `ProtocolInput` Variant | Meaning |
| :--- | :--- |
| `Connected { now_unix_secs: u64 }` | GATT link established; provides current Unix time and triggers handshake actions. |
| `Notification { service, characteristic, data }` | Incoming GATT notification bytes from the scale. |
| `ReadResponse { service, characteristic, data }` | Payload returned by a previously requested `ProtocolAction::Read`. |
| `OperationFailed(OperationError)` | A requested `Subscribe`, `Write`, or `Read` failed in the runner. |
| `TimerFired(TimerId)` | A previously scheduled timer expired (e.g., handshake timeout, fallback wait, disconnect delay). |
| `Disconnected` | Link closed (actively or passively); allows final fallback emission if pending. |

| `ProtocolAction` Variant | Meaning |
| :--- | :--- |
| `Subscribe { service, characteristic }` | Enable GATT notifications on `(service, characteristic)`. |
| `Write { service, characteristic, data, with_response }` | Write command/ACK bytes to the scale. |
| `Read { service, characteristic }` | Read a GATT characteristic value. |
| `SetTimer { id: TimerId, delay_ms: u64 }` | Schedule (or replace) a one-shot timer. |
| `CancelTimer(TimerId)` | Cancel a pending timer if active. |
| `Disconnect` | Request the host to tear down the GATT connection. |
| `EmitLiveWeight { weight_kg: f32 }` | Non-final live weight progress update. |
| `EmitBattery { percent: u8 }` | Battery percentage reported by the scale. |
| `EmitDeviceTime { unix_secs }` | Device clock in Unix seconds. |
| `EmitDeviceInfo { fields }` | Device metadata in wire order, which may include identifiers. |
| `EmitCachedMeasurement(Measurement)` | A stored record. Hosts should expect repeats across sessions. |
| `EmitMeasurement(Measurement)` | Final parsed measurement (preserving raw telemetry + optional composition). |
| `PersistState { key, value }` | Best-effort cache update within the `(model_id, device_id, user_id)` namespace. |
| `Fail(ProtocolError)` | Record an unrecoverable protocol termination reason. |

### Protocol & Host Contracts
1. **Single-session scope**: Each `GattScaleSession` instance represents one connection lifecycle; reconnecting creates a fresh session with the latest persisted state.
2. **Ordered execution & failure feedback**: Actions returned by `handle()` are executed in order. Hosts may skip `PersistState` when storage is unavailable. On storage failure, continue the batch without reporting `OperationFailed`. If a required BLE action fails, the runner aborts the remaining actions in that batch and feeds `ProtocolInput::OperationFailed(error)` back to the session.
3. **Measurement durability**: Measurement completion and protocol teardown are independent—sessions must ensure an already-parsed valid measurement is never lost due to a subsequent write/teardown failure.
4. **Response timeouts**: Protocol steps awaiting a peer response schedule a `SetTimer` and cancel it on receipt; `SetTimer` with an active `TimerId` replaces the previous timer.
5. **Terminal `Disconnected`**: `ProtocolInput::Disconnected` is the final input (delivered at most once) and may emit local finalization actions (`EmitMeasurement`, `PersistState`, `Fail`). Any `PersistState` failure during termination is handled by the host and is **not** fed back to the ended session; remaining timers are cleared and the session is dropped.
6. **Defensive parsing**: Protocols must never panic on untrusted or truncated BLE bytes; malformed frames are ignored.

---

## 5. Reference Example: Keep S3 (`models::keep::s3`)

As a concrete validation of the Sans-I/O contract, `models::keep::s3` ports openScale's capture-verified `KeepS3Handler` (`Keep_S3`, service `0x00FF`, notify `0xFF01`, write `0xFF02` with response):

```mermaid
sequenceDiagram
    participant Host as Host Runner
    participant S3 as KeepS3Session

    Host->>S3: Connected { now_unix_secs }
    opt New token
        S3-->>Host: PersistState("id24", ...)
    end
    S3-->>Host: Subscribe(0x00FF, 0xFF01) + Write(NEGOTIATE)

    loop Vendor init handshake
        Host->>S3: Notification(FRAME_RESPONSE)
        S3-->>Host: Write(next init step -> PROFILE -> START)
    end

    loop Live weighing
        Host->>S3: Notification(OP_MEASUREMENT_EVENT 0x57)
        S3-->>Host: Write(ACK 0x57) + EmitLiveWeight
    end

    Host->>S3: Notification(0x57 stage=0x29 final)
    S3-->>Host: Write(ACK 0x57) + SetTimer(TimerId(1), 2000ms)

    alt Final record arrives in time
        Host->>S3: Notification(OP_FINAL_RECORD 0x58)
        S3-->>Host: CancelTimer(TimerId(1)) + EmitMeasurement(raw 50/100 kHz impedance + optional BIA)
        S3-->>Host: PersistState("last_device_impedance", ...)
        S3-->>Host: Write(ACK 0x58) + Write(STOP) x2 + SetTimer(TimerId(2), 6000ms)
        Host->>S3: TimerFired(TimerId(2))
        S3-->>Host: Disconnect
    else Timeout or early disconnect
        Host->>S3: TimerFired(TimerId(1)) / Disconnected
        S3-->>Host: EmitMeasurement(weight + HR fallback)
    end
```

---

### Keep SE25 (`models::keep::se`)

* Subscribe to FF01 under service 00FF and use FF02 writes without response. The SE sends application replies on FF01. The default session requests clock, battery, history and device details. The dedicated `history_session(user)` requests only history and never clears records.
* Each 12-byte record contains a big-endian Unix timestamp (4 bytes), weight in 1/200 kg (2 bytes), and two encoded impedance bands (3 bytes each, 50 then 100 kHz). The advertisement contains one record after the six device bytes. The 0x20 reply can contain a list. Reassemble K/E/P fragments in order before splitting the payload into records. A single observed record does not establish device capacity.
* A 0x56 push adds the display unit and stability byte. Value 1 confirms a measurement, 2 means live, and an unknown flag requires a matching newer stored weight. Emit the final measurement before acknowledging it and disconnecting. The SE record has no heart rate or phase angle fields.
* The host may supply a profile for local estimates. Missing bands or profile data leave composition absent. Sessions do not upload that profile. S3 control commands are not part of SE initialization.
* Hardware checks cover discovery, clock, kg setting, battery, one stored weight and fragmented device details. Multiple stored records, nonzero impedance, push acknowledgements and stable completion have offline tests. The layout follows the SE25 record definitions in [Keep for Android](https://show.gotokeep.com/app?t=keep_homepage___default&type=android) 9.1.170.

## 6. Module Layout

```text
openscale-protocol-rs/
├── Cargo.toml                          # Cargo Workspace
├── LICENSE                             # GPL-3.0-or-later
├── README.md                           # Quickstart & roadmap
├── docs/
│   └── ARCHITECTURE.md                 # This document
└── crates/
    ├── openscale-protocol/             # Pure Sans-I/O library crate (publishable)
    │   ├── Cargo.toml
    │   └── src/
    │       ├── lib.rs                  # Public exports
    │       ├── types.rs                # UserProfile, Measurement, BioimpedanceReading, BodyComposition, uuid16
    │       ├── broadcast.rs            # One decoder per physical device and weigh-in
    │       ├── registry.rs             # DeviceInfo, GattProfile, ModelMatch, ModelDescriptor, ModelRegistry
    │       ├── protocol.rs             # ProtocolInput, ProtocolAction, OperationError, ProtocolError, GattScaleSession
    │       ├── bia/
    │       │   ├── mod.rs              # Standalone offline BIA helpers
    │       │   └── keep_s3.rs          # Offline Keep S3 dual-frequency BIA model
    │       └── models/                 # Organized by protocol family as shared codecs emerge
    │           ├── mod.rs
    │           ├── advertising.rs      # Broadcast frame parsers and descriptors
    │           └── keep/               # Keep family
    │               ├── mod.rs
    │               ├── codec.rs        # Wire framing, opcodes, impedance/phase decoders
    │               ├── se.rs           # Keep SE session and explicit settings
    │               ├── se/wire.rs      # SE records and response fragments
    │               └── s3.rs           # Keep S3 session state machine
    └── openscale-cli/                  # Reference CLI binary (depends on blekit + openscale-protocol)
```
