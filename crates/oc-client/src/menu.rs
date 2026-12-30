//! Menu screens: title, world selection and creation, settings, controls,
//! pause and messages. Screens form a stack; each frame the top one draws
//! itself and returns what the app should do.

use oc_core::GameMode;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use winit::keyboard::KeyCode;

use oc_update::{Manifest, Status, Updater};

use crate::gui::{self, Gui, Rect, TextEdit};
use crate::hosting::Hosting;
use crate::join;
use crate::server_window;
use crate::settings::{
    self, Action, Binding, FOV_RANGE, MAX_GUI_SCALE, Paths, SENSITIVITY_RANGE, Settings, VIEW_RANGE,
    VIEW_VERTICAL_RANGE,
};

// ----------------------------------------------------------------------------
// Worlds on disk
// ----------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct WorldInfo {
    pub name: String,
    pub dir: PathBuf,
    pub seed: u64,
    pub last_played: SystemTime,
    pub size_bytes: u64,
    /// Made by a newer version of the game, or one too old: it can't be opened.
    pub foreign: bool,
}

/// Worlds in `dir`, most recently played first. Folders that aren't worlds are
/// skipped.
pub fn list_worlds(dir: &Path) -> Vec<WorldInfo> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<WorldInfo> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let dir = e.path();
            let name = dir.file_name()?.to_str()?.to_string();
            if name.starts_with('.') {
                return None;
            }
            let last_played = std::fs::metadata(dir.join("level.json")).ok()?.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let meta = oc_server::storage::read_level_meta(&dir).ok();
            let (seed, foreign) = (meta.as_ref().map_or(0, |m| m.seed), meta.is_none());
            Some(WorldInfo { name, size_bytes: dir_size(&dir), dir, seed, last_played, foreign })
        })
        .collect();
    out.sort_by(|a, b| b.last_played.cmp(&a.last_played).then_with(|| a.name.cmp(&b.name)));
    out
}

/// The world to carry on with.
pub fn last_played(dir: &Path) -> Option<WorldInfo> {
    list_worlds(dir).into_iter().find(|w| !w.foreign)
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

/// Checks a world name typed by the player; returns it trimmed.
pub fn validate_world_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give the world a name".into());
    }
    if name.starts_with('.') {
        return Err("Names can't start with a dot".into());
    }
    if let Some(c) = name.chars().find(|c| !(c.is_ascii_alphanumeric() || " -_()'!".contains(*c))) {
        return Err(format!("'{c}' isn't allowed in world names"));
    }
    // Windows keeps these for itself, and worlds may move there.
    let up = name.to_ascii_uppercase();
    let port = |p: &str| up.strip_prefix(p).is_some_and(|n| n.len() == 1 && ("1"..="9").contains(&n));
    if ["CON", "PRN", "AUX", "NUL"].contains(&up.as_str()) || port("COM") || port("LPT") {
        return Err(format!("'{name}' can't be the name of a world"));
    }
    Ok(name.to_string())
}

/// `base`, or `base 2`, `base 3`... whichever doesn't exist yet.
pub fn unique_world_name(worlds: &Path, base: &str) -> String {
    if !worlds.join(base).exists() {
        return base.to_string();
    }
    (2..).map(|n| format!("{base} {n}")).find(|n| !worlds.join(n).exists()).unwrap()
}

/// Blank → random; a number → itself; any other text → a stable hash of it.
pub fn parse_seed(text: &str) -> Option<u64> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(v) = t.parse::<u64>() {
        return Some(v);
    }
    if let Ok(v) = t.parse::<i64>() {
        return Some(v as u64);
    }
    // FNV-1a: stable across versions and platforms.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in t.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    Some(h)
}

pub fn relative_time(t: SystemTime) -> String {
    let Ok(age) = SystemTime::now().duration_since(t) else { return "just now".into() };
    let s = age.as_secs();
    match s {
        0..=59 => "just now".into(),
        60..=3599 => plural(s / 60, "minute"),
        3600..=86_399 => plural(s / 3600, "hour"),
        86_400..=2_591_999 => plural(s / 86_400, "day"),
        _ => plural(s / 2_592_000, "month"),
    }
}

fn plural(n: u64, unit: &str) -> String {
    if n == 1 { format!("1 {unit} ago") } else { format!("{n} {unit}s ago") }
}

pub fn human_bytes(b: u64) -> String {
    match b {
        0..=1023 => format!("{b} B"),
        1024..=1_048_575 => format!("{:.0} KB", b as f64 / 1024.0),
        _ => format!("{:.1} MB", b as f64 / 1_048_576.0),
    }
}

// ----------------------------------------------------------------------------
// Screens
// ----------------------------------------------------------------------------

pub struct WorldsScreen {
    worlds: Vec<WorldInfo>,
    selected: Option<usize>,
    scroll: f32,
    last_click: Option<(usize, Instant)>,
    /// To open it to others rather than play alone.
    host: bool,
}

impl WorldsScreen {
    pub fn new(paths: &Paths) -> Self {
        let worlds = list_worlds(&paths.worlds());
        let selected = if worlds.is_empty() { None } else { Some(0) };
        Self { worlds, selected, scroll: 0.0, last_click: None, host: false }
    }

    pub fn to_host(paths: &Paths) -> Self {
        Self { host: true, ..Self::new(paths) }
    }
}

pub struct CreateWorldScreen {
    name: TextEdit,
    seed: TextEdit,
    mode: GameMode,
    error: Option<String>,
    focused: bool,
    host: bool,
}

