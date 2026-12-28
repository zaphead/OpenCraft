//! Lighting quality: presets from Potato (the cheap forward renderer) to
//! Ultra, plus individual toggles for each heavy technique.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Preset {
    Potato,
    Low,
    Medium,
    High,
    Ultra,
    Custom,
}

impl Preset {
    pub const ALL: [Preset; 5] = [Preset::Potato, Preset::Low, Preset::Medium, Preset::High, Preset::Ultra];

    /// The next preset when cycling; Custom continues from Potato.
    pub fn next(self) -> Self {
        match self {
            Preset::Potato => Preset::Low,
            Preset::Low => Preset::Medium,
            Preset::Medium => Preset::High,
            Preset::High => Preset::Ultra,
            Preset::Ultra | Preset::Custom => Preset::Potato,
        }
    }

    /// One line on what the preset does, for the settings page.
    pub fn blurb(self) -> &'static str {
        match self {
            Preset::Potato => "Classic flood-fill light only. Fastest.",
            Preset::Low => "Adds HDR, glow and eye adaptation.",
            Preset::Medium => "Adds ray-traced sun and moon shadows.",
            Preset::High => "Adds torch shadows and light shafts.",
            Preset::Ultra => "Full-resolution tracing, finer light shafts.",
            Preset::Custom => "Your own mix of the options below.",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Preset::Potato => "Potato",
            Preset::Low => "Low",
            Preset::Medium => "Medium",
            Preset::High => "High",
            Preset::Ultra => "Ultra",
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
    /// Render in high dynamic range, then tonemap.
    pub hdr: bool,
    /// Bright light bleeds a soft glow (needs HDR).
    pub bloom: bool,
    /// Eyes adjust to the dark and to bright daylight (needs HDR).
    pub auto_exposure: bool,
    /// Ray-traced sun and moon shadows.
    pub sun_shadows: bool,
    /// Ray-traced shadows from torches and other lights near you.
    pub torch_shadows: bool,
    /// A light-emitting block in your hand lights its surroundings.
    pub held_light: bool,
    pub shafts: Shafts,
    /// Trace lighting for every pixel instead of every fourth.
    pub full_res: bool,
}

impl Default for LightingConfig {
    fn default() -> Self {
        Self::preset(Preset::High)
    }
}

impl LightingConfig {
    pub fn preset(p: Preset) -> Self {
        let base = Self {
            preset: p,
            hdr: false,
            bloom: false,
            auto_exposure: false,
            sun_shadows: false,
            torch_shadows: false,
            held_light: true,
            shafts: Shafts::Off,
            full_res: false,
        };
        match p {
            Preset::Potato | Preset::Custom => base,
            Preset::Low => Self { hdr: true, bloom: true, auto_exposure: true, ..base },
            Preset::Medium => Self { sun_shadows: true, ..Self::preset(Preset::Low) },
            Preset::High => Self { torch_shadows: true, shafts: Shafts::Low, ..Self::preset(Preset::Medium) },
            Preset::Ultra => Self { shafts: Shafts::High, full_res: true, ..Self::preset(Preset::High) },
        }
        .with_preset(p)
    }

    fn with_preset(mut self, p: Preset) -> Self {
        self.preset = p;
        self
    }

    /// The matching preset, or Custom.
    pub fn detect_preset(mut self) -> Self {
        self.preset = Preset::ALL
            .into_iter()
            .find(|p| Self { preset: *p, ..self } == Self::preset(*p))
            .unwrap_or(Preset::Custom);
        self
    }

    /// Settings as rendered: techniques that need HDR turn it on.
    pub fn effective(mut self) -> Self {
        if self.traces() || self.bloom || self.auto_exposure {
            self.hdr = true;
        }
        if !self.hdr {
            self.bloom = false;
            self.auto_exposure = false;
        }
        self
    }

    /// Keeps options consistent after `changed_hdr` flipped HDR or another
    /// option changed: turning HDR off turns off everything that needs it,
    /// and turning one of those on turns HDR on. Then re-detects the preset.
    pub fn resolve(mut self, changed_hdr: bool) -> Self {
        if changed_hdr && !self.hdr {
            self.bloom = false;
            self.auto_exposure = false;
            self.sun_shadows = false;
            self.torch_shadows = false;
            self.shafts = Shafts::Off;
            self.full_res = false;
        } else if self.traces() || self.bloom || self.auto_exposure {
            self.hdr = true;
        }
        self.detect_preset()
    }

    /// Lighting is resolved in a separate pass over a G-buffer.
    pub fn deferred(&self) -> bool {
        self.sun_shadows || self.torch_shadows
    }

    /// Something ray-traces against the voxel grid.
    pub fn traces(&self) -> bool {
        self.deferred() || self.shafts != Shafts::Off
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_keeps_dependencies_consistent() {
        // HDR off takes everything that needs it with it: that's Potato.
        let off = LightingConfig { hdr: false, ..LightingConfig::preset(Preset::Ultra) }.resolve(true);
        assert_eq!(off.preset, Preset::Potato);
        // Turning on a traced option turns HDR back on.
        let on = LightingConfig { sun_shadows: true, ..LightingConfig::preset(Preset::Potato) }.resolve(false);
        assert!(on.hdr);
        assert_eq!(on.preset, Preset::Custom);
        // Cycling reaches every preset and comes back round.
        let mut p = Preset::Custom;
        for _ in 0..5 {
            p = p.next();
        }
        assert_eq!(p, Preset::Ultra);
        assert_eq!(p.next(), Preset::Potato);
    }

    #[test]
    fn presets_round_trip_and_custom_is_detected() {
        for p in Preset::ALL {
            assert_eq!(LightingConfig::preset(p).detect_preset().preset, p);
        }
        let mut c = LightingConfig::preset(Preset::Medium);
        c.torch_shadows = true;
        assert_eq!(c.detect_preset().preset, Preset::Custom);
    }

    #[test]
    fn heavy_techniques_imply_hdr() {
        let c = LightingConfig { hdr: false, ..LightingConfig::preset(Preset::Medium) }.effective();
        assert!(c.hdr && c.deferred());
        let p = LightingConfig::preset(Preset::Potato).effective();
        assert!(!p.hdr && !p.traces() && p.held_light);
    }
}
