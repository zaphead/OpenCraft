//! Player settings and key bindings, persisted as JSON in the data folder.
//!
//! Every field has a default and unknown or missing fields are tolerated, so
//! settings files survive upgrades in both directions.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use winit::keyboard::KeyCode;

/// Where OpenCraft keeps settings, worlds and screenshots.
#[derive(Clone, Debug)]
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    pub fn default_root() -> Option<PathBuf> {
        // Worlds are too big for the folder that Windows copies between PCs.
        dirs::data_local_dir().map(|d| d.join("OpenCraft"))
    }
    pub fn settings(&self) -> PathBuf {
        self.root.join("settings.json")
    }
    /// What the game had to say, where there's no terminal to say it in.
    pub fn log(&self) -> PathBuf {
        self.root.join("log.txt")
    }
    /// The servers you know (see `join.rs`), and the key that says who you
    /// are to them.
    pub fn servers(&self) -> PathBuf {
        self.root.join("servers.json")
    }
    pub fn key(&self) -> PathBuf {
        self.root.join("player.key")
    }
    pub fn worlds(&self) -> PathBuf {
        self.root.join("worlds")
    }
    /// New versions on their way in.
    pub fn updates(&self) -> PathBuf {
        self.root.join("updates")
    }
    pub fn screenshots(&self) -> PathBuf {
        self.root.join("screenshots")
    }
}

/// Something the player can bind to a key or mouse button.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Action {
    Forward,
    Back,
    Left,
    Right,
    Jump,
    Sprint,
    Sneak,
    ToggleFly,
    Attack,
    Use,
    PickBlock,
    Inventory,
    Drop,
    GetOut,
    Chat,
    Command,
    PlayerList,
    ToggleSpectator,
    ToggleHud,
    Screenshot,
    ToggleDebug,
    Fullscreen,
    CycleCamera,
    SwapShoulder,
    Guide,
    ZoomIn,
    ZoomOut,
    LockCannon,
    Zoom,
    FireBag,
    Help,
}

impl Action {
    pub const ALL: [Action; 31] = [
        Action::Forward,
        Action::Back,
        Action::Left,
        Action::Right,
        Action::Jump,
        Action::Sprint,
        Action::Sneak,
        Action::ToggleFly,
        Action::Attack,
        Action::Use,
        Action::PickBlock,
        Action::Drop,
        Action::Inventory,
        Action::Guide,
        Action::Help,
        Action::Zoom,
        Action::CycleCamera,
        Action::SwapShoulder,
        Action::GetOut,
        Action::LockCannon,
        Action::FireBag,
        Action::ZoomIn,
        Action::ZoomOut,
        Action::Chat,
        Action::Command,
        Action::PlayerList,
        Action::ToggleHud,
        Action::Screenshot,
        Action::Fullscreen,
        Action::ToggleSpectator,
        Action::ToggleDebug,
    ];

    /// The part of the list of controls it begins, if it's the first of one.
    pub fn heading(self) -> Option<&'static str> {
        Some(match self {
            Action::Forward => "Moving",
            Action::Attack => "Hands and items",
            Action::Zoom => "View",
            Action::GetOut => "Vehicles and cannons",
            Action::Chat => "Chat",
            Action::ToggleHud => "Other",
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Action::Forward => "Forward",
            Action::Back => "Back",
            Action::Left => "Left",
            Action::Right => "Right",
            Action::Jump => "Jump / fly up",
            Action::Sprint => "Sprint",
            Action::Sneak => "Sneak / fly down",
            Action::ToggleFly => "Toggle flying",
            Action::Attack => "Break / attack",
            Action::Use => "Place / use",
            Action::PickBlock => "Pick block",
            Action::Drop => "Drop item",
            Action::Inventory => "Inventory",
            Action::Guide => "Field guide",
            Action::Help => "Show controls",
            Action::Zoom => "Zoom",
            Action::CycleCamera => "Change camera",
            Action::SwapShoulder => "Swap shoulder",
            Action::GetOut => "Get out",
            Action::LockCannon => "Lock cannon aim",
            Action::FireBag => "Fire cargo",
            Action::ZoomIn => "Zoom cannon map in",
            Action::ZoomOut => "Zoom cannon map out",
            Action::Chat => "Chat",
            Action::Command => "Command",
            Action::PlayerList => "Player list",
            Action::ToggleHud => "Hide HUD",
            Action::Screenshot => "Screenshot",
            Action::Fullscreen => "Fullscreen",
            Action::ToggleSpectator => "Spectator mode",
            Action::ToggleDebug => "Debug info",
        }
    }