impl CreateWorldScreen {
    pub fn new(paths: &Paths, host: bool) -> Self {
        let name = unique_world_name(&paths.worlds(), "New World");
        Self {
            name: TextEdit::new(&name, 32),
            seed: TextEdit::new("", 32),
            mode: GameMode::Survival,
            error: None,
            focused: false,
            host,
        }
    }
}

pub struct SettingsScreen {
    name: TextEdit,
}

pub struct ControlsScreen {
    waiting: Option<Action>,
    /// The click that started waiting must not become the binding.
    armed: bool,
    scroll: f32,
    note: Option<String>,
}

pub enum Screen {
    /// Holds the most recently played world for "Continue".
    Title(Option<WorldInfo>),
    Worlds(WorldsScreen),
    CreateWorld(CreateWorldScreen),
    ConfirmDelete(WorldInfo),
    Settings(SettingsScreen),
    Lighting,
    Controls(ControlsScreen),
    Pause,
    Update,
    Servers(join::ServersScreen),
    AddServer(join::AddScreen),
    Joining(join::Joining),
    Password(join::PasswordScreen),
    /// The server that's running.
    Server(Box<server_window::ServerScreen>),
    Backups(server_window::BackupsScreen),
    StopServer,
    Message { title: String, body: String },
}

impl Screen {
    pub fn title(paths: &Paths) -> Self {
        Screen::Title(last_played(&paths.worlds()))
    }
    /// Re-reads anything on disk when the screen comes back to the top.
    pub fn refresh(&mut self, paths: &Paths) {
        match self {
            Screen::Title(_) => *self = Screen::title(paths),
            Screen::Worlds(w) => {
                let selected = w.selected.and_then(|i| w.worlds.get(i)).map(|w| w.name.clone());
                *w = WorldsScreen { host: w.host, ..WorldsScreen::new(paths) };
                if let Some(name) = selected {
                    w.selected = w.worlds.iter().position(|x| x.name == name).or(w.selected);
                }
            }
            Screen::Servers(s) => *s = join::ServersScreen::new(paths),
            _ => {}
        }
    }
    pub fn settings(s: &Settings) -> Self {
        Screen::Settings(SettingsScreen { name: TextEdit::new(&s.player_name, 16) })
    }
    pub fn controls() -> Self {
        Screen::Controls(ControlsScreen { waiting: None, armed: false, scroll: 0.0, note: None })
    }
    /// Whether Escape should close this screen.
    pub fn escapable(&self) -> bool {
        !matches!(self, Screen::Title(_) | Screen::Server(_))
    }
    /// Controls waiting for a key swallow Escape themselves.
    pub fn captures_escape(&self) -> bool {
        matches!(self, Screen::Controls(c) if c.waiting.is_some())
    }
}

pub struct PlayRequest {
    pub name: String,
    pub dir: PathBuf,
    /// Seed and mode apply only when the world is created.
    pub seed: Option<u64>,
    pub mode: GameMode,
    /// Open it to others, in a window of its own.
    pub serve: bool,
}

pub enum MenuAction {
    None,
    Push(Screen),
    Pop,
    /// Replace the top screen.
    Replace(Screen),
    Play(PlayRequest),
    Resume,
    QuitToTitle,
    QuitGame,
    InstallUpdate,
    Join(join::Known),
    Joined(Box<oc_net::Joined>),
    /// Go into the world that's being hosted.
    PlayHosted,
    StopServer,
    /// Put the hosted world back to a backup.
    GoBack(String),
}

pub struct MenuContext<'a> {
    pub settings: &'a mut Settings,
    pub paths: &'a Paths,
    pub settings_changed: bool,
    pub in_game: bool,
    /// The game is on somebody else's server.
    pub remote: bool,
    pub updater: &'a Updater,
    pub hosting: Option<&'a mut Hosting>,
    /// How to start this server again, but for its world.
    pub data_dir: Option<&'a Path>,
}

const BUTTON_W: f32 = 200.0;
pub const BUTTON_H: f32 = 20.0;
pub const GAP: f32 = 4.0;

pub fn draw(screen: &mut Screen, g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    match screen {
        Screen::Title(last) => title(last.as_ref(), g, ctx),
        Screen::Worlds(w) => worlds(w, g, ctx),
        Screen::CreateWorld(c) => create_world(c, g, ctx),
        Screen::ConfirmDelete(w) => confirm_delete(w, g, ctx),
        Screen::Settings(s) => settings_screen(s, g, ctx),
        Screen::Lighting => lighting(g, ctx),
        Screen::Controls(c) => controls(c, g, ctx),
        Screen::Pause => pause(g, ctx),
        Screen::Update => update(g, ctx),
        Screen::Servers(s) => join::servers(s, g, ctx),
        Screen::AddServer(a) => join::add_server(a, g),
        Screen::Joining(j) => join::joining(j, g, ctx),
        Screen::Password(p) => join::password(p, g),
        Screen::Server(s) => server_window::server(s, g, ctx),
        Screen::Backups(b) => server_window::backups(b, g, ctx),
        Screen::StopServer => server_window::confirm_stop(g, ctx),
        Screen::Message { title, body } => message(title, body, g),
    }
}

/// A centred column of buttons starting at `y`.
pub fn column(g: &Gui, y: f32, row: usize) -> Rect {
    let s = g.s;
    Rect::new(g.w / 2.0 - BUTTON_W * s / 2.0, y + row as f32 * (BUTTON_H + GAP) * s, BUTTON_W * s, BUTTON_H * s)
}

pub fn heading(g: &mut Gui, text: &str, y: f32) {
    let cx = g.w / 2.0;
    g.label_centered(cx, y, text, gui::WHITE, 2.0);
}

