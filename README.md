# openscale-protocol-rs

Pure, synchronous, Sans-I/O Rust implementations of BLE smart-scale protocols and offline body-composition models derived from [openScale](https://github.com/oliexdev/openScale).

See [docs/ARCHITECTURE.md](./docs/ARCHITECTURE.md) for the workspace layout, device detection, measurement model, Sans-I/O protocol contracts, and architecture decisions.

## Workspace Crates

* `crates/openscale-protocol` — Pure Sans-I/O device detection, protocol codecs, state machines, and offline BIA calculators (zero BLE / async / OS I/O dependencies).
* `crates/openscale-cli` — Planned command-line runner bridging `openscale-protocol` with `blekit`.

## Protocol library

```rust
use openscale_protocol::*;

let info = DeviceInfo { name: Some("Keep_S3".into()), ..Default::default() };
let candidates = ModelRegistry::detect(&info);
assert_eq!(candidates.len(), 1);
let model = ModelRegistry::get(candidates[0].model_id).unwrap();
assert_eq!(model.required_profile_fields, &["height_cm", "birth_date"]);
```

For S3, use `confirm_gatt` to check FF01 notification and FF02 write-with-response support
under service 00FF. GATT structure alone does not identify the application protocol.
Keep SE25 uses FF02 without response. Its separate `keep.se` session handles
live events and offline records. See [the SE25 protocol notes](docs/ARCHITECTURE.md#keep-se25-modelskeepse)
for the record layout and hardware validation status.

Create a fresh session per connection with `model.create_session(context)`.
Supply height and date of birth for the S3 profile. Provide 12 random bytes on
first use. Cache emitted key-value pairs per model, device and user when possible.
If storage is unavailable or fails, continue the batch without reporting an
operation failure. A new session without a cached token needs fresh entropy.
The S3 profile history uses the connection timestamp as an approximation when
the scale has no clock on live records. Live measurements leave their timestamp
unset for the host. Supply gender for optional local BIA estimates. Explicit age
takes priority over age derived at the UTC measurement date. Athlete mode is opt-in.

Feed `ProtocolInput::Connected`, notifications, timer expirations, operation errors
and finally `Disconnected` through `handle`. Handshake steps time out after 5 s.
A final weight waits 2 s for a dual-band record. The session publishes once,
then sends two STOPs and schedules disconnect after 6 s. A passive disconnect
flushes a pending result without further writes.

Run `cargo test --locked` for offline protocol and BIA vectors. No radio required.
The reference port and tests derive from [openScale at 9161035](https://github.com/oliexdev/openScale/tree/916103526ad98767a1286750ba850b64f0aa8381)
(`KeepS3Handler.kt`, `KeepS3BodyComposition.kt` and their tests), copyright
2026 openScale contributors.

## License

`GPL-3.0-or-later` (derived from `openScale`).

## Roadmap

* **v0.1**
  * [x] Core Sans-I/O contracts (`DeviceInfo`, `ModelRegistry`, `ProtocolInput`/`ProtocolAction`, `Measurement`, `UserProfile`)
  * [x] Reference driver: Keep S3 wire codec, session state machine, and standalone offline BIA calculator (verified against openScale test vectors)
  * [x] Keep SE25 driver for advertisements, offline records, live weighing and dual-frequency impedance
* **v0.2**
  * [ ] `BroadcastDecoder` interface for broadcast-only scales (e.g., Xiaomi Mi Scale)
  * [ ] Additional scale models ported from `openScale`