    pub fn default_binding(self) -> Binding {
        use KeyCode::*;
        Binding::Key(match self {
            Action::Forward => KeyW,
            Action::Back => KeyS,
            Action::Left => KeyA,
            Action::Right => KeyD,
            Action::Jump => Space,
            Action::Sprint => ShiftLeft,
            // Holding Ctrl makes a Mac's click a right click.
            Action::Sneak => if cfg!(target_os = "macos") { SuperLeft } else { ControlLeft },
            Action::ToggleFly => KeyF,
            Action::Attack => return Binding::Mouse(0),
            Action::Use => return Binding::Mouse(1),
            Action::PickBlock => return Binding::Mouse(2),
            Action::Inventory => KeyE,
            Action::Guide => KeyG,
            Action::Drop => KeyQ,
            Action::GetOut => KeyR,
            Action::Chat => KeyT,
            Action::Command => Slash,
            Action::PlayerList => Tab,
            Action::ToggleSpectator => KeyV,
            Action::ToggleHud => F1,
            Action::Screenshot => F2,
            Action::ToggleDebug => F3,
            Action::Fullscreen => F11,
            Action::CycleCamera => F5,
            Action::SwapShoulder => KeyX,
            Action::Zoom => KeyC,
            Action::ZoomIn => Equal,
            Action::ZoomOut => Minus,
            Action::LockCannon => KeyL,
            Action::FireBag => KeyB,
            Action::Help => KeyH,
        })
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Binding {
    Key(KeyCode),
    /// 0 left, 1 right, 2 middle, 3 back, 4 forward.
    Mouse(u8),
    Unbound,
}

impl Binding {
    /// Its name where there's little room, as on a drawn key.
    pub fn short(self) -> String {
        use KeyCode::*;
        match self {
            Binding::Key(ShiftLeft | ShiftRight) => "Shift".into(),
            Binding::Key(ControlLeft | ControlRight) => "Ctrl".into(),
            Binding::Key(AltLeft | AltRight) => if cfg!(target_os = "macos") { "Opt".into() } else { "Alt".into() },
            Binding::Key(SuperLeft | SuperRight) => if cfg!(windows) { "Win".into() } else { "Cmd".into() },
            Binding::Unbound => "-".into(),
            b => b.label(),
        }
    }

    pub fn label(self) -> String {
        match self {
            Binding::Key(k) => key_name(k),
            Binding::Mouse(0) => "Left Click".into(),
            Binding::Mouse(1) => "Right Click".into(),
            Binding::Mouse(2) => "Middle Click".into(),
            Binding::Mouse(n) => format!("Mouse {}", n + 1),
            Binding::Unbound => "(none)".into(),
        }
    }
}

/// Keys that can't be rebound because menus rely on them.
pub fn is_reserved(k: KeyCode) -> bool {
    matches!(
        k,
        KeyCode::Escape
            | KeyCode::Digit1
            | KeyCode::Digit2
            | KeyCode::Digit3
            | KeyCode::Digit4
            | KeyCode::Digit5
            | KeyCode::Digit6
            | KeyCode::Digit7
            | KeyCode::Digit8
            | KeyCode::Digit9
    )
}

pub fn key_name(k: KeyCode) -> String {
    use KeyCode::*;
    let s = match k {
        ShiftLeft => "Left Shift",
        ShiftRight => "Right Shift",
        ControlLeft => "Left Ctrl",
        ControlRight => "Right Ctrl",
        AltLeft => "Left Option",
        AltRight => "Right Option",
        SuperLeft => if cfg!(windows) { "Left Windows" } else { "Left Cmd" },
        SuperRight => if cfg!(windows) { "Right Windows" } else { "Right Cmd" },
        Space => "Space",
        Tab => "Tab",
        Enter => "Return",
        Backspace => "Delete",
        CapsLock => "Caps Lock",
        Slash => "/",
        Backslash => "\\",
        Period => ".",
        Comma => ",",
        Semicolon => ";",
        Quote => "'",
        BracketLeft => "[",
        BracketRight => "]",
        Minus => "-",
        Equal => "=",
        Backquote => "`",
        ArrowUp => "Up",
        ArrowDown => "Down",
        ArrowLeft => "Left",
        ArrowRight => "Right",
        _ => {
            let d = format!("{k:?}");
            if let Some(rest) = d.strip_prefix("Key") {
                return rest.to_string();
            }
            if let Some(rest) = d.strip_prefix("Digit") {
                return rest.to_string();
            }
            if let Some(rest) = d.strip_prefix("Numpad") {
                return format!("Num {rest}");
            }
            return d;
        }
    };
    s.to_string()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Which defaults it was made with; see `renew`.
    #[serde(default = "unmarked")]
    pub version: u8,
    pub player_name: String,
    /// Vertical field of view in degrees.
    pub fov: f32,
    pub view_distance: u8,
    pub view_vertical: u8,
    /// 0 = moody (physically dark), 1 = bright (see in the dark).
    pub brightness: f32,
    pub vsync: bool,
    /// Frame cap (0 = none). Holding a rate the GPU can sustain is smoother
    /// than swinging between the display's rate and half of it.
    pub max_fps: u16,
    /// With vsync and no cap: drop to half the display's rate while the GPU
    /// can't keep up with the full rate.
    pub smooth_fps: bool,
    pub fullscreen: bool,
    /// 0 = automatic, else pixels per GUI unit.
    pub gui_scale: u8,
    pub show_fps: bool,
    /// Multiplier on the base mouse sensitivity.
    pub mouse_sensitivity: f32,
    pub invert_y: bool,
    /// Walk up single blocks without jumping.
    pub auto_step: bool,
    /// The compass.
    pub show_guide: bool,
    /// How loud buttons and the like are, from 0 to 1.
    pub ui_volume: f32,
    /// How often you've been told how to see the controls of each thing.
    pub hinted: BTreeMap<String, u8>,
    #[serde(deserialize_with = "known")]
    pub bindings: BTreeMap<Action, Binding>,
    pub lighting: crate::render::LightingConfig,
}

/// The frame caps the settings screen cycles through (with vsync on).
pub const FPS_CAPS: [u16; 6] = [30, 60, 90, 120, 144, 240];

impl Settings {
    /// "Smooth", "VSync", a cap, or "Unlimited" (vsync off, no cap).
    pub fn frame_rate_label(&self) -> String {
        match (self.vsync, self.max_fps) {
            (false, _) => "Unlimited".into(),
            (true, 0) if self.smooth_fps => "Smooth".into(),
            (true, 0) => "VSync".into(),
            (true, n) => format!("{n} FPS"),
        }
    }

    /// The next frame-rate choice: Smooth, VSync, each cap, then Unlimited.
    pub fn cycle_frame_rate(&mut self) {
        (self.vsync, self.max_fps, self.smooth_fps) = match (self.vsync, self.max_fps) {
            (false, _) => (true, 0, true),
            (true, 0) if self.smooth_fps => (true, 0, false),
            (true, 0) => (true, FPS_CAPS[0], false),
            (true, n) => match FPS_CAPS.iter().position(|&c| c > n) {
                Some(i) => (true, FPS_CAPS[i], false),
                None => (false, 0, false),
            },
        };
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            player_name: "Player".into(),
            fov: 75.0,
            view_distance: 12,
            view_vertical: 4,
            brightness: 0.35,
            vsync: true,
            max_fps: 0,
            smooth_fps: true,
            fullscreen: false,
            gui_scale: 0,
            show_fps: false,
            mouse_sensitivity: 1.0,
            invert_y: false,
            auto_step: true,
            show_guide: true,
            ui_volume: 0.6,
            hinted: BTreeMap::new(),
            bindings: Action::ALL.iter().map(|a| (*a, a.default_binding())).collect(),
            lighting: Default::default(),
        }
    }
}

pub const FOV_RANGE: (f32, f32) = (30.0, 110.0);
pub const VIEW_RANGE: (u8, u8) = (2, 32);
pub const VIEW_VERTICAL_RANGE: (u8, u8) = (1, 8);
pub const SENSITIVITY_RANGE: (f32, f32) = (0.1, 3.0);
pub const MAX_GUI_SCALE: u8 = 10;
/// The least room, in GUI units, that automatic scaling leaves for things.
const ROOM: (u32, u32) = (480, 300);

impl Settings {
    pub fn binding(&self, a: Action) -> Binding {
        self.bindings.get(&a).copied().unwrap_or_else(|| a.default_binding())
    }

