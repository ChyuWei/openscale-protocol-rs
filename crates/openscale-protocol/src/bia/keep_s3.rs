// SPDX-License-Identifier: GPL-3.0-or-later
// Port of KeepS3BodyComposition.kt, Copyright (C) 2026 openScale contributors.
//! Offline estimates using the BHKeep two-leg model. Keep the reference
//! operation order, f32 precision and integer truncation at each stage.
use crate::{BodyComposition, CompositionSource, Gender, Measurement, UserProfile};

pub fn calculate(user: &UserProfile, m: &Measurement) -> Option<BodyComposition> {
    let age = i32::from(user.age_at(m.timestamp_unix_secs)?);
    let height = i32::from(user.height_cm?);
    let male = user.gender? == Gender::Male;
    let athlete = user.athlete.unwrap_or(false);
    if !(6..=99).contains(&age)
        || !(90..=220).contains(&height)
        || !(10.0..=200.0).contains(&m.weight_kg)
    {
        return None;
    }
    let band = |khz| {
        let z = m
            .bioimpedance
            .iter()
            .find(|r| r.frequency_khz == Some(khz))?
            .impedance_ohm;
        (200.0..=1200.0).contains(&z).then_some(z as i32)
    };
    let z = ((band(50)? + band(100)?) / 2) as f32;
    let w = (m.weight_kg * 10.) as i32;
    let weight = w as f32;
    let a = age as f32;
    let h = height as f32;
    let square = height * height;
    let bmi = (w * 10000 / square) as f32;

    let raw = square as f32 * 9.058 / 10000. + 12.226 + weight * 0.032 - z * 0.0068 - a * 0.0542;
    let mut lean = raw
        - if male {
            0.8
        } else if age < 50 {
            9.25
        } else {
            7.25
        };
    if male {
        lean *= 1.05;
        if z / h < 2.6 {
            lean *= 1.03
        } else {
            lean *= 0.96;
            if w < 610 {
                lean *= 0.97
            }
            if height > 170 {
                lean *= 0.98
            }
        }
    } else {
        lean *= 1.02;
        if w < 500 {
            lean *= 1.02
        }
        if w > 600 {
            lean *= 0.96
        }
        if height > 160 {
            lean *= 1.03
        }
    }
    let mut fat = weight / 10. - lean;
    if athlete {
        fat = if male {
            fat * 0.778 - 0.93
        } else {
            fat * 0.992 - 1.5
        }
    }
    let fat_rate = ((fat * 10000. / weight) as i32).clamp(50, 750);
    let fat_mass = fat_rate * w / 1000;
    let ffm = w - fat_mass;
    let base = (1000 - fat_rate) * 7 / 10;
    let mut water = base * if base > 500 { 98 } else { 102 } / 100;
    if athlete {
        water =
            (water as f32 * if male { 0.996 } else { 0.985 } + if male { 4. } else { 9. }) as i32
    }
    water = water.max(350);
    let mut bone = (raw * 0.5158 - if male { 1.802 } else { 2.4569 }) as i32;
    bone += if bone > 22 { 1 } else { -1 };
    if athlete {
        bone += if bone < 20 {
            1
        } else if bone < 30 {
            2
        } else {
            3
        }
    }
    let mut bmr = if male {
        weight * 1.4916 + 877.8 - h * 0.726 - a * 8.976
    } else {
        weight * 1.0204 + 864.6 - h * 0.3934 - a * 6.204
    } as i32;
    if athlete {
        bmr = (bmr as f32 * 1.16 - 149.) as i32
    }
    let muscle = (ffm - bone).max(0);
    let skeletal = (((water * w / 1000) as f32 * 0.832 - 27.354) as i32).max(0);
    let protein = (((1000 - fat_rate) as f32 - water as f32 * 1.08 - bone as f32 * 1000. / weight)
        as i32)
        .clamp(20, 300);
    let mut sub = (z * 0.031 + bmi * 0.94 + a * 1.049 - 210.772).clamp(10., 300.) * -9.4 / 34.
        + fat_mass as f32;
    if athlete {
        sub *= 0.85
    }
    let sub_rate = ((sub * 1000. / weight) as i32).clamp(10, 600);
    let tenths = |n: i32| n as f32 / 10.;
    Some(BodyComposition {
        source: CompositionSource::LocalEstimated {
            algorithm: "BHKeep_2023-03-30",
        },
        body_fat_kg: Some(tenths(fat_mass)),
        body_fat_percent: Some(tenths(fat_rate)),
        fat_free_mass_kg: Some(tenths(ffm)),
        water_percent: Some(tenths(water)),
        bone_kg: Some(tenths(bone)),
        muscle_kg: Some(tenths(muscle)),
        muscle_percent: Some(tenths((muscle as f32 * 1000. / weight) as i32)),
        skeletal_muscle_kg: Some(tenths(skeletal)),
        skeletal_muscle_percent: Some(skeletal as f32 * 100. / weight),
        subcutaneous_fat_kg: Some(tenths(sub_rate * w / 1000)),
        subcutaneous_fat_percent: Some(tenths(sub_rate)),
        protein_percent: Some(tenths(protein)),
        visceral_fat_level: Some(visceral(male, athlete, a, h, weight)),
        basal_metabolic_rate_kcal: Some(bmr.max(500)),
        body_age: Some(body_age(age, bmi)),
        bmi22_reference_weight_kg: Some(tenths((square as f32 * 0.022) as i32)),
    })
}

fn body_age(age: i32, bmi: f32) -> i32 {
    let first = ((age as f32 + 28.428 - bmi * 0.1428) as i32).clamp(age - 5, age + 5) as f32;
    let second = ((bmi * 0.1724 + age as f32 - 34.931) as i32).clamp(age - 8, age + 8) as f32;
    let result = if bmi < 30. {
        first * 0.6 + second * 0.4
    } else {
        first * 0.4 + second * 0.6
    };
    (result as i32).clamp(6, 99)
}

fn visceral(male: bool, athlete: bool, a: f32, h: f32, w: f32) -> i32 {
    let mut v = if male {
        if w * 0.16 + 63. > h {
            w * 30.5 / (h * h * 0.0826 - h * 0.4 + 48.) - 2.9 + a * 0.15
        } else {
            (h * -0.0015 + 0.765) * w / 10. - h * 0.143 + a * 0.15 - 5.
        }
    } else if h * 5. - 130. < w {
        w * 50. / (h * h * 0.1158 + h * 1.45 - 144.) - 6. + a * 0.07
    } else {
        (h * -0.0024 + 0.691) * w / 10. - h * 0.027 + a * 0.07 - 10.5
    };
    if athlete {
        v = if v < 2. {
            1.
        } else if v < 10. {
            v - 2.
        } else if v < 20. {
            v * 0.8
        } else {
            v * 0.85
        }
    }
    (v as i32).clamp(1, 50)
}