fn title(last: Option<&WorldInfo>, g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    let s = g.s;
    let cx = g.w / 2.0;
    let logo_y = (g.h * 0.2).max(16.0 * s);
    g.logo(cx, logo_y, "OPENCRAFT", 6.0);
    g.label_centered(cx, logo_y + 64.0 * s, "a voxel sandbox", gui::MUTED, 1.0);

    let y = (logo_y + 96.0 * s).max(g.h * 0.45);
    let mut row = 0;
    let mut action = MenuAction::None;
    if let Some(last) = last {
        let label = format!("Continue: {}", last.name);
        if g.button("continue", column(g, y, row), &label) {
            action = MenuAction::Play(PlayRequest { name: last.name.clone(), dir: last.dir.clone(), seed: None, mode: GameMode::Survival, serve: false });
        }
        row += 1;
    }
    if g.button("singleplayer", column(g, y, row), "Singleplayer") {
        action = MenuAction::Push(Screen::Worlds(WorldsScreen::new(ctx.paths)));
    }
    row += 1;
    if g.button("multiplayer", column(g, y, row), "Multiplayer") {
        action = MenuAction::Push(Screen::Servers(join::ServersScreen::new(ctx.paths)));
    }
    row += 1;
    let (l, r) = column(g, y, row).split_h(GAP * s);
    if g.button("settings", l, "Settings") {
        action = MenuAction::Push(Screen::settings(ctx.settings));
    }
    if g.button("quit", r, "Quit Game") {
        action = MenuAction::QuitGame;
    }
    let news = match ctx.updater.status() {
        Status::Quiet => None,
        Status::Available | Status::Failed(_) => Some("Update Available".to_string()),
        Status::Downloading(done) => Some(format!("Downloading Update: {:.0}%", done * 100.0)),
        Status::Ready => Some("Restart to Update".into()),
    };
    if let Some(news) = news {
        let at = column(g, y + 8.0 * s, row + 1);
        if g.button("update", at, &news) {
            action = MenuAction::Push(Screen::Update);
        }
        // A spot of colour, so that it's seen without getting in the way.
        g.batch.rect(at.x + 7.0 * s, at.y + 8.0 * s, 4.0 * s, 4.0 * s, gui::ACCENT);
    }
    g.label(4.0 * s, g.h - 12.0 * s, &format!("OpenCraft {}", oc_update::VERSION), gui::MUTED, 1.0);
    action
}

fn worlds(w: &mut WorldsScreen, g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    let s = g.s;
    heading(g, if w.host { "Host a World" } else { "Select World" }, 16.0 * s);
    let list = Rect::new(g.w / 2.0 - 160.0 * s, 40.0 * s, 320.0 * s, g.h - 40.0 * s - 64.0 * s);
    g.panel(list);
    let row_h = 30.0 * s;
    let mut action = MenuAction::None;

    if w.worlds.is_empty() {
        g.label_centered(g.w / 2.0, list.y + list.h / 2.0 - 4.0 * s, "No worlds yet. Create one to start.", gui::MUTED, 1.0);
    } else {
        let content = w.worlds.len() as f32 * row_h;
        let max_scroll = (content - list.h + 4.0 * s).max(0.0);
        if g.hovered(list) && g.input.scroll != 0.0 {
            w.scroll = (w.scroll - g.input.scroll * row_h).clamp(0.0, max_scroll);
        }
        for (i, world) in w.worlds.iter().enumerate() {
            let y = list.y + 2.0 * s + i as f32 * row_h - w.scroll;
            if y < list.y || y + row_h > list.y + list.h {
                continue;
            }
            let r = Rect::new(list.x + 2.0 * s, y, list.w - 4.0 * s, row_h - 2.0 * s);
            let hover = g.row(r, w.selected == Some(i));
            let name = g.fit(&world.name, 1.0, r.w - 8.0 * s);
            g.label(r.x + 4.0 * s, r.y + 5.0 * s, &name, gui::TEXT, 1.0);
            let when = relative_time(world.last_played);
            let (detail, color) = if world.foreign {
                ("From another version: won't open".to_string(), gui::WARN)
            } else {
                (format!("{when}  -  {}  -  seed {}", human_bytes(world.size_bytes), world.seed), gui::MUTED)
            };
            let detail = g.fit(&detail, 1.0, r.w - 8.0 * s);
            g.label(r.x + 4.0 * s, r.y + 16.0 * s, &detail, color, 1.0);
            if hover && g.input.mouse_pressed[0] {
                let double = w.last_click.is_some_and(|(j, t)| j == i && t.elapsed().as_millis() < 400);
                w.selected = Some(i);
                w.last_click = Some((i, Instant::now()));
                if double && !world.foreign {
                    action = MenuAction::Play(PlayRequest { name: world.name.clone(), dir: world.dir.clone(), seed: None, mode: GameMode::Survival, serve: w.host });
                }
            }
        }
    }

    let y = g.h - 56.0 * s;
    let wide = Rect::new(g.w / 2.0 - 160.0 * s, y, 320.0 * s, BUTTON_H * s);
    let (l, r) = wide.split_h(GAP * s);
    let chosen = w.selected.and_then(|i| w.worlds.get(i)).cloned();
    if g.button_ex("play", l, if w.host { "Host Selected World" } else { "Play Selected World" }, chosen.as_ref().is_some_and(|w| !w.foreign))
        && let Some(world) = &chosen {
            action = MenuAction::Play(PlayRequest { name: world.name.clone(), dir: world.dir.clone(), seed: None, mode: GameMode::Survival, serve: w.host });
        }
    if g.button("create", r, "Create New World") {
        action = MenuAction::Push(Screen::CreateWorld(CreateWorldScreen::new(ctx.paths, w.host)));
    }
    let row2 = Rect::new(wide.x, y + (BUTTON_H + GAP) * s, wide.w, BUTTON_H * s);
    let (l, r) = row2.split_h(GAP * s);
    if g.button_ex("delete", l, "Delete", chosen.is_some())
        && let Some(world) = chosen {
            action = MenuAction::Push(Screen::ConfirmDelete(world));
        }
    if g.button("back", r, "Back") {
        action = MenuAction::Pop;
    }
    action
}

