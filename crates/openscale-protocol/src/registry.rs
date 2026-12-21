use crate::{
    BroadcastDecoder, GattScaleSession, ProtocolError, SessionContext, Uuid,
    broadcast::Parser,
    models::{
        advertising,
        keep::{s3, se},
    },
};
use std::collections::BTreeMap;

#[derive(Default, Debug, Clone)]
pub struct DeviceInfo {
    pub name: Option<String>,
    pub services: Vec<Uuid>,
    pub manufacturer_data: BTreeMap<u16, Vec<u8>>,
    pub service_data: BTreeMap<Uuid, Vec<u8>>,
}
#[derive(Default, Debug, Clone)]
pub struct GattCharacteristic {
    pub uuid: Uuid,
    pub read: bool,
    pub write: bool,
    pub write_without_response: bool,
    pub notify: bool,
    pub indicate: bool,
}
#[derive(Default, Debug, Clone)]
pub struct GattProfile {
    pub services: BTreeMap<Uuid, Vec<GattCharacteristic>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkMode {
    Gatt,
    Broadcast,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchConfidence {
    Exact,
    Heuristic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelMatch {
    pub model_id: &'static str,
    pub display_name: &'static str,
    pub link_mode: LinkMode,
    pub confidence: MatchConfidence,
}

/// Scan hints in the canonical device spelling. Host filters such as Web
/// Bluetooth match names and prefixes case-sensitively. Keep S3 and SE
/// detection ignores ASCII case, so a narrow filter can miss variants.
#[derive(Debug, Clone, Copy)]
pub struct DeviceFilterSpec {
    pub name: Option<&'static str>,
    pub name_prefix: Option<&'static str>,
    pub advertised_services: &'static [Uuid],
    pub optional_services: &'static [Uuid],
}

type Factory = fn(SessionContext) -> Result<Box<dyn GattScaleSession>, ProtocolError>;
pub(crate) enum Driver {
    Gatt {
        confirm: fn(&GattProfile) -> bool,
        factory: Factory,
    },
    Broadcast(Parser),
}

pub struct ModelDescriptor {
    pub model_id: &'static str,
    pub display_name: &'static str,
    pub link_mode: LinkMode,
    pub required_profile_fields: &'static [&'static str],
    pub(crate) filter: DeviceFilterSpec,
    pub(crate) detect: fn(&DeviceInfo) -> Option<MatchConfidence>,
    pub(crate) driver: Driver,
}

impl std::fmt::Debug for ModelDescriptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelDescriptor")
            .field("model_id", &self.model_id)
            .field("display_name", &self.display_name)
            .field("link_mode", &self.link_mode)
            .finish_non_exhaustive()
    }
}

impl ModelDescriptor {
    pub fn filter_spec(&self) -> DeviceFilterSpec {
        self.filter
    }
    /// Checks GATT structure only. Never resolves an ambiguous model selection.
    pub fn confirm_gatt(&self, profile: &GattProfile) -> bool {
        matches!(self.driver,Driver::Gatt{confirm,..} if confirm(profile))
    }

    /// Start a single broadcast weigh-in. GATT models return [`ProtocolError::UnsupportedModel`].
    pub fn create_decoder(&self) -> Result<BroadcastDecoder, ProtocolError> {
        match self.driver {
            Driver::Broadcast(parse) => Ok(BroadcastDecoder::new(parse)),
            Driver::Gatt { .. } => Err(ProtocolError::UnsupportedModel),
        }
    }
    pub fn create_session(
        &self,
        context: SessionContext,
    ) -> Result<Box<dyn GattScaleSession>, ProtocolError> {
        match self.driver {
            Driver::Gatt { factory, .. } => factory(context),
            Driver::Broadcast(_) => Err(ProtocolError::UnsupportedModel),
        }
    }
}

#[derive(Debug)]
pub struct ModelRegistry;
impl ModelRegistry {
    pub fn models() -> &'static [ModelDescriptor] {
        static MODELS: &[ModelDescriptor] = &[
            s3::DESCRIPTOR,
            se::DESCRIPTOR,
            advertising::PICOOC,
            advertising::YUNMAI,
            advertising::QN,
            advertising::SINOCARE,
            advertising::IFIT,
            advertising::MI_V1,
            advertising::MI_V2,
        ];
        MODELS
    }
    pub fn get(id: &str) -> Option<&'static ModelDescriptor> {
        Self::models().iter().find(|m| m.model_id == id)
    }
    pub fn detect(device: &DeviceInfo) -> Vec<ModelMatch> {
        let mut matches: Vec<_> = Self::models()
            .iter()
            .filter_map(|m| {
                Some(ModelMatch {
                    model_id: m.model_id,
                    display_name: m.display_name,
                    link_mode: m.link_mode,
                    confidence: (m.detect)(device)?,
                })
            })
            .collect();
        matches.sort_by_key(|m| m.confidence);
        matches
    }
}
