use anyhow::{Context, Result, bail, ensure};
use blekit::{BleDevice, BleScanner, DeviceFilter, ScannedDevice};
use openscale_protocol::{
    DeviceInfo, GattCharacteristic, GattProfile, ModelRegistry, ProtocolAction as A,
    ProtocolInput as I, models::keep::se,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::time::{Instant, timeout, timeout_at};

fn info(d: &ScannedDevice) -> DeviceInfo {
    DeviceInfo {
        name: d.name.clone(),
        services: d.services.clone(),
        manufacturer_data: d.manufacturer_data.clone().into_iter().collect(),
        service_data: d.service_data.clone().into_iter().collect(),
    }
}

async fn run_session(device: &mut BleDevice, info_only: bool) -> Result<()> {
    timeout(Duration::from_secs(10), device.connect()).await??;
    let mut profile = GattProfile::default();
    for ch in device.characteristics().await? {
        profile
            .services
            .entry(ch.service)
            .or_default()
            .push(GattCharacteristic {
                uuid: ch.characteristic,
                read: ch.read,
                write: ch.write,
                write_without_response: ch.write_without_response,
                notify: ch.notify,
                indicate: ch.indicate,
            });
    }
    let descriptor = ModelRegistry::get(se::ID).context("缺少 Keep SE 协议")?;
    ensure!(
        descriptor.confirm_gatt(&profile),
        "GATT 特征与 Keep SE 不匹配"
    );
    let mut session: Box<dyn openscale_protocol::GattScaleSession> = if info_only {
        Box::new(se::info_session())
    } else {
        descriptor.create_session(Default::default())?
    };
    let mut rx = device.take_notifications()?;
    let now_unix_secs = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut input = I::Connected { now_unix_secs };
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut timer = None;
    let mut received = false;
    let mut replies = 0;
    'run: loop {
        for action in session.handle(input) {
            match action {
                A::Subscribe {
                    service,
                    characteristic,
                } => {
                    timeout(
                        Duration::from_secs(5),
                        device.subscribe(service, characteristic),
                    )
                    .await??;
                    if !info_only {
                        eprintln!("已连接，监听实时重量 60 秒。");
                    }
                }
                A::Write {
                    service,
                    characteristic,
                    data,
                    with_response: false,
                } => {
                    timeout(
                        Duration::from_secs(5),
                        device.write(
                            service,
                            characteristic,
                            &data,
                            blekit::WriteMode::WithoutResponse,
                        ),
                    )
                    .await??;
                }
                A::SetTimer { id, delay_ms } => {
                    timer = Some((id, Instant::now() + Duration::from_millis(delay_ms)))
                }
                A::CancelTimer(id) if timer.is_some_and(|(current, _)| current == id) => {
                    timer = None
                }
                A::EmitLiveWeight { weight_kg } => {
                    println!("实时 {weight_kg:.2} kg");
                    received = true;
                }
                A::EmitMeasurement(m) => {
                    println!("秤已保存 {:.2} kg", m.weight_kg);
                    received = true;
                }
                A::EmitBattery { percent } => {
                    println!("电量 {percent}%");
                    replies += 1;
                }
                A::EmitDeviceTime { unix_secs } => {
                    println!("设备时间戳 {unix_secs}");
                    replies += 1;
                }
                A::EmitDeviceInfo { fields } => {
                    println!("设备信息 {}", fields.join(" / "));
                    replies += 1;
                }
                A::EmitCachedMeasurement(m) => {
                    println!(
                        "秤内最近记录 {:.2} kg  时间戳 {}",
                        m.weight_kg,
                        m.timestamp_unix_secs.context("缺少记录时间")?
                    );
                    replies += 1;
                }
                A::Disconnect => break 'run,
                A::Fail(e) => return Err(e.into()),
                _ => bail!("未支持的 SE 动作"),
            }
        }
        let until = timer.map_or(deadline, |(_, at)| deadline.min(at));
        input = match timeout_at(until, rx.next()).await {
            Ok(Some(n)) => I::Notification {
                service: n.service,
                characteristic: n.characteristic,
                data: n.value,
            },
            Err(_) if until < deadline => I::TimerFired(timer.take().unwrap().0),
            _ => break,
        };
    }
    session.handle(I::Disconnected);
    if info_only {
        ensure!(replies > 0, "设备未返回有效查询结果");
    } else {
        ensure!(received, "没有收到有效实时重量");
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "scan".into());
    let target = args.next();
    if matches!(command.as_str(), "-h" | "--help") {
        println!(
            "openscale-cli [scan|info|listen] [设备名或 ID]\nscan 读取广播记录，info 查询设备和最近记录，listen 连接并监听实时重量。"
        );
        return Ok(());
    }
    ensure!(
        matches!(command.as_str(), "scan" | "info" | "listen") && args.next().is_none(),
        "用法：openscale-cli [scan|info|listen] [设备名或 ID]"
    );
    eprintln!("正在扫描 Keep SE…");
    let mut matches = Vec::new();
    let mut found_sample = false;
    for d in BleScanner::scan(DeviceFilter::new(), Duration::from_secs(5)).await? {
        if target
            .as_ref()
            .is_some_and(|t| d.id != *t && d.name.as_ref() != Some(t))
        {
            continue;
        }
        let device = info(&d);
        if !ModelRegistry::detect(&device)
            .iter()
            .any(|m| m.model_id == se::ID)
        {
            continue;
        }
        println!("{} ({})", d.name.as_deref().unwrap_or("Keep SE"), d.id);
        if let Some(sample) = se::advertised_sample(&device) {
            found_sample = true;
            println!(
                "广播记录 {:.2} kg  设备时间戳 {}",
                sample.weight_kg, sample.device_time
            );
        } else {
            eprintln!(
                "广播未找到有效重量。厂商标识 {:?}",
                d.manufacturer_data.keys()
            );
        }
        matches.push(d);
    }
    if matches.is_empty()
        && command != "scan"
        && let Some(name) = target
        && ModelRegistry::detect(&DeviceInfo {
            name: Some(name.clone()),
            ..Default::default()
        })
        .iter()
        .any(|m| m.model_id == se::ID)
    {
        eprintln!("尚未收到 {name} 的广播，继续等待最多 60 秒…");
        let device = BleDevice::request_with_timeout(
            DeviceFilter::new().with_name(name),
            Duration::from_secs(60),
        )
        .await?;
        return run_connected(device, command == "info").await;
    }
    ensure!(!matches.is_empty(), "未发现 Keep SE，请检查距离和手机连接");
    if command == "scan" {
        ensure!(found_sample, "未读到有效广播记录");
        return Ok(());
    }
    ensure!(matches.len() == 1, "附近有多台秤，请指定设备 ID");
    run_connected(matches.remove(0).into_device(), command == "info").await
}

async fn run_connected(mut device: BleDevice, info_only: bool) -> Result<()> {
    let result = run_session(&mut device, info_only).await;
    let cleanup = timeout(Duration::from_secs(5), device.disconnect()).await;
    result?;
    cleanup??;
    Ok(())
}