fn create_world(c: &mut CreateWorldScreen, g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    let s = g.s;
    if !c.focused {
        g.state.focus("world-name");
        c.focused = true;
    }
    heading(g, "Create New World", 16.0 * s);
    const W: f32 = 240.0;
    let x = g.w / 2.0 - W * s / 2.0;
    let mut y = (g.h * 0.28).max(48.0 * s);
    g.label(x, y, "World name", gui::MUTED, 1.0);
    y += 11.0 * s;
    let name_resp = g.text_field("world-name", Rect::new(x, y, W * s, BUTTON_H * s), &mut c.name, "New World");
    y += (BUTTON_H + 4.0) * s;
    let preview = match validate_world_name(&c.name.text) {
        Ok(n) if ctx.paths.worlds().join(&n).exists() => {
            c.error = Some("A world with that name already exists".into());
            String::new()
        }
        Ok(n) => {
            if name_resp.changed {
                c.error = None;
            }
            format!("Saved in worlds/{n}")
        }
        Err(e) => {
            if name_resp.changed {
                c.error = Some(e);
            }
            String::new()
        }
    };
    g.label(x, y, &preview, [110, 116, 128, 255], 1.0);
    y += 20.0 * s;
    g.label(x, y, "Seed (blank for random)", gui::MUTED, 1.0);
    y += 11.0 * s;
    let seed_resp = g.text_field("world-seed", Rect::new(x, y, W * s, BUTTON_H * s), &mut c.seed, "random");
    y += (BUTTON_H + 4.0) * s;
    if let Some(seed) = parse_seed(&c.seed.text).filter(|_| c.seed.text.trim().parse::<i64>().is_err()) {
        g.label(x, y, &format!("Text seed = {seed}"), [110, 116, 128, 255], 1.0);
    }
    y += 12.0 * s;
    let mode_label = match c.mode {
        GameMode::Creative => "Game Mode: Creative",
        _ => "Game Mode: Survival",
    };
    if g.button("world-mode", Rect::new(x, y, W * s, BUTTON_H * s), mode_label) {
        c.mode = if c.mode == GameMode::Survival { GameMode::Creative } else { GameMode::Survival };
    }
    y += (BUTTON_H + 2.0) * s;
    let blurb = match c.mode {
        GameMode::Creative => "Unlimited blocks, instant breaking, flight",
        _ => "Gather, craft, eat and build",
    };
    g.label(x, y, blurb, [110, 116, 128, 255], 1.0);
    y += 14.0 * s;
    if let Some(e) = &c.error {
        g.label_centered(g.w / 2.0, y, e, gui::ERROR, 1.0);
    }
    y += 16.0 * s;
    let (l, r) = Rect::new(x, y, W * s, BUTTON_H * s).split_h(GAP * s);
    let create = g.button("create-world", l, "Create World") || name_resp.submitted || seed_resp.submitted;
    if g.button("cancel", r, "Cancel") {
        return MenuAction::Pop;
    }
    if create {
        match validate_world_name(&c.name.text) {
            Ok(name) if ctx.paths.worlds().join(&name).exists() => c.error = Some("A world with that name already exists".into()),
            Ok(name) => {
                g.state.clear_focus();
                return MenuAction::Play(PlayRequest {
                    dir: ctx.paths.worlds().join(&name),
                    name,
                    seed: parse_seed(&c.seed.text),
                    mode: c.mode,
                    serve: c.host,
                });
            }
            Err(e) => c.error = Some(e),
        }
    }
    MenuAction::None
}

fn confirm_delete(w: &WorldInfo, g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    let s = g.s;
    let cy = g.h * 0.35;
    heading(g, &format!("Delete \"{}\"?", w.name), cy);
    g.label_centered(g.w / 2.0, cy + 26.0 * s, "This permanently deletes the world and everything built in it.", gui::TEXT, 1.0);
    g.label_centered(g.w / 2.0, cy + 38.0 * s, "It can't be undone.", gui::WARN, 1.0);
    let (l, r) = column(g, cy + 60.0 * s, 0).split_h(GAP * s);
    if g.button("confirm-delete", l, "Delete") {
        return match std::fs::remove_dir_all(&w.dir) {
            Ok(()) => {
                tracing::info!(world = %w.name, "world deleted");
                // Or it'd be made anew at the next login.
                let _ = crate::platform::start_at_login(&w.name, None);
                MenuAction::Replace(Screen::Worlds(WorldsScreen::new(ctx.paths)))
            }
            Err(e) => MenuAction::Replace(Screen::Message {
                title: "Couldn't delete world".into(),
                body: format!("{}: {e}", w.dir.display()),
            }),
        };
    }
    if g.button("cancel-delete", r, "Cancel") {
        return MenuAction::Pop;
    }
    MenuAction::None
}

fn lerp_range(t: f32, (a, b): (f32, f32)) -> f32 {
    a + (b - a) * t
}

