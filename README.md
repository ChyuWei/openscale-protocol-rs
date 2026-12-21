# openscale-protocol-rs

Rust smart-scale protocols and offline body composition estimates, with drivers and tests ported from [openScale for Android](https://github.com/oliexdev/openScale/tree/916103526ad98767a1286750ba850b64f0aa8381).

## Supported scales

| Scale | Connection | Supported features | Offline verification | Hardware tested here |
| --- | --- | --- | --- | --- |
| Keep SE (SE25) | BLE advertisements + GATT | Latest record, live weight, history, battery, device info, dual-frequency impedance, local estimates | Frame and session tests | Partial¹ |
| Keep S3 | GATT | Handshake, weight, dual-frequency impedance, local estimates | Upstream captures and BIA vectors | No |
| PICOOC Mini Lite (PICOOC-L) | Broadcast | Weight, final status, impedance | Three upstream captures | No |
| Yunmai X (including M1827CH) | Broadcast | Weight, final status, impedance | Captured Chinese frame and synthetic international frames | No |
| QN AABB / FITINDEX FT-26R | Broadcast | Weight, model-specific stability flags | FT-26R captures and generic flag tests | No |
| Sinocare CW286 | Broadcast | Weight after nine matching frames | Upstream CW286 sample | No |
| IFIT | Broadcast | Weight after nine matching frames | Upstream weigh-in sequence | No |
| Xiaomi Mi Scale V1 format | Broadcast | Weight (kg/lb), stable and removed flags | Synthetic frames, experimental | No |
| Xiaomi Mi Scale V2 format | Broadcast | Weight (kg/lb), stable and removed flags, impedance | Synthetic frames, experimental | No |

¹ Keep SE hardware checks cover discovery, connection, service enumeration, clock, unit setting, battery, device info and one stored record. Multi-record history, stable completion and nonzero impedance have offline coverage only.

The table covers the **protocol library**. The bundled CLI targets Keep SE. Impedance means a raw reading. Only the Keep drivers include local body composition estimates.

## Using the library

`openscale-protocol` performs no Bluetooth or OS I/O. Supply advertisements through `DeviceInfo` and use `ModelRegistry::detect` to find candidates. For a selected broadcast model, keep one decoder per physical scale and weigh-in.

```rust
use openscale_protocol::{DeviceInfo, ModelRegistry, ProtocolAction};

let model = ModelRegistry::get("picooc.mini_lite").unwrap();
let mut decoder = model.create_decoder().unwrap();
let packet = DeviceInfo {
    name: Some("PICOOC-L".into()),
    manufacturer_data: [(1, vec![0, 0, 0, 0xd0, 0x39, 0x1f, 6, 0x5e,
                                  0x13, 0x38, 0x87, 4, 0, 0x9c])].into(),
    ..Default::default()
};
if let Some(ProtocolAction::EmitMeasurement(m)) = decoder.decode(&packet) {
    assert_eq!(m.weight_kg, 81.5);
}
```

Feed each fresh advertisement once. Replaying cached packets on RSSI changes can falsely satisfy the nine-frame rule. Xiaomi detection requires a matching advertised name and service data. The frame format determines the variant.

Mi Scale V2 can lock weight before impedance is ready. When `pending_weight_kg()` first returns a weight, start a host timer (for example, 5 seconds). Restart only for a changed weight and cancel when it clears. Call `flush_pending()` on timeout or scan end. A valid impedance frame or a step-off frame completes the reading automatically.

For GATT models, check `confirm_gatt` and create a session with `create_session`. See the [architecture guide](https://github.com/ChyuWei/openscale-protocol-rs/blob/main/docs/ARCHITECTURE.md) for profile requirements, session handling and Keep SE validation notes.

Run `cargo test --locked -p openscale-protocol` for the offline suite.

## License

[GPL-3.0-or-later](LICENSE)