    /// Clamps everything into range and fills in missing bindings.
    pub fn sanitize(&mut self) {
        let d = Settings::default();
        let fin = |v: f32, def: f32| if v.is_finite() { v } else { def };
        self.fov = fin(self.fov, d.fov).clamp(FOV_RANGE.0, FOV_RANGE.1);
        self.view_distance = self.view_distance.clamp(VIEW_RANGE.0, VIEW_RANGE.1);
        self.view_vertical = self.view_vertical.clamp(VIEW_VERTICAL_RANGE.0, VIEW_VERTICAL_RANGE.1);
        self.brightness = fin(self.brightness, d.brightness).clamp(0.0, 1.0);
        self.ui_volume = fin(self.ui_volume, d.ui_volume).clamp(0.0, 1.0);
        self.gui_scale = self.gui_scale.min(MAX_GUI_SCALE);
        if self.max_fps != 0 {
            self.max_fps = self.max_fps.clamp(15, 1000);
        }
        self.mouse_sensitivity =
            fin(self.mouse_sensitivity, d.mouse_sensitivity).clamp(SENSITIVITY_RANGE.0, SENSITIVITY_RANGE.1);
        self.player_name = sanitize_name(&self.player_name);
        if self.player_name.is_empty() {
            self.player_name = d.player_name;
        }
        for a in Action::ALL {
            self.bindings.entry(a).or_insert_with(|| a.default_binding());
        }
        self.lighting = self.lighting.loaded();
    }