fn inv_range(v: f32, (a, b): (f32, f32)) -> f32 {
    ((v - a) / (b - a)).clamp(0.0, 1.0)
}

fn settings_screen(sc: &mut SettingsScreen, g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    let s = g.s;
    heading(g, "Settings", 16.0 * s);
    let col_w = 180.0 * s;
    let gap = 8.0 * s;
    let x0 = g.w / 2.0 - col_w - gap / 2.0;
    let x1 = g.w / 2.0 + gap / 2.0;
    let mut y = (g.h * 0.18).max(40.0 * s);
    let row_h = (BUTTON_H + GAP) * s;
    let cell = |x: f32, y: f32| Rect::new(x, y, col_w, BUTTON_H * s);
    let st = &mut *ctx.settings;
    let mut changed = false;

    // Field of view / brightness.
    let mut t = inv_range(st.fov, FOV_RANGE);
    if g.slider("fov", cell(x0, y), &format!("FOV: {:.0}", st.fov), &mut t) {
        st.fov = lerp_range(t, FOV_RANGE).round();
        changed = true;
    }
    let bright = match st.brightness {
        b if b <= 0.005 => "Moody".to_string(),
        b if b >= 0.995 => "Bright".to_string(),
        b => format!("+{:.0}%", b * 100.0),
    };
    let mut t = st.brightness;
    if g.slider("brightness", cell(x1, y), &format!("Brightness: {bright}"), &mut t) {
        st.brightness = (t * 100.0).round() / 100.0;
        changed = true;
    }
    y += row_h;

    // View distances.
    let r = (VIEW_RANGE.0 as f32, VIEW_RANGE.1 as f32);
    let mut t = inv_range(st.view_distance as f32, r);
    if g.slider("view", cell(x0, y), &format!("View Distance: {}", st.view_distance), &mut t) {
        st.view_distance = lerp_range(t, r).round() as u8;
        changed = true;
    }
    let r = (VIEW_VERTICAL_RANGE.0 as f32, VIEW_VERTICAL_RANGE.1 as f32);
    let mut t = inv_range(st.view_vertical as f32, r);
    if g.slider("view-v", cell(x1, y), &format!("Vertical View: {}", st.view_vertical), &mut t) {
        st.view_vertical = lerp_range(t, r).round() as u8;
        changed = true;
    }
    y += row_h;

    // Mouse.
    let mut t = inv_range(st.mouse_sensitivity, SENSITIVITY_RANGE);
    if g.slider("sens", cell(x0, y), &format!("Sensitivity: {:.0}%", st.mouse_sensitivity * 100.0), &mut t) {
        st.mouse_sensitivity = (lerp_range(t, SENSITIVITY_RANGE) * 20.0).round() / 20.0;
        changed = true;
    }
    changed |= g.toggle("invert", cell(x1, y), "Invert Mouse", &mut st.invert_y);
    y += row_h;

    // Display.
    if g.button("frame-rate", cell(x0, y), &format!("Frame Rate: {}", st.frame_rate_label())) {
        st.cycle_frame_rate();
        changed = true;
    }
    changed |= g.toggle("fullscreen", cell(x1, y), "Fullscreen", &mut st.fullscreen);
    y += row_h;

    let scale_label = if st.gui_scale == 0 {
        format!("GUI Scale: Auto ({})", g.s as u32)
    } else {
        format!("GUI Scale: {}", st.gui_scale)
    };
    if g.button("gui-scale", cell(x0, y), &scale_label) {
        st.gui_scale = (st.gui_scale + 1) % (MAX_GUI_SCALE + 1);
        changed = true;
    }
    changed |= g.toggle("fps", cell(x1, y), "Show FPS", &mut st.show_fps);
    y += row_h;
    changed |= g.toggle("step", cell(x0, y), "Step Up Ledges", &mut st.auto_step);
    changed |= g.toggle("guide", cell(x1, y), "Show Guide", &mut st.show_guide);
    y += row_h;

    let mut action = MenuAction::None;
    if g.button("lighting", cell(x0, y), &format!("Lighting: {}...", st.lighting.preset.label())) {
        action = MenuAction::Push(Screen::Lighting);
    }
    if g.button("controls", cell(x1, y), "Controls...") {
        action = MenuAction::Push(Screen::controls());
    }
    y += row_h;

    // Name.
    g.label(x0, y + 6.0 * s, "Name", gui::MUTED, 1.0);
    let field = Rect::new(x0 + 40.0 * s, y, col_w - 40.0 * s, BUTTON_H * s);
    let resp = g.text_field("player-name", field, &mut sc.name, "Player");
    if resp.changed {
        let clean = settings::sanitize_name(&sc.name.text);
        if clean != sc.name.text {
            sc.name.set(&clean);
        }
        if !clean.is_empty() && clean != st.player_name {
            st.player_name = clean;
            changed = true;
        }
    }
    y += row_h;
    if ctx.in_game {
        g.label_centered(g.w / 2.0, y + 2.0 * s, "Name changes apply when you next join a world.", [110, 116, 128, 255], 1.0);
    }
    y += 14.0 * s;
    if g.button("done", column(g, y, 0), "Done") {
        action = MenuAction::Pop;
    }
    ctx.settings_changed |= changed;
    action
}

