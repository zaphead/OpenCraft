//! Lighting quality. Sun, moon and torch shadows are part of the game, so
//! every setting draws them; what can be turned off is only there to look
//! nice.

use serde::{Deserialize, Serialize};

// The aliases are what settings files called presets before there were two.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Preset {
    #[serde(alias = "Potato", alias = "Low", alias = "Medium")]
    Fast,
    #[serde(alias = "High", alias = "Ultra")]
    Fancy,
    Custom,
}

impl Preset {
    pub const ALL: [Preset; 2] = [Preset::Fast, Preset::Fancy];

    /// The other preset; Custom continues from Fast.
    pub fn next(self) -> Self {
        match self {
            Preset::Fast => Preset::Fancy,
            Preset::Fancy | Preset::Custom => Preset::Fast,
        }
    }

    /// One line on what the preset does, for the settings page.
    pub fn blurb(self) -> &'static str {
        match self {
            Preset::Fast => "Real shadows from the sun, moon and every flame.",
            Preset::Fancy => "Adds light rays through the trees, glow and distant grass.",
            Preset::Custom => "Your own mix of the options below.",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Preset::Fast => "Fast",
            Preset::Fancy => "Fancy",
            Preset::Custom => "Custom",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shafts {
    Off,
    Low,
    High,
}

impl Shafts {
    pub fn label(self) -> &'static str {
        match self {
            Shafts::Off => "Off",
            Shafts::Low => "Low",
            Shafts::High => "High",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Shafts::Off => Shafts::Low,
            Shafts::Low => Shafts::High,
            Shafts::High => Shafts::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LightingConfig {
    pub preset: Preset,
    /// Bright light bleeds a soft glow.
    pub bloom: bool,
    /// Eyes adjust to the dark and to bright daylight.
    pub auto_exposure: bool,
    /// Grass and flowers are drawn twice as far off.
    pub far_plants: bool,
    pub shafts: Shafts,
    /// Trace lighting for every pixel instead of every fourth.
    pub full_res: bool,
}

impl Default for LightingConfig {
    fn default() -> Self {
        Self::preset(Preset::Fancy)
    }
}

impl LightingConfig {
    pub fn preset(p: Preset) -> Self {
        let fancy = p == Preset::Fancy;
        Self {
            preset: p,
            bloom: fancy,
            auto_exposure: true,
            far_plants: fancy,
            shafts: if fancy { Shafts::Low } else { Shafts::Off },
            full_res: false,
        }
    }

    /// The matching preset, or Custom.
    pub fn detect_preset(mut self) -> Self {
        self.preset = Preset::ALL
            .into_iter()
            .find(|p| Self { preset: *p, ..self } == Self::preset(*p))
            .unwrap_or(Preset::Custom);
        self
    }

    /// As read from a settings file, where a preset's name counts for more
    /// than the options it stood for when the file was written.
    pub fn loaded(self) -> Self {
        if self.preset == Preset::Custom { self.detect_preset() } else { Self::preset(self.preset) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_round_trip_and_custom_is_detected() {
        for p in Preset::ALL {
            assert_eq!(LightingConfig::preset(p).detect_preset().preset, p);
        }
        let c = LightingConfig { full_res: true, ..LightingConfig::preset(Preset::Fancy) };
        assert_eq!(c.detect_preset().preset, Preset::Custom);
        assert_eq!(Preset::Custom.next(), Preset::Fast);
        assert_eq!(Preset::Fast.next().next(), Preset::Fast);
    }

    #[test]
    fn older_settings_files_still_load() {
        let old = |name: &str, bloom: bool| {
            let text = format!(
                r#"{{"preset":"{name}","hdr":true,"bloom":{bloom},"auto_exposure":false,"sun_shadows":false,"torch_shadows":false,"held_light":true,"shafts":"Off","full_res":false}}"#
            );
            serde_json::from_str::<LightingConfig>(&text).unwrap().loaded()
        };
        assert_eq!(old("Potato", false), LightingConfig::preset(Preset::Fast));
        assert_eq!(old("Ultra", true), LightingConfig::preset(Preset::Fancy));
        let custom = old("Custom", true);
        assert!(custom.preset == Preset::Custom && custom.bloom && !custom.auto_exposure);
    }
}