    /// Actions sharing a binding with another action.
    pub fn conflicts(&self) -> Vec<Action> {
        let mut out = Vec::new();
        for a in Action::ALL {
            let b = self.binding(a);
            if b != Binding::Unbound && Action::ALL.iter().any(|o| *o != a && self.binding(*o) == b) {
                out.push(a);
            }
        }
        out
    }

    /// Moves older settings on to defaults that have changed since. What
    /// somebody chose themself stays.
    fn renew(&mut self, mac: bool) {
        use KeyCode::{ControlLeft, SuperLeft};
        let taken = self.bindings.values().any(|b| *b == Binding::Key(SuperLeft));
        if self.version < 1 && mac && !taken && self.bindings.get(&Action::Sneak) == Some(&Binding::Key(ControlLeft)) {
            self.bindings.insert(Action::Sneak, Binding::Key(SuperLeft));
        }
        self.version = VERSION;
    }

    /// Whether Cmd, or the Windows key, does something in the game.
    pub fn uses_super(&self) -> bool {
        self.bindings.values().any(|b| matches!(b, Binding::Key(KeyCode::SuperLeft | KeyCode::SuperRight)))
    }

    pub fn load(path: &Path) -> Self {
        let mut s = match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice::<Settings>(&bytes) {
                Ok(s) => s,
                Err(e) => {
                    let backup = path.with_extension("json.bad");
                    tracing::warn!("settings file is invalid ({e}); keeping a copy at {} and using defaults", backup.display());
                    let _ = std::fs::copy(path, &backup);
                    Settings::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => {
                tracing::warn!("couldn't read settings ({e}); using defaults");
                Settings::default()
            }
        };
        s.renew(cfg!(target_os = "macos"));
        s.sanitize();
        s
    }

    /// Writes atomically (temp file + rename) so a crash never leaves a
    /// half-written settings file.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Pixels per GUI unit for a framebuffer of so many pixels.
    pub fn resolved_gui_scale(&self, (width, height): (u32, u32)) -> f32 {
        let auto = (height / ROOM.1).min(width / ROOM.0).clamp(1, MAX_GUI_SCALE as u32);
        if self.gui_scale == 0 { auto as f32 } else { self.gui_scale as f32 }
    }
}

/// Goes up when a default changes that older settings should follow.
const VERSION: u8 = 1;

/// Settings from before they had a version.
fn unmarked() -> u8 {
    0
}

/// The bindings this version of the game knows. One for something it has no
/// more, or hasn't yet, mustn't cost anybody the rest of their settings.
fn known<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<Action, Binding>, D::Error> {
    let all = BTreeMap::<String, serde_json::Value>::deserialize(d)?;
    Ok(all.into_iter().filter_map(|(a, b)| Some((serde_json::from_value(a.into()).ok()?, serde_json::from_value(b).ok()?))).collect())
}

/// Printable ASCII, at most 16 characters, no surrounding spaces.
pub fn sanitize_name(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').take(16).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_rate_cycle_visits_every_choice_and_wraps() {
        let mut s = Settings::default();
        let mut labels = vec![s.frame_rate_label()];
        for _ in 0..FPS_CAPS.len() + 3 {
            s.cycle_frame_rate();
            labels.push(s.frame_rate_label());
        }
        assert_eq!(labels.first().unwrap(), "Smooth");
        assert_eq!(labels[1], "VSync");
        assert_eq!(labels[2], "30 FPS");
        assert_eq!(labels[labels.len() - 2], "Unlimited");
        assert_eq!(labels.last().unwrap(), "Smooth", "wraps around: {labels:?}");
    }