/// Lighting quality: a preset, then each extra on its own. Hovering
/// an option says what it does and roughly what it costs.
fn lighting(g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    use crate::render::{LightingConfig, Shafts};

    let s = g.s;
    heading(g, "Lighting", 16.0 * s);
    let col_w = 180.0 * s;
    let gap = 8.0 * s;
    let x0 = g.w / 2.0 - col_w - gap / 2.0;
    let x1 = g.w / 2.0 + gap / 2.0;
    let row_h = (BUTTON_H + GAP) * s;
    let cell = |x: f32, y: f32| Rect::new(x, y, col_w, BUTTON_H * s);
    let mut y = (g.h * 0.16).max(40.0 * s);
    let st = &mut *ctx.settings;
    let mut cfg = st.lighting;
    let mut hint: Option<&str> = None;

    let wide = Rect::new(x0, y, col_w * 2.0 + gap, BUTTON_H * s);
    if g.button("preset", wide, &format!("Quality: {}", cfg.preset.label())) {
        cfg = LightingConfig::preset(cfg.preset.next());
    }
    if g.hovered(wide) {
        hint = Some("Click to switch. Changing any option below makes it Custom.");
    }
    y += row_h;
    g.label_centered(g.w / 2.0, y + 2.0 * s, cfg.preset.blurb(), gui::MUTED, 1.0);
    y += 16.0 * s;

    // (label, help, value) for each toggle, two per row.
    let mut changed = false;
    let items: [(&str, &str, &mut bool); 4] = [
        ("Glow", "Bright lights bleed a soft bloom. Cheap.", &mut cfg.bloom),
        ("Eye Adaptation", "Exposure follows the scene: caves open up, daylight dazzles. Cheap.", &mut cfg.auto_exposure),
        ("Distant Grass", "Grass and flowers show twice as far off. Moderate.", &mut cfg.far_plants),
        ("Sharper Shadows", "Trace light for every pixel, not one in four. Expensive.", &mut cfg.full_res),
    ];
    for (i, (label, help, value)) in items.into_iter().enumerate() {
        let r = cell(if i % 2 == 0 { x0 } else { x1 }, y + (i / 2) as f32 * row_h);
        changed |= g.toggle(&format!("light-{i}"), r, label, value);
        if g.hovered(r) {
            hint = Some(help);
        }
    }
    let r = Rect::new(x0, y + 2.0 * row_h, col_w * 2.0 + gap, BUTTON_H * s);
    if g.button("shafts", r, &format!("Light Rays: {}", cfg.shafts.label())) {
        cfg.shafts = cfg.shafts.next();
        changed = true;
    }
    if g.hovered(r) {
        hint = Some(match cfg.shafts {
            Shafts::Off => "Sunbeams through leaves and openings, and haze in fog. Off.",
            Shafts::Low => "Sunbeams and haze, 8 samples per ray. Moderate.",
            Shafts::High => "Sunbeams and haze, 16 samples per ray. Expensive.",
        });
    }
    y += 3.0 * row_h + 4.0 * s;
    if changed {
        cfg = cfg.detect_preset();
    }

    let note = hint.unwrap_or("Hover an option to see what it does. F3 shows each pass's GPU time.");
    g.label_centered(g.w / 2.0, y, note, gui::TEXT, 1.0);
    y += 18.0 * s;

    if cfg != st.lighting {
        st.lighting = cfg;
        ctx.settings_changed = true;
    }
    if g.button("lighting-done", column(g, y, 0), "Done") {
        return MenuAction::Pop;
    }
    MenuAction::None
}

fn controls(c: &mut ControlsScreen, g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    let s = g.s;
    heading(g, "Controls", 12.0 * s);
    let st = &mut *ctx.settings;

    // Capture a new binding.
    if let Some(action) = c.waiting {
        if c.armed {
            let key = g.input.pressed_keys().first().copied();
            let mouse = (0..g.input.mouse_pressed.len()).find(|&b| g.input.mouse_pressed[b]);
            let mut chosen = None;
            if key == Some(KeyCode::Escape) {
                c.waiting = None;
            } else if let Some(k) = key {
                if settings::is_reserved(k) {
                    c.note = Some(format!("{} is reserved", settings::key_name(k)));
                } else {
                    chosen = Some(Binding::Key(k));
                }
            } else if let Some(b) = mouse {
                chosen = Some(Binding::Mouse(b as u8));
            }
            if let Some(b) = chosen {
                st.bindings.insert(action, b);
                c.waiting = None;
                c.note = None;
                ctx.settings_changed = true;
            }
        } else {
            c.armed = true;
        }
    }

    let list = Rect::new(g.w / 2.0 - 170.0 * s, 32.0 * s, 340.0 * s, g.h - 32.0 * s - 46.0 * s);
    g.panel(list);
    let row_h = (BUTTON_H + 2.0) * s;
    let content = Action::ALL.len() as f32 * row_h + 4.0 * s;
    let max_scroll = (content - list.h).max(0.0);
    if g.hovered(list) && g.input.scroll != 0.0 {
        c.scroll = (c.scroll - g.input.scroll * row_h).clamp(0.0, max_scroll);
    }
    if max_scroll > 0.0 {
        let track = Rect::new(list.x + list.w - 4.0 * s, list.y + 2.0 * s, 2.0 * s, list.h - 4.0 * s);
        let thumb_h = (track.h * list.h / content).max(10.0 * s);
        let thumb_y = track.y + (track.h - thumb_h) * (c.scroll / max_scroll);
        g.batch.rect(track.x, track.y, track.w, track.h, [255, 255, 255, 20]);
        g.batch.rect(track.x, thumb_y, track.w, thumb_h, [200, 210, 230, 160]);
    }
    let conflicts = st.conflicts();
    for (i, action) in Action::ALL.iter().enumerate() {
        let y = list.y + 2.0 * s + i as f32 * row_h - c.scroll;
        if y < list.y || y + row_h > list.y + list.h + s {
            continue;
        }
        g.label(list.x + 8.0 * s, y + 6.0 * s, action.label(), gui::TEXT, 1.0);
        let r = Rect::new(list.x + list.w - 124.0 * s, y, 112.0 * s, BUTTON_H * s);
        let label = if c.waiting == Some(*action) {
            "> press a key <".to_string()
        } else {
            let mut l = st.binding(*action).label();
            if conflicts.contains(action) {
                l.push_str(" (!)");
            }
            l
        };
        if g.button(&format!("bind-{action:?}"), r, &label) && c.waiting.is_none() {
            c.waiting = Some(*action);
            c.armed = false;
            c.note = None;
        }
    }

    let y = g.h - 40.0 * s;
    let note = match &c.note {
        Some(n) => n.clone(),
        None if !conflicts.is_empty() => "(!) bound to more than one action".into(),
        None if c.waiting.is_some() => "Press a key or mouse button. Esc cancels.".into(),
        None => String::new(),
    };
    g.label_centered(g.w / 2.0, y - 11.0 * s, &note, gui::WARN, 1.0);
    let (l, r) = column(g, y, 0).split_h(GAP * s);
    if g.button("reset-keys", l, "Reset Keys") {
        for a in Action::ALL {
            st.bindings.insert(a, a.default_binding());
        }
        c.waiting = None;
        ctx.settings_changed = true;
    }
    if g.button("controls-done", r, "Done") && c.waiting.is_none() {
        return MenuAction::Pop;
    }
    MenuAction::None
}

