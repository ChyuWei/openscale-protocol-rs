mod output;
mod runner;
use anyhow::{Context, Result, ensure};
use blekit::{BleDevice, BleError, BleScanner, DeviceFilter, ScannedDevice};
use clap::{Parser, ValueEnum};
use openscale_protocol::{Date, Gender, UserProfile, bia};
use openscale_protocol::{
    DeviceInfo, GattCharacteristic, GattProfile, ModelRegistry, ProtocolAction as A,
    models::keep::se,
};
use output::Report;
use std::path::PathBuf;
use std::time::Duration;
use tokio::time::timeout;

fn info(d: &ScannedDevice) -> DeviceInfo {
    DeviceInfo {
        name: d.name.clone(),
        services: d.services.clone(),
        manufacturer_data: d.manufacturer_data.clone().into_iter().collect(),
        service_data: d.service_data.clone().into_iter().collect(),
    }
}

#[derive(Clone, Copy, Debug, ValueEnum, PartialEq, Eq)]
enum Command {
    /// 读取广播中的最近记录
    Scan,
    /// 查询设备和历史记录
    Info,
    /// 读取全部离线记录，不清除秤内数据
    History,
    /// 监听实时重量，确认后输出最终记录
    Listen,
}

#[derive(Parser, Debug)]
#[command(about = "Keep SE 体重秤")]
struct Args {
    #[arg(value_enum, default_value = "scan")]
    command: Command,
    #[arg(value_name = "设备名或ID")]
    target: Option<String>,
    /// 身高（厘米），只用于本地估算
    #[arg(long,value_parser=clap::value_parser!(u16).range(90..=220))]
    height: Option<u16>,
    /// 出生日期 YYYY-MM-DD
    #[arg(long,value_parser=parse_birth)]
    birth: Option<Date>,
    /// 性别 male / female
    #[arg(long,value_parser=parse_gender)]
    gender: Option<Gender>,
    /// 标准输出只返回 JSON
    #[arg(long)]
    json: bool,
    /// 追加已保存的测量记录，按设备、时间和重量去重
    #[arg(long, value_name = "PATH")]
    csv: Option<PathBuf>,
}
fn parse_birth(s: &str) -> Result<Date, String> {
    let date = Date::parse(s, time::macros::format_description!("[year]-[month]-[day]"))
        .map_err(|_| "请填写有效日期 YYYY-MM-DD")?;
    if date.year() < 1 || date > time::OffsetDateTime::now_utc().date() {
        return Err("出生日期超出范围".into());
    }
    Ok(date)
}
fn parse_gender(s: &str) -> Result<Gender, String> {
    match s.to_ascii_lowercase().as_str() {
        "male" | "m" | "男" => Ok(Gender::Male),
        "female" | "f" | "女" => Ok(Gender::Female),
        _ => Err("请使用 male 或 female".into()),
    }
}
impl Args {
    fn user(&self) -> UserProfile {
        UserProfile {
            height_cm: self.height,
            birth_date: self.birth,
            gender: self.gender,
            ..Default::default()
        }
    }
}