    #[test]
    fn defaults_swap_sprint_and_sneak() {
        let s = Settings::default();
        assert_eq!(s.binding(Action::Sprint), Binding::Key(KeyCode::ShiftLeft));
        assert_eq!(s.binding(Action::Sneak).short(), if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" });
        assert!(s.conflicts().is_empty(), "{:?}", s.conflicts());
    }

    #[test]
    fn older_settings_follow_a_new_default_once() {
        let old = |sneak, sprint| {
            let mut s: Settings = serde_json::from_str("{}").unwrap();
            s.bindings.insert(Action::Sneak, Binding::Key(sneak));
            s.bindings.insert(Action::Sprint, Binding::Key(sprint));
            s
        };
        use KeyCode::{ControlLeft, KeyZ, ShiftLeft, SuperLeft};
        for (sneak, sprint, mac, then) in [
            (ControlLeft, ShiftLeft, true, SuperLeft),
            (ControlLeft, ShiftLeft, false, ControlLeft),
            (KeyZ, ShiftLeft, true, KeyZ),
            (ControlLeft, SuperLeft, true, ControlLeft),
        ] {
            let mut s = old(sneak, sprint);
            s.renew(mac);
            assert_eq!(s.binding(Action::Sneak), Binding::Key(then));
        }
        // Whoever goes back to it keeps it.
        let mut s = old(ControlLeft, ShiftLeft);
        s.renew(true);
        s.bindings.insert(Action::Sneak, Binding::Key(ControlLeft));
        let mut s: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        s.renew(true);
        assert_eq!(s.binding(Action::Sneak), Binding::Key(ControlLeft));
    }

    #[test]
    fn roundtrips_and_tolerates_partial_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut s = Settings { fov: 90.0, ..Default::default() };
        s.bindings.insert(Action::Jump, Binding::Mouse(4));
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);

        // Old/partial file: missing fields and bindings fall back to defaults,
        // and what isn't known is left out.
        std::fs::write(&path, r#"{"fov": 500, "bindings": {"Forward": {"Key": "ArrowUp"}, "ZoomMap": {"Key": "KeyM"}, "Back": {"Paw": 3}}}"#).unwrap();
        let s = Settings::load(&path);
        assert_eq!(s.fov, FOV_RANGE.1);
        assert_eq!(s.binding(Action::Forward), Binding::Key(KeyCode::ArrowUp));
        assert_eq!(s.binding(Action::Back), Binding::Key(KeyCode::KeyS));
        assert_eq!(s.player_name, "Player");

        // Garbage: defaults, and the bad file is kept.
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        assert!(path.with_extension("json.bad").exists());
    }

    #[test]
    fn the_automatic_scale_leaves_room_on_any_screen() {
        let s = Settings::default();
        let at = |w, h| s.resolved_gui_scale((w, h));
        assert_eq!([at(3200, 1800), at(3456, 2234), at(5120, 2880), at(1920, 1080), at(1600, 900)], [6.0, 7.0, 9.0, 3.0, 3.0]);
        // One stood on its side, and a tiny one.
        assert_eq!([at(1200, 1920), at(300, 200)], [2.0, 1.0]);
        assert_eq!(Settings { gui_scale: 4, ..s.clone() }.resolved_gui_scale((3200, 1800)), 4.0);
    }

    #[test]
    fn detects_conflicts() {
        let mut s = Settings::default();
        s.bindings.insert(Action::Jump, Binding::Key(KeyCode::KeyW));
        let c = s.conflicts();
        assert!(c.contains(&Action::Jump) && c.contains(&Action::Forward));
    }

    #[test]
    fn key_names_are_readable() {
        assert_eq!(key_name(KeyCode::KeyQ), "Q");
        assert_eq!(key_name(KeyCode::Digit7), "7");
        assert_eq!(key_name(KeyCode::ShiftLeft), "Left Shift");
        assert_eq!(key_name(KeyCode::F5), "F5");
    }
}