fn pause(g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    let s = g.s;
    let y = g.h * 0.3;
    heading(g, "Game Menu", y - 28.0 * s);
    let mut action = MenuAction::None;
    let leave = match (&ctx.hosting, ctx.remote) {
        (Some(_), _) => "Back to the Server",
        (None, true) => "Leave the Server",
        (None, false) => "Save and Quit to Title",
    };
    if g.button("resume", column(g, y, 0), "Back to Game") {
        action = MenuAction::Resume;
    }
    if g.button("pause-settings", column(g, y, 1), "Settings") {
        action = MenuAction::Push(Screen::settings(ctx.settings));
    }
    if g.button("quit-title", column(g, y, 2), leave) {
        action = MenuAction::QuitToTitle;
    }
    let st = &*ctx.settings;
    let key = |a: Action| st.binding(a).label();
    let tips = [
        format!("{}: chat    {}: commands (Tab completes)", key(Action::Chat), key(Action::Command)),
        format!(
            "{}: spectator    {}: fly    {}: hide HUD    {}: debug",
            key(Action::ToggleSpectator),
            key(Action::ToggleFly),
            key(Action::ToggleHud),
            key(Action::ToggleDebug)
        ),
    ];
    let tips_y = y + (3.0 * (BUTTON_H + GAP) + 8.0) * s;
    let tips_w = tips.iter().map(|t| g.text_w(t, 1.0)).fold(0.0, f32::max) + 12.0 * s;
    g.panel(Rect::new(g.w / 2.0 - tips_w / 2.0, tips_y - 4.0 * s, tips_w, 30.0 * s));
    for (i, t) in tips.iter().enumerate() {
        g.label_centered(g.w / 2.0, tips_y + i as f32 * 11.0 * s, t, gui::MUTED, 1.0);
    }
    action
}

fn message(title: &str, body: &str, g: &mut Gui) -> MenuAction {
    let s = g.s;
    let y = g.h * 0.32;
    heading(g, title, y);
    let cols = ((g.w * 0.8) / (8.0 * s)) as usize;
    let mut line_y = y + 28.0 * s;
    for line in wrap_text(body, cols.max(20)) {
        g.label_centered(g.w / 2.0, line_y, &line, gui::TEXT, 1.0);
        line_y += 11.0 * s;
    }
    let label = "Back";
    if g.button("message-ok", column(g, line_y + 12.0 * s, 0), label) {
        return MenuAction::Pop;
    }
    MenuAction::None
}