async fn run_session(device: &mut BleDevice, args: &Args, report: &mut Report) -> Result<()> {
    if let Some(name) = device.name().filter(|name| !name.is_empty()) {
        ensure!(is_se_name(&name), "目标设备名称与 Keep SE 不匹配");
    }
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
    let id = device.id();
    let user = args.user();
    let mut session: Box<dyn openscale_protocol::GattScaleSession> = match args.command {
        Command::Info => Box::new(se::info_session()),
        Command::History => Box::new(se::history_session(user.clone())),
        Command::Listen => descriptor.create_session(openscale_protocol::SessionContext {
            user: user.clone(),
            ..Default::default()
        })?,
        Command::Scan => unreachable!(),
    };
    let mut received = false;
    let print = !args.json;
    if args.command == Command::Listen {
        eprintln!("已连接，监听实时重量 60 秒。");
    }
    let complete = runner::run(device, session.as_mut(), |action| match action {
        A::EmitLiveWeight { weight_kg } => {
            if print {
                println!("实时 {weight_kg:.2} kg");
            } else {
                eprintln!("实时 {weight_kg:.2} kg");
            }
            received = true;
        }
        A::EmitMeasurement(m) => {
            report.record(&id, "final", &m, print);
            received = true;
        }
        A::EmitBattery { percent } => {
            report.battery_percent = Some(percent);
            if print {
                println!("电量 {percent}%");
            }
        }
        A::EmitDeviceTime { unix_secs } => {
            report.device_time = Some(unix_secs);
            if print {
                println!("设备时间戳 {unix_secs}");
            }
        }
        A::EmitDeviceInfo { fields } => {
            if print {
                println!("设备信息 {}", fields.join(" / "));
            }
            report.device_info = fields;
        }
        A::EmitCachedMeasurement(mut m) if args.command != Command::Listen => {
            if args.command == Command::Info {
                m.composition = bia::keep_s3::calculate(&user, &m);
            }
            report.record(&id, "history", &m, print);
        }
        _ => {}
    })
    .await?;
    match args.command {
        Command::History => {
            ensure!(complete, "历史查询在收到完整回复前中断");
            if print && report.measurements.is_empty() {
                println!("秤内没有历史记录");
            }
        }
        Command::Info => ensure!(
            report.battery_percent.is_some()
                || report.device_time.is_some()
                || !report.device_info.is_empty()
                || !report.measurements.is_empty(),
            "设备未返回有效查询结果"
        ),
        Command::Listen => ensure!(received, "没有收到有效实时重量"),
        Command::Scan => unreachable!(),
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let mut report = Report::default();
    let result = run(&args, &mut report).await;
    // A teardown error must not discard a measurement already emitted.
    if result.is_ok() || !report.measurements.is_empty() {
        if args.json {
            println!("{}", serde_json::to_string(&report)?);
        }
        if let Some(path) = &args.csv {
            let n = report
                .archive(path)
                .with_context(|| format!("保存 CSV 失败 {}", path.display()))?;
            eprintln!("新增 {n} 条记录");
        }
    }
    result
}
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

fn is_se(device: &DeviceInfo) -> bool {
    ModelRegistry::detect(device)
        .iter()
        .any(|m| m.model_id == se::ID)
}

fn is_se_name(name: &str) -> bool {
    is_se(&DeviceInfo {
        name: Some(name.into()),
        ..Default::default()
    })
}

fn direct_id(args: &Args) -> Option<&str> {
    args.target
        .as_deref()
        .filter(|s| args.command != Command::Scan && !is_se_name(s))
}

fn remember(latest: &mut Option<se::Record>, record: se::Record) {
    if latest
        .as_ref()
        .is_none_or(|old| old.sample.device_time <= record.sample.device_time)
    {
        *latest = Some(record);
    }
}

async fn run(args: &Args, report: &mut Report) -> Result<()> {
    let target = args.target.as_deref();
    if let Some(id) = direct_id(args) {
        eprintln!("正在按 ID 直连 Keep SE…");
        match BleDevice::connect_by_id(id, CONNECT_TIMEOUT).await {
            Ok(device) => return run_connected(device, args, report).await,
            Err(e @ (BleError::DeviceNotFound | BleError::Timeout | BleError::NotConnected)) => {
                eprintln!("直连失败（{e}），改为扫描同一 ID…");
            }
            Err(e) => return Err(e.into()),
        }
    }

    eprintln!("正在扫描 Keep SE…");
    let mut matches = std::collections::BTreeMap::new();
    let mut stream = BleScanner::advertisements(DeviceFilter::new()).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while let Ok(Some(item)) = tokio::time::timeout_at(deadline, stream.next()).await {
        let d = item?;
        if target.is_some_and(|t| !d.id.eq_ignore_ascii_case(t) && d.name.as_deref() != Some(t)) {
            continue;
        }
        let device = info(&d);
        if !is_se(&device) {
            continue;
        }
        let id = d.id.clone();
        let entry = matches.entry(id.clone()).or_insert_with(|| {
            eprintln!("{} ({id})", d.name.as_deref().unwrap_or("Keep SE"));
            (d, None)
        });
        if args.command == Command::Scan
            && let Some(record) = se::advertised_record(&device)
        {
            remember(&mut entry.1, record);
            if target.is_some_and(|t| id.eq_ignore_ascii_case(t)) {
                break;
            }
        } else if direct_id(args).is_some() {
            break;
        }
    }
    if let Err(err) = stream.stop().await {
        eprintln!("停扫失败（{err}），保留已收到的结果");
    }
    if matches.is_empty()
        && args.command != Command::Scan
        && let Some(name) = target.filter(|n| is_se_name(n))
    {
        eprintln!("尚未收到 {name} 的广播，继续等待最多 60 秒…");
        let device = BleDevice::request_with_timeout(
            DeviceFilter::new().with_name(name),
            Duration::from_secs(60),
        )
        .await?;
        return connect_scanned(device, args, report).await;
    }
    ensure!(!matches.is_empty(), "未发现 Keep SE，请检查距离和手机连接");
    if args.command == Command::Scan {
        for (id, (_, record)) in matches {
            if let Some(record) = record {
                report.record(
                    &id,
                    "advertisement",
                    &record.measurement(&args.user()),
                    !args.json,
                );
            }
        }
        ensure!(!report.measurements.is_empty(), "未读到有效广播记录");
        return Ok(());
    }
    ensure!(matches.len() == 1, "附近有多台秤，请指定设备 ID");
    let (device, _) = matches.into_values().next().context("未发现 Keep SE")?;
    connect_scanned(device.into_device(), args, report).await
}

async fn connect_scanned(mut device: BleDevice, args: &Args, report: &mut Report) -> Result<()> {
    if let Err(err) = timeout(CONNECT_TIMEOUT, device.connect())
        .await
        .map_err(|_| BleError::Timeout)
        .and_then(|result| result)
    {
        let _ = timeout(Duration::from_secs(5), device.disconnect()).await;
        return Err(err.into());
    }
    run_connected(device, args, report).await
}

async fn run_connected(mut device: BleDevice, args: &Args, report: &mut Report) -> Result<()> {
    let result = run_session(&mut device, args, report).await;
    let cleanup = timeout(Duration::from_secs(5), device.disconnect()).await;
    result?;
    cleanup??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_connection_only_for_gatt_with_id() {
        let id = "00000000-0000-0000-0000-000000000001";
        for command in ["history", "info", "listen"] {
            let args = Args::try_parse_from(["scale", command, id]).unwrap();
            assert_eq!(direct_id(&args), Some(id));
            let args = Args::try_parse_from(["scale", command, "Keep_SE_01"]).unwrap();
            assert_eq!(direct_id(&args), None);
            let args = Args::try_parse_from(["scale", command]).unwrap();
            assert_eq!(direct_id(&args), None);
        }
        assert_eq!(
            direct_id(&Args::try_parse_from(["scale", "scan", id]).unwrap()),
            None
        );
    }

    #[test]
    fn repeated_advertisements_keep_latest_record() {
        let mut latest = None;
        for time in [2, 2, 1, 3, 1] {
            remember(
                &mut latest,
                se::Record::parse(&[0, 0, 0, time, 1, 2, 0, 0, 0, 0, 0, 0]).unwrap(),
            );
        }
        assert_eq!(latest.unwrap().sample.device_time, 3);
    }

    #[test]
    fn args_reject_invalid_or_future_profiles() {
        assert!(Args::try_parse_from(["scale", "history", "--birth", "2001-02-29"]).is_err());
        assert!(Args::try_parse_from(["scale", "--birth", "2999-02-28"]).is_err());
        assert!(Args::try_parse_from(["scale", "--height", "89"]).is_err());
        assert!(Args::try_parse_from(["scale", "--gender", "x"]).is_err());
        let args = Args::try_parse_from(["scale"]).unwrap();
        assert_eq!(args.command, Command::Scan);
        assert_eq!(args.user(), UserProfile::default());
    }

    #[test]
    fn local_history_estimates_and_exports_json_and_idempotent_csv() -> Result<()> {
        let args = Args::try_parse_from([
            "scale",
            "history",
            "Keep_SE_01",
            "--height",
            "168",
            "--birth",
            "1997-05-20",
            "--gender",
            "male",
            "--json",
        ])?;
        let mut session = se::history_session(args.user());
        use openscale_protocol::{GattScaleSession, ProtocolInput as I, uuid16};
        session.handle(I::Connected { now_unix_secs: 0 });
        let a = session.handle(I::Notification {
            service: uuid16(255),
            characteristic: uuid16(0xff01),
            data: vec![
                2, 83, 32, 0, 12, 128, 0x65, 0, 0, 1, 0x42, 0x7c, 0x5e, 0x25, 0x5a, 0x26, 0x27,
                0xda,
            ],
        });
        let A::EmitCachedMeasurement(m) = &a[1] else {
            panic!("missing measurement")
        };
        let mut report = Report::default();
        report.record("test,device", "history", m, false);
        let json: serde_json::Value = serde_json::from_str(&serde_json::to_string(&report)?)?;
        let row = &json["measurements"][0];
        assert_eq!(row["body_fat_percent"], 29.5);
        assert_eq!(row["impedance_100_khz_ohm"], 478.0);
        assert_eq!(row["muscle_kg"], 57.0);
        assert!(row["heart_rate_bpm"].is_null());

        let path = std::env::temp_dir().join(format!(
            "openscale-{}-{}.csv",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        assert_eq!(report.archive(&path)?, 1);
        assert_eq!(report.archive(&path)?, 0);
        let mut other = m.clone();
        other.timestamp_unix_secs = Some(0x65000002);
        other.composition = None;
        report.record("test,device", "history", &other, false);
        assert_eq!(report.archive(&path)?, 1);
        let mut csv = csv::Reader::from_path(&path)?;
        let col = csv
            .headers()?
            .iter()
            .position(|c| c == "body_fat_percent")
            .unwrap();
        let rows = csv.records().collect::<Result<Vec<_>, _>>()?;
        assert_eq!(rows.len(), 2);
        assert_eq!(&rows[0][0], "test,device");
        assert_eq!(&rows[0][col], "29.5");
        assert_eq!(&rows[1][col], "");
        std::fs::write(&path, "unrelated,data\n")?;
        assert!(report.archive(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path)?, "unrelated,data\n");
        std::fs::remove_file(path)?;
        Ok(())
    }
}
