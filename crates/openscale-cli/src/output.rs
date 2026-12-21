use anyhow::{Result, ensure};
use openscale_protocol::{CompositionSource, Measurement};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs::OpenOptions,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

#[derive(Default, Serialize)]
pub struct Report {
    pub battery_percent: Option<u8>,
    pub device_time: Option<u64>,
    pub device_info: Vec<String>,
    pub measurements: Vec<Row>,
}

// A flat schema keeps JSON and CSV names, units and missing values consistent.
#[derive(Serialize)]
pub struct Row {
    device_id: String,
    timestamp_unix_secs: Option<u64>,
    weight_kg: f32,
    kind: &'static str,
    heart_rate_bpm: Option<u8>,
    impedance_50_khz_ohm: Option<f32>,
    impedance_100_khz_ohm: Option<f32>,
    source: Option<&'static str>,
    body_fat_kg: Option<f32>,
    body_fat_percent: Option<f32>,
    fat_free_mass_kg: Option<f32>,
    water_percent: Option<f32>,
    bone_kg: Option<f32>,
    muscle_kg: Option<f32>,
    muscle_percent: Option<f32>,
    skeletal_muscle_kg: Option<f32>,
    skeletal_muscle_percent: Option<f32>,
    subcutaneous_fat_kg: Option<f32>,
    subcutaneous_fat_percent: Option<f32>,
    protein_percent: Option<f32>,
    visceral_fat_level: Option<i32>,
    basal_metabolic_rate_kcal: Option<i32>,
    body_age: Option<i32>,
    bmi22_reference_weight_kg: Option<f32>,
}

impl Report {
    pub fn record(&mut self, id: &str, kind: &'static str, m: &Measurement, print: bool) {
        let c = m.composition.as_ref();
        let impedance = |khz| {
            m.bioimpedance
                .iter()
                .find(|z| z.frequency_khz == Some(khz))
                .map(|z| z.impedance_ohm)
        };
        let row = Row {
            device_id: id.into(),
            timestamp_unix_secs: m.timestamp_unix_secs,
            weight_kg: m.weight_kg,
            kind,
            heart_rate_bpm: m.heart_rate_bpm,
            impedance_50_khz_ohm: impedance(50),
            impedance_100_khz_ohm: impedance(100),
            source: c.map(|v| match v.source {
                CompositionSource::LocalEstimated { algorithm } => algorithm,
                CompositionSource::DeviceReported => "device",
                _ => "unknown",
            }),
            body_fat_kg: c.and_then(|v| v.body_fat_kg),
            body_fat_percent: c.and_then(|v| v.body_fat_percent),
            fat_free_mass_kg: c.and_then(|v| v.fat_free_mass_kg),
            water_percent: c.and_then(|v| v.water_percent),
            bone_kg: c.and_then(|v| v.bone_kg),
            muscle_kg: c.and_then(|v| v.muscle_kg),
            muscle_percent: c.and_then(|v| v.muscle_percent),
            skeletal_muscle_kg: c.and_then(|v| v.skeletal_muscle_kg),
            skeletal_muscle_percent: c.and_then(|v| v.skeletal_muscle_percent),
            subcutaneous_fat_kg: c.and_then(|v| v.subcutaneous_fat_kg),
            subcutaneous_fat_percent: c.and_then(|v| v.subcutaneous_fat_percent),
            protein_percent: c.and_then(|v| v.protein_percent),
            visceral_fat_level: c.and_then(|v| v.visceral_fat_level),
            basal_metabolic_rate_kcal: c.and_then(|v| v.basal_metabolic_rate_kcal),
            body_age: c.and_then(|v| v.body_age),
            bmi22_reference_weight_kg: c.and_then(|v| v.bmi22_reference_weight_kg),
        };
        if print {
            row.print();
        }
        self.measurements.push(row);
    }

    pub fn archive(&self, path: &Path) -> Result<usize> {
        if self.measurements.is_empty() {
            return Ok(0);
        }
        let mut w = csv::Writer::from_writer(Vec::new());
        for r in &self.measurements {
            w.serialize(r)?;
        }
        let data = w.into_inner()?;
        let mut rows = csv::Reader::from_reader(data.as_slice());
        let header = rows.headers()?.clone();
        let mut options = OpenOptions::new();
        options.read(true).append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path)?;
        file.lock()?;
        let mut seen = HashSet::new();
        let key = |r: &csv::StringRecord| (r[0].to_owned(), r[1].to_owned(), r[2].to_owned());
        let empty = file.metadata()?.len() == 0;
        if !empty {
            let mut existing = csv::Reader::from_reader(&file);
            ensure!(
                existing.headers()? == &header,
                "CSV 表头与当前格式不匹配，已停止追加"
            );
            for r in existing.records() {
                seen.insert(key(&r?));
            }
            let mut last = [0];
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                file.write_all(b"\n")?;
            }
        }
        let mut out = csv::Writer::from_writer(file);
        if empty {
            out.write_record(&header)?;
        }
        let mut count = 0;
        for row in rows.records() {
            let row = row?;
            if row[1].is_empty() || seen.insert(key(&row)) {
                out.write_record(&row)?;
                count += 1;
            }
        }
        out.flush()?;
        Ok(count)
    }
}

impl Row {
    fn print(&self) {
        let label = match self.kind {
            "advertisement" => "广播记录",
            "history" => "历史记录",
            _ => "秤已保存",
        };
        print!("{label} {:.2} kg", self.weight_kg);
        if let Some(t) = self.timestamp_unix_secs {
            print!("  时间戳 {t}");
        }
        println!();
        for (band, z) in [
            (50, self.impedance_50_khz_ohm),
            (100, self.impedance_100_khz_ohm),
        ] {
            if let Some(z) = z {
                println!("  阻抗 {band} kHz  {z} Ω");
            }
        }
        if let Some(source) = self.source {
            println!("  体成分  {source}");
        }
        for (name, value, unit) in [
            ("脂肪量", self.body_fat_kg, "kg"),
            ("体脂率", self.body_fat_percent, "%"),
            ("去脂体重", self.fat_free_mass_kg, "kg"),
            ("水分", self.water_percent, "%"),
            ("骨量", self.bone_kg, "kg"),
            ("肌肉量", self.muscle_kg, "kg"),
            ("肌肉率", self.muscle_percent, "%"),
            ("骨骼肌量", self.skeletal_muscle_kg, "kg"),
            ("骨骼肌率", self.skeletal_muscle_percent, "%"),
            ("皮下脂肪量", self.subcutaneous_fat_kg, "kg"),
            ("皮下脂肪率", self.subcutaneous_fat_percent, "%"),
            ("蛋白质", self.protein_percent, "%"),
            ("BMI 22 参考体重", self.bmi22_reference_weight_kg, "kg"),
        ] {
            if let Some(x) = value {
                println!("  {name}  {x:.1} {unit}");
            }
        }
        for (name, value, unit) in [
            ("内脏脂肪等级", self.visceral_fat_level, ""),
            ("基础代谢", self.basal_metabolic_rate_kcal, "kcal"),
            ("身体年龄", self.body_age, "岁"),
        ] {
            if let Some(x) = value {
                println!("  {name}  {x} {unit}");
            }
        }
    }
}
