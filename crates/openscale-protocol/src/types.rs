use crate::{Date, Uuid};

pub const fn uuid16(short: u16) -> Uuid {
    Uuid::from_u128(((short as u128) << 96) | 0x0000_0000_0000_1000_8000_0080_5f9b_34fb)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gender {
    Female,
    Male,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UserProfile {
    pub height_cm: Option<u16>,
    /// Age at measurement, when known. Takes precedence over a derived age.
    pub age: Option<u8>,
    pub birth_date: Option<Date>,
    pub gender: Option<Gender>,
    pub athlete: Option<bool>,
}

impl UserProfile {
    pub(crate) fn age_at(&self, seconds: Option<u64>) -> Option<u8> {
        self.age.or_else(|| {
            let birth = self.birth_date?;
            let date = time::OffsetDateTime::from_unix_timestamp(seconds?.try_into().ok()?)
                .ok()?
                .date();
            let before = (date.month(), date.day()) < (birth.month(), birth.day());
            (date.year() - birth.year() - i32::from(before))
                .try_into()
                .ok()
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BioimpedanceReading {
    /// None for a device-specific reading with no identified frequency.
    pub frequency_khz: Option<u16>,
    pub impedance_ohm: f32,
    pub phase_angle_deg: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Measurement {
    pub weight_kg: f32,
    pub heart_rate_bpm: Option<u8>,
    /// None for a live measurement without a device timestamp.
    pub timestamp_unix_secs: Option<u64>,
    pub bioimpedance: Vec<BioimpedanceReading>,
    pub composition: Option<BodyComposition>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CompositionSource {
    DeviceReported,
    LocalEstimated { algorithm: &'static str },
}

/// Missing metrics are None. Some(0) represents a reported or calculated zero.
#[derive(Debug, Clone, PartialEq)]
pub struct BodyComposition {
    pub source: CompositionSource,
    pub body_fat_kg: Option<f32>,
    pub body_fat_percent: Option<f32>,
    pub fat_free_mass_kg: Option<f32>,
    pub water_percent: Option<f32>,
    pub bone_kg: Option<f32>,
    pub muscle_kg: Option<f32>,
    pub muscle_percent: Option<f32>,
    pub skeletal_muscle_kg: Option<f32>,
    pub skeletal_muscle_percent: Option<f32>,
    pub subcutaneous_fat_kg: Option<f32>,
    pub subcutaneous_fat_percent: Option<f32>,
    pub protein_percent: Option<f32>,
    pub visceral_fat_level: Option<i32>,
    pub basal_metabolic_rate_kcal: Option<i32>,
    pub body_age: Option<i32>,
    pub bmi22_reference_weight_kg: Option<f32>,
}

impl BodyComposition {
    /// Start with no metrics and fill only those provided by the source.
    pub fn new(source: CompositionSource) -> Self {
        Self {
            source,
            body_fat_kg: None,
            body_fat_percent: None,
            fat_free_mass_kg: None,
            water_percent: None,
            bone_kg: None,
            muscle_kg: None,
            muscle_percent: None,
            skeletal_muscle_kg: None,
            skeletal_muscle_percent: None,
            subcutaneous_fat_kg: None,
            subcutaneous_fat_percent: None,
            protein_percent: None,
            visceral_fat_level: None,
            basal_metabolic_rate_kcal: None,
            body_age: None,
            bmi22_reference_weight_kg: None,
        }
    }
}