/// What the update brings, and how it's getting on.
fn update(g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    let s = g.s;
    let Some(news) = ctx.updater.news() else {
        heading(g, "Looking for a new version", g.h * 0.32);
        return if g.button("update-back", column(g, g.h * 0.32 + 40.0 * s, 0), "Back") { MenuAction::Pop } else { MenuAction::None };
    };
    let status = ctx.updater.status();
    let cx = g.w / 2.0;
    let mut y = g.h * 0.16;
    heading(g, &format!("OpenCraft {}", news.version), y);
    y += 24.0 * s;
    g.label_centered(cx, y, &format!("You have {}. This one is {} to download.", oc_update::VERSION, human_bytes(news.size)), gui::MUTED, 1.0);
    y += 18.0 * s;

    let w = (320.0 * s).min(g.w - 16.0 * s);
    let cols = ((w - 28.0 * s) / (8.0 * s)) as usize;
    let lines = note_lines(&news, cols.max(16), 10);
    if !lines.is_empty() {
        let panel = Rect::new(cx - w / 2.0, y, w, (lines.len() as f32 * 11.0 + 9.0) * s);
        g.panel(panel);
        for (i, (first, line)) in lines.iter().enumerate() {
            let ly = y + (6.0 + i as f32 * 11.0) * s;
            if *first {
                g.batch.rect(panel.x + 9.0 * s, ly + 3.0 * s, 2.0 * s, 2.0 * s, gui::ACCENT);
            }
            g.label(panel.x + 18.0 * s, ly, line, gui::TEXT, 1.0);
        }
        y += panel.h + 10.0 * s;
    }

    let warn = |g: &mut Gui, y: &mut f32, text: &str, color| {
        for line in wrap_text(text, ((g.w * 0.8) / (8.0 * s)) as usize) {
            g.label_centered(cx, *y, &line, color, 1.0);
            *y += 11.0 * s;
        }
        *y += 5.0 * s;
    };
    // It brings older worlds up to date, but only from so far back.
    let loses_worlds = news.world_format > oc_server::storage::LEVEL_FORMAT;
    if loses_worlds {
        warn(g, &mut y, "The worlds you have now won't open in this version. They stay on your disk.", gui::WARN);
    }
    if let Status::Failed(why) = &status {
        warn(g, &mut y, &format!("That didn't work: {why}. You still have version {}.", oc_update::VERSION), gui::ERROR);
    }
    let stuck = ctx.updater.stuck();
    if let Some(why) = stuck {
        warn(g, &mut y, why, gui::WARN);
    }

    if let Status::Downloading(done) = status {
        let bar = column(g, y, 0);
        g.panel(bar);
        let edge = 2.0 * s;
        g.batch.rect(bar.x + edge, bar.y + edge, (bar.w - 2.0 * edge) * done, bar.h - 2.0 * edge, [62, 104, 160, 245]);
        let label = if done >= 1.0 { "Checking...".to_string() } else { format!("{:.0}%", done * 100.0) };
        g.label_centered(cx, bar.y + (bar.h - g.line_h()) / 2.0, &label, gui::TEXT, 1.0);
        if g.button("update-hide", column(g, y, 1), "Keep Playing Meanwhile") {
            return MenuAction::Pop;
        }
        return MenuAction::None;
    }
    let (l, r) = column(g, y, 0).split_h(GAP * s);
    let label = match status {
        Status::Ready => "Restart",
        Status::Failed(_) => "Try Again",
        _ => "Update",
    };
    if g.button_ex("update-go", l, label, stuck.is_none()) {
        if status == Status::Ready {
            return MenuAction::InstallUpdate;
        }
        ctx.updater.download();
    }
    if g.button("update-later", r, "Later") {
        return MenuAction::Pop;
    }
    MenuAction::None
}

/// The notes broken into lines, and whether each begins one.
fn note_lines(news: &Manifest, cols: usize, most: usize) -> Vec<(bool, String)> {
    let plain = |n: &String| n.chars().filter(|c| (' '..='~').contains(c)).collect::<String>();
    let mut out: Vec<(bool, String)> = Vec::new();
    for note in news.notes.iter().map(plain) {
        let lines = wrap_text(&note, cols);
        if out.len() + lines.len() > most {
            break;
        }
        out.extend(lines.into_iter().enumerate().map(|(i, l)| (i == 0, l)));
    }
    out
}

pub fn wrap_text(text: &str, cols: usize) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.lines() {
        let (mut line, mut long) = (String::new(), 0);
        for word in para.split_whitespace() {
            let len = word.chars().count();
            if long > 0 && long + 1 + len > cols {
                out.push(std::mem::take(&mut line));
                long = 0;
            }
            if long > 0 {
                line.push(' ');
                long += 1;
            }
            // A word too long for a line, such as a file's path, takes several.
            for c in word.chars() {
                if long >= cols.max(1) {
                    out.push(std::mem::take(&mut line));
                    long = 0;
                }
                line.push(c);
                long += 1;
            }
        }
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_words_go_over_several_lines() {
        assert_eq!(wrap_text("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap_text("at /a/long/path ok", 6), ["at", "/a/lon", "g/path", "ok"]);
        assert_eq!(wrap_text("héééé\n\nx", 3), ["héé", "éé", "", "x"]);
    }

    #[test]
    fn world_names_are_validated() {
        assert_eq!(validate_world_name("  My World (2) ").unwrap(), "My World (2)");
        assert!(validate_world_name("").is_err());
        assert!(validate_world_name(".hidden").is_err());
        assert!(validate_world_name("a/b").is_err());
        assert!(validate_world_name("..").is_err());
        assert!(["con", "NUL", "Com1", "LPT9"].iter().all(|n| validate_world_name(n).is_err()));
        assert!(["Connor", "COM", "COM10", "con 2"].iter().all(|n| validate_world_name(n).is_ok()));
    }

    #[test]
    fn seeds_parse_numbers_and_hash_text() {
        assert_eq!(parse_seed(""), None);
        assert_eq!(parse_seed(" 42 "), Some(42));
        assert_eq!(parse_seed("-1"), Some(u64::MAX));
        assert_eq!(parse_seed("glacier"), parse_seed("glacier"));
        assert_ne!(parse_seed("glacier"), parse_seed("Glacier"));
    }

    #[test]
    fn unique_names_and_listing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(unique_world_name(dir.path(), "New World"), "New World");
        std::fs::create_dir(dir.path().join("New World")).unwrap();
        std::fs::create_dir(dir.path().join("New World 2")).unwrap();
        assert_eq!(unique_world_name(dir.path(), "New World"), "New World 3");
        // Folders without a level.json aren't worlds.
        assert!(list_worlds(dir.path()).is_empty());
    }

    #[test]
    fn relative_times_read_naturally() {
        let now = SystemTime::now();
        assert_eq!(relative_time(now), "just now");
        assert_eq!(relative_time(now - std::time::Duration::from_secs(90)), "1 minute ago");
        assert_eq!(relative_time(now - std::time::Duration::from_secs(3 * 86_400)), "3 days ago");
    }
}
