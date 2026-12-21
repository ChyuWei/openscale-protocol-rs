// Reference outputs from openScale KeepS3BodyCompositionTest.kt.
// Copyright (C) 2026 openScale contributors, GPL-3.0-or-later.
use Gender::{Female, Male};
use openscale_protocol::{bia::keep_s3::calculate, *};

fn sample(weight_kg: f32, low: f32, high: f32) -> Measurement {
    let bioimpedance = [(100, high), (50, low)]
        .map(|(f, z)| BioimpedanceReading {
            frequency_khz: Some(f),
            impedance_ohm: z,
            phase_angle_deg: None,
        })
        .to_vec();
    Measurement {
        weight_kg,
        bioimpedance,
        ..Default::default()
    }
}

#[test]
fn sdk_outputs_across_profiles() {
    for (gender, age, height, athlete, kg, low, high, expected) in [
        (
            Male,
            26,
            168,
            false,
            85.1,
            506.,
            478.,
            [
                25.1, 29.5, 60., 50.2, 3., 57., 66.9, 32.7, 21.8, 25.7, 12.7, 12., 1791., 28., 62.,
            ],
        ),
        (
            Male,
            26,
            168,
            false,
            85.,
            502.,
            475.,
            [
                24.9, 29.4, 60.1, 50.3, 3., 57.1, 67.1, 32.7, 21.6, 25.5, 12.7, 12., 1790., 28.,
                62.,
            ],
        ),
        (
            Female,
            42,
            168,
            true,
            85.1,
            506.,
            478.,
            [
                32.6, 38.4, 52.5, 44.1, 3.1, 49.4, 58., 28.4, 24.5, 28.9, 10.3, 7., 1481., 44., 62.,
            ],
        ),
        (
            Male,
            30,
            190,
            false,
            60.,
            506.,
            478.,
            [
                3., 5., 57., 65.1, 2.9, 54.1, 90.1, 29.7, 2.7, 4.5, 19.8, 1., 1365., 27., 79.4,
            ],
        ),
        (
            Male,
            30,
            180,
            true,
            70.,
            506.,
            478.,
            [
                8.7, 12.5, 61.3, 60., 3.1, 58.2, 83.1, 32.2, 6.4, 9.2, 18.2, 6., 1615., 30., 71.2,
            ],
        ),
        (
            Female,
            55,
            160,
            false,
            50.,
            506.,
            478.,
            [
                11.4, 22.8, 38.6, 52.9, 1.9, 36.7, 73.4, 19.2, 10.1, 20.2, 16.2, 4., 970., 53.,
                56.3,
            ],
        ),
        (
            Female,
            30,
            150,
            false,
            45.,
            506.,
            478.,
            [
                10.8, 24.2, 34.2, 51.9, 1.8, 32.4, 72., 16.6, 10.1, 22.5, 15.7, 2., 1078., 29.,
                49.5,
            ],
        ),
    ] {
        let user = UserProfile {
            gender: Some(gender),
            age: Some(age),
            height_cm: Some(height),
            athlete: Some(athlete),
            birth_date: None,
        };
        let m = sample(kg, low, high);
        let b = calculate(&user, &m).unwrap();
        assert_eq!(
            [
                b.body_fat_kg.unwrap(),
                b.body_fat_percent.unwrap(),
                b.fat_free_mass_kg.unwrap(),
                b.water_percent.unwrap(),
                b.bone_kg.unwrap(),
                b.muscle_kg.unwrap(),
                b.muscle_percent.unwrap(),
                b.skeletal_muscle_kg.unwrap(),
                b.subcutaneous_fat_kg.unwrap(),
                b.subcutaneous_fat_percent.unwrap(),
                b.protein_percent.unwrap(),
                b.visceral_fat_level.unwrap() as f32,
                b.basal_metabolic_rate_kcal.unwrap() as f32,
                b.body_age.unwrap() as f32,
                b.bmi22_reference_weight_kg.unwrap()
            ],
            expected,
            "{user:?}"
        );
        if age == 26 && kg == 85.1 {
            assert!((b.skeletal_muscle_percent.unwrap() - 38.42538).abs() < 0.001);
        }
        assert!(matches!(b.source, CompositionSource::LocalEstimated { .. }));
    }
}

#[test]
fn age_uses_measurement_date_and_invalid_inputs_are_rejected() {
    let user = UserProfile {
        height_cm: Some(168),
        gender: Some(Male),
        birth_date: Some(Date::from_calendar_date(2000, Month::May, 20).unwrap()),
        ..Default::default()
    };
    let mut m = sample(85.1, 506., 478.);
    assert!(calculate(&user, &m).is_none());
    m.timestamp_unix_secs = Some(1_800_000_000);
    assert_eq!(calculate(&user, &m).unwrap().body_fat_percent, Some(29.5));
    for invalid in [f32::NAN, 199., 1201.] {
        m.bioimpedance[0].impedance_ohm = invalid;
        assert!(calculate(&user, &m).is_none());
    }
    m.bioimpedance.remove(0);
    assert!(calculate(&user, &m).is_none());
}

#[test]
fn partial_device_composition_distinguishes_zero_from_missing() {
    let b = BodyComposition {
        body_fat_percent: Some(0.0),
        water_percent: Some(55.0),
        ..BodyComposition::new(CompositionSource::DeviceReported)
    };
    assert_eq!(b.body_fat_percent, Some(0.0));
    assert_eq!(b.body_fat_kg, None);
    assert_eq!(b.body_age, None);
}
