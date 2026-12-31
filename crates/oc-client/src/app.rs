//! Window, event loop and the app's top-level state: menus, the running
//! session (an integrated server plus the client), and settings.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use oc_core::ViewDistance;
use oc_protocol::ClientEndpoint;
use oc_server::ServerStats;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{DeviceEvent, DeviceId, ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Fullscreen, Window, WindowId};

use crate::game::{self, Game, GpuInfo};
use crate::gui::{Gui, GuiState};
use crate::hosting::Hosting;
use crate::input::Input;
use crate::join;
use crate::menu::{self, MenuAction, MenuContext, PlayRequest, Screen};
use crate::mesher::BlockTable;
use crate::render::ui::UiBatch;
use crate::fx::ItemArt;
use crate::render::{Camera, FrameInput, ModelBatch, Renderer, textures};
use crate::server_window::{BackupsScreen, ServerScreen};
use crate::settings::{Action, Paths, Settings};
use crate::sound::{self, Sfx};
use crate::workers::Workers;
use oc_update::{Status, Updater};

/// What to do once the window is up.
pub enum Launch {
    Title,
    Play(PlayRequest),
    /// Join a server by its invite.
    Join(String),
}

pub struct AppOptions {
    pub paths: Paths,
    pub settings: Settings,
    pub launch: Launch,
    pub width: u32,
    pub height: u32,
    pub gen_threads: usize,
    pub client_threads: usize,
    /// Automated capture: write this file, then exit.
    pub screenshot: Option<PathBuf>,
    pub screenshot_delay: f32,
    /// Draw into an image this size, with the window hidden.
    pub offscreen: Option<(u32, u32)>,
    /// Screens to open on top at startup (for captures and quick access).
    pub open_menu: Option<String>,
    pub open_console: Option<String>,
    pub open_screen: Option<String>,
    pub hold_attack: bool,
    pub hold_forward: bool,
    pub zoom: bool,
    pub put_down: Option<f32>,
    pub parachute: bool,
    pub board: bool,
    pub hold_look: bool,
    pub ride: bool,
    pub drop: u32,
    pub camera: Option<crate::camera::CameraMode>,
    pub look: Option<(f32, f32)>,
    /// The data folder, if one was asked for; the next version gets it too.
    pub data_dir: Option<PathBuf>,
    /// Update without being asked.
    pub update_now: bool,
    pub cursor: Option<(f32, f32)>,
    pub debug_overlay: bool,
    /// Commands to run once in the first world opened.
    pub exec: Vec<String>,
    pub exec_late: Vec<(f32, String)>,
}

struct Gfx {
    window: Arc<Window>,
    renderer: Renderer,
    gpu: GpuInfo,
    table: BlockTable,
    art: Arc<ItemArt>,
}

struct Session {
    /// `None` when it's somebody else's, or hosted from a window here.
    server: Option<oc_server::ServerHandle>,
    /// It's somebody else's.
    remote: bool,
    game: Game,
    name: String,
    started: Instant,
    reported_loaded: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.game.disconnect();
        if let Some(server) = self.server.take() {
            server.shutdown();
        }
    }
}

pub struct App {
    opts: AppOptions,
    settings: Settings,
    gfx: Option<Gfx>,
    input: Input,
    gui: GuiState,
    ui: UiBatch,
    menus: Vec<Screen>,
    session: Option<Session>,
    /// The server that's running in this window.
    hosting: Option<Hosting>,
    /// Frames still to draw promptly, in a window that otherwise hardly
    /// changes.
    stir: u8,
    launch: Option<Launch>,
    grabbed: bool,
    /// There while you play, if Cmd does something in the game.
    menu_keys: Option<crate::platform::MenuKeysOff>,
    focused: bool,
    /// The window is fully covered or minimized.
    occluded: bool,
    pacing: Pacing,
    last_frame: Instant,
    /// When the system was last asked to have a frame drawn.
    asked: Instant,
    started: Instant,
    /// Settings changed since the last save.
    settings_dirty: bool,
    updater: Updater,
    /// Frames drawn until this version counts as working.
    unproven: u8,
    capture: Option<Capture>,
    exit_requested: bool,
    pub error: Option<anyhow::Error>,
}

struct Capture {
    path: PathBuf,
    ready_since: Option<Instant>,
    late_done: usize,
    requested: bool,
    /// Per-frame timings (ms) while waiting to capture: interval, update,
    /// scene build, render submit.
    frames: Vec<[f32; 4]>,
}

/// Mean, 50th, 99th percentile and max of one column of capture timings.
fn timing_summary(frames: &[[f32; 4]], col: usize) -> String {
    let mut v: Vec<f32> = frames.iter().map(|f| f[col]).collect();
    if v.is_empty() {
        return "-".into();
    }
    v.sort_by(f32::total_cmp);
    let pick = |q: f32| v[((v.len() - 1) as f32 * q).round() as usize];
    let mean = v.iter().sum::<f32>() / v.len() as f32;
    format!("mean {mean:.2} p50 {:.2} p99 {:.2} max {:.2}", pick(0.5), pick(0.99), v[v.len() - 1])
}

impl App {
    pub fn new(mut opts: AppOptions) -> Self {
        let launch = std::mem::replace(&mut opts.launch, Launch::Title);
        let settings = opts.settings.clone();
        let capture = opts.screenshot.clone().map(|path| Capture { path, ready_since: None, late_done: 0, requested: false, frames: Vec::new() });
        Self {
            launch: Some(launch),
            settings,
            gfx: None,
            input: Input::default(),
            gui: GuiState::default(),
            ui: UiBatch::default(),
            menus: Vec::new(),
            session: None,
            hosting: None,
            stir: 0,
            grabbed: false,
            menu_keys: None,
            focused: true,
            occluded: false,
            pacing: Pacing::default(),
            last_frame: Instant::now(),
            asked: Instant::now(),
            started: Instant::now(),
            settings_dirty: false,
            updater: Updater::new(opts.paths.updates()),
            unproven: 10,
            capture,
            exit_requested: false,
            error: None,
            opts,
        }
    }

    fn init(&mut self, event_loop: &ActiveEventLoop) -> anyhow::Result<()> {
        let mut attrs = Window::default_attributes()
            .with_title("OpenCraft")
            .with_inner_size(LogicalSize::new(self.opts.width, self.opts.height));
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowAttributesExtMacOS;
            // The click that focuses the window must not press a button.
            attrs = attrs.with_accepts_first_mouse(false);
        }
        #[cfg(windows)]
        {
            use winit::platform::windows::IconExtWindows;
            // The program's own, put there by build.rs.
            attrs = attrs.with_window_icon(winit::window::Icon::from_resource(1, None).ok());
        }
        if self.opts.offscreen.is_some() {
            attrs = attrs.with_visible(false);
        }
        if self.settings.fullscreen && self.capture.is_none() {
            attrs = attrs.with_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        let window = Arc::new(event_loop.create_window(attrs)?);
        let texture_set = textures::generate();
        let mut renderer = pollster::block_on(Renderer::new(Arc::clone(&window), self.settings.vsync, &texture_set, self.settings.lighting))?;
        if let Some((w, h)) = self.opts.offscreen {
            renderer.go_offscreen(w, h);
        }
        let table = BlockTable::new(|name| texture_set.layer(name));
        let art = Arc::new(ItemArt::new(&texture_set));
        let gpu = GpuInfo { present_mode: format!("{:?}", renderer.present_mode()), adapter: renderer.adapter_summary() };
        self.pacing.refresh = refresh_period(&window);
        self.gfx = Some(Gfx { window, renderer, gpu, table, art });
        if self.capture.is_none() {
            sound::set_volume(self.settings.ui_volume);
            sound::start();
        }
        self.updater.check();

        match self.launch.take().unwrap_or(Launch::Title) {
            Launch::Title => {
                self.menus = vec![self.home()];
                if let Some(version) = self.updater.undone() {
                    let body = format!("Version {version} didn't start, so you're back on {}. Your worlds are safe.", oc_update::VERSION);
                    self.menus.push(Screen::Message { title: "Update undone".into(), body });
                }
            }
            Launch::Play(req) if req.serve => {
                // A new version that can't open the world makes way for the
                // old one again, which only comes back if this one quits.
                let trial = crate::hosting::on_trial(&req.dir);
                match self.start_hosting(req) {
                    Err(e) if trial => return Err(e),
                    Err(e) => self.menus = vec![self.home(), couldnt_open(&e)],
                    Ok(()) => {}
                }
            }
            Launch::Play(req) => {
                if let Err(e) = self.start_session(req) {
                    self.menus = vec![self.home(), couldnt_open(&e)];
                }
            }
            Launch::Join(invite) => {
                self.menus = vec![self.home(), Screen::Servers(join::ServersScreen::new(&self.opts.paths))];
                let known = join::known(&self.opts.paths.servers()).into_iter().find(|k| k.invite == invite);
                self.join(known.unwrap_or(join::Known { invite, ..Default::default() }));
            }
        }
        if let Some(name) = self.opts.open_menu.clone() {
            self.open_named_menu(&name);
        }
        if let (Some(text), Some(s)) = (self.opts.open_console.clone(), &mut self.session) {
            s.game.console.open(&text, &Default::default());
        }
        Ok(())
    }

    fn open_named_menu(&mut self, name: &str) {
        let screen = match name {
            "title" => Screen::title(&self.opts.paths),
            "worlds" => Screen::Worlds(menu::WorldsScreen::new(&self.opts.paths)),
            "create" => Screen::CreateWorld(menu::CreateWorldScreen::new(&self.opts.paths, false)),
            "settings" => Screen::settings(&self.settings),
            "controls" => Screen::controls(),
            "lighting" => Screen::Lighting,
            "update" => Screen::Update,
            "servers" => Screen::Servers(join::ServersScreen::new(&self.opts.paths)),
            "pause" if self.session.is_some() => Screen::Pause,
            other => {
                if let Some(h) = self.hosting.as_ref().filter(|_| other == "backups") {
                    self.menus.push(Screen::Backups(BackupsScreen::new(h)));
                    return;
                }
                tracing::warn!("unknown menu '{other}' (title, worlds, create, settings, lighting, controls, pause, update, servers, backups)");
                return;
            }
        };
        if self.session.is_none() && self.menus.is_empty() {
            self.menus = vec![self.home()];
        }
        self.menus.push(screen);
    }

    /// What there is when nothing else is open.
    fn home(&self) -> Screen {
        match &self.hosting {
            Some(h) => Screen::Server(Box::new(ServerScreen::new(h))),
            None => Screen::title(&self.opts.paths),
        }
    }

    fn start_hosting(&mut self, req: PlayRequest) -> anyhow::Result<()> {
        self.end_session();
        self.hosting = None;
        self.hosting = Some(Hosting::open(&req, self.opts.gen_threads)?);
        self.menus = vec![self.home()];
        self.name_window(None);
        Ok(())
    }

    fn name_window(&self, world: Option<&str>) {
        let Some(gfx) = &self.gfx else { return };
        gfx.window.set_title(&match (world, &self.hosting) {
            (Some(w), _) => format!("OpenCraft - {w}"),
            (None, Some(h)) => format!("OpenCraft server - {}", h.name),
            (None, None) => "OpenCraft".into(),
        });
    }

    /// Starts joining a server; the screen that's shown waits for its answer.
    fn join(&mut self, server: join::Known) {
        // The others were steps on the way here.
        if !matches!(self.menus.last(), Some(Screen::Servers(_))) {
            self.menus.pop();
        }
        let key = oc_net::KeyPair::at(&self.opts.paths.key()).map_err(|e| format!("{e:#}"));
        self.menus.push(match key.and_then(|k| join::Joining::start(server, k, self.settings.player_name.clone())) {
            Ok(j) => Screen::Joining(j),
            Err(body) => Screen::Message { title: "Couldn't join".into(), body },
        });
    }

    fn start_session(&mut self, req: PlayRequest) -> anyhow::Result<()> {
        self.end_session();
        let server = oc_server::start(oc_server::ServerConfig {
            world_dir: req.dir.clone(),
            seed: req.seed,
            terrain: oc_core::Terrain::Torn,
            worker_threads: self.opts.gen_threads,
            autosave_interval: Duration::from_secs(30),
            game_mode: req.mode,
        })?;
        tracing::info!(world = %req.name, dir = %req.dir.display(), "opening world");
        let (conn, stats) = (server.connect(), Arc::clone(&server.stats));
        self.enter(conn, stats, Some(server), false, req.name);
        Ok(())
    }

    /// Goes into a world, wherever it is.
    fn enter(&mut self, conn: ClientEndpoint, stats: Arc<ServerStats>, server: Option<oc_server::ServerHandle>, remote: bool, name: String) {
        self.end_session();
        let gfx = self.gfx.as_mut().expect("graphics initialised");
        let workers = Workers::new(self.opts.client_threads, gfx.table.clone());
        let mut game = Game::new(conn, stats, &self.settings, workers, Arc::clone(&gfx.art));
        for cmd in self.opts.exec.drain(..) {
            game.run_command(cmd.trim_start_matches('/'));
        }
        gfx.renderer.clear_meshes();
        self.name_window(Some(&name));
        self.session = Some(Session { server, remote, game, name, started: Instant::now(), reported_loaded: false });
        self.menus.clear();
    }

    fn end_session(&mut self) {
        if let Some(s) = self.session.take() {
            tracing::info!(world = %s.name, "closing world");
            drop(s); // disconnects and saves
        }
        if let Some(gfx) = &mut self.gfx {
            gfx.renderer.clear_meshes();
        }
        self.name_window(None);
    }

    fn save_settings(&mut self) {
        if !self.settings_dirty {
            return;
        }
        self.settings_dirty = false;
        if let Err(e) = self.settings.save(&self.opts.paths.settings()) {
            tracing::error!("saving settings: {e:#}");
        }
    }

    /// Pushes settings to the renderer, window and game.
    fn apply_settings(&mut self) {
        self.settings.sanitize();
        sound::set_volume(self.settings.ui_volume);
        if let Some(gfx) = &mut self.gfx {
            gfx.renderer.set_vsync(self.settings.vsync);
            gfx.renderer.set_lighting(self.settings.lighting);
            gfx.gpu.present_mode = format!("{:?}", gfx.renderer.present_mode());
            let is_fs = gfx.window.fullscreen().is_some();
            if is_fs != self.settings.fullscreen && self.capture.is_none() {
                gfx.window.set_fullscreen(self.settings.fullscreen.then_some(Fullscreen::Borderless(None)));
            }
        }
        if let Some(s) = &mut self.session {
            s.game.apply_settings(&self.settings);
        }
    }

    fn set_grab(&mut self, grab: bool) {
        let Some(gfx) = &self.gfx else { return };
        let w = &gfx.window;
        if grab {
            let ok = w
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| w.set_cursor_grab(CursorGrabMode::Confined))
                .is_ok();
            w.set_cursor_visible(!ok);
            self.grabbed = ok;
        } else {
            let _ = w.set_cursor_grab(CursorGrabMode::None);
            w.set_cursor_visible(true);
            self.grabbed = false;
        }
        self.input.release_all();
    }

    fn wants_grab(&self) -> bool {
        self.focused
            && self.capture.is_none()
            && self.menus.is_empty()
            && self.session.as_ref().is_some_and(|s| !s.game.wants_cursor())
    }

    /// Escape closes the innermost thing: console, then menu, else pauses.
    fn handle_escape(&mut self) {
        if !self.input.pressed(KeyCode::Escape) {
            return;
        }
        if let Some(s) = &mut self.session
            && s.game.console.open
        {
            s.game.console.close();
            return;
        }
        if let Some(s) = &mut self.session
            && s.game.screen_open()
            && self.menus.is_empty()
        {
            sound::play(Sfx::Close);
            s.game.close_screen();
            return;
        }
        match self.menus.last() {
            Some(top) if top.captures_escape() => {}
            Some(Screen::Pause) => {
                sound::play(Sfx::Close);
                self.menus.clear();
            }
            Some(top) if top.escapable() => {
                sound::play(Sfx::Close);
                self.pop_menu();
            }
            Some(_) => {}
            None if self.session.is_some() => {
                sound::play(Sfx::Open);
                self.menus.push(Screen::Pause);
            }
            None => {}
        }
    }

    fn pop_menu(&mut self) {
        if let Some(Screen::Settings(_) | Screen::Controls(_)) = self.menus.pop() {
            self.save_settings();
        }
        self.gui.clear_focus();
        if let Some(top) = self.menus.last_mut() {
            top.refresh(&self.opts.paths);
        } else if self.session.is_none() {
            self.menus = vec![self.home()];
        }
    }

    fn handle_menu_action(&mut self, action: MenuAction) {
        match action {
            MenuAction::None => {}
            MenuAction::Push(s) => {
                self.gui.clear_focus();
                self.menus.push(s);
            }
            MenuAction::Pop => self.pop_menu(),
            MenuAction::Replace(s) => {
                self.menus.pop();
                self.gui.clear_focus();
                self.menus.push(s);
            }
            MenuAction::Play(req) => {
                let name = req.name.clone();
                if let Err(e) = if req.serve { self.start_hosting(req) } else { self.start_session(req) } {
                    tracing::error!("opening {name}: {e:#}");
                    self.menus = vec![self.home(), couldnt_open(&e)];
                }
            }
            MenuAction::Join(server) => self.join(server),
            MenuAction::Joined(j) => self.enter(j.conn, Default::default(), None, true, j.world),
            MenuAction::PlayHosted => {
                if let Some((conn, stats, name)) = self.hosting.as_ref().and_then(|h| Some((h.play()?, Arc::clone(&h.door.stats), h.name.clone()))) {
                    self.enter(conn, stats, None, false, name);
                }
            }
            MenuAction::StopServer => {
                self.end_session();
                self.hosting = None;
                self.name_window(None);
                self.menus = vec![self.home()];
            }
            MenuAction::GoBack(backup) => {
                self.end_session();
                let Some(h) = self.hosting.take() else { return };
                let done = h.go_back(&backup);
                let failed = done.as_ref().err().map(couldnt_open);
                self.hosting = done.ok();
                self.name_window(None);
                self.menus = std::iter::once(self.home()).chain(failed).collect();
            }
            MenuAction::Resume => self.menus.clear(),
            MenuAction::QuitToTitle => {
                self.end_session();
                self.menus = vec![self.home()];
            }
            MenuAction::QuitGame => self.exit_requested = true,
            MenuAction::InstallUpdate => self.install_update(),
        }
    }

    /// Puts the new version in place and quits, for it to open.
    fn install_update(&mut self) {
        // An open world is saved before anything is touched.
        self.end_session();
        let mut pass: Vec<String> = self.opts.data_dir.iter().flat_map(|d| ["--data-dir".into(), d.display().to_string()]).collect();
        let hosted = self.hosting.take().map(|h| (h.again(), h));
        let mut ready = Ok(());
        let mut again = None;
        if let Some((req, h)) = hosted {
            pass.extend(["--serve".into(), h.argument(&self.opts.paths.worlds())]);
            ready = h.make_way(&self.updater.news().map_or_else(String::new, |n| n.version));
            again = Some(req);
        }
        match ready.and_then(|()| self.updater.install(&pass)) {
            Ok(()) => self.exit_requested = true,
            Err(e) => {
                tracing::error!("installing the update: {e:#}");
                let body = format!("{e:#}\nNothing has changed: you still have version {}.", oc_update::VERSION);
                let trouble = Screen::Message { title: "Couldn't update".into(), body };
                if let Some(req) = again {
                    crate::hosting::stay(&req.dir);
                    match self.start_hosting(req) {
                        // It'd only try again and again.
                        Ok(()) => self.hosting.iter().for_each(|h| h.door.access.change(|r| r.update_when_empty = false)),
                        Err(e) => tracing::error!("opening the world again: {e:#}"),
                    }
                }
                self.menus = vec![self.home(), trouble];
            }
        }
    }

    fn frame(&mut self) -> anyhow::Result<()> {
        if self.opts.update_now {
            match self.updater.status() {
                Status::Available => self.updater.download(),
                Status::Ready => {
                    self.opts.update_now = false;
                    self.install_update();
                }
                _ => {}
            }
        }
        let now = Instant::now();
        let mut update_ms = 0.0;
        let interval = now - self.last_frame;
        if self.occluded && self.hardly_changes() {
            self.last_frame = now;
            return Ok(());
        }
        self.stir = self.stir.saturating_sub(1);
        let dt = interval.as_secs_f32().min(0.25);
        self.last_frame = now;
        let smooth = self.settings.vsync && self.settings.max_fps == 0 && self.settings.smooth_fps && !(self.occluded && self.capture.is_none());
        self.pacing.frame(smooth, interval);
        let (w, h) = self.gfx.as_ref().map(|g| g.renderer.size()).unwrap_or((1, 1));
        let s = self.settings.resolved_gui_scale((w, h));
        let (wf, hf) = (w as f32, h as f32);
        if let Some((x, y)) = self.opts.cursor {
            self.input.cursor = (x * wf, y * hf);
        }

        self.handle_escape();
        let rebinding = self.menus.last().is_some_and(|m| m.captures_escape());
        if !rebinding && self.input.action_pressed(&self.settings, Action::Fullscreen) {
            self.settings.fullscreen = !self.settings.fullscreen;
            self.settings_dirty = true;
            self.apply_settings();
            self.save_settings();
        }

        // Game first, with controls only when nothing is in front of it.
        // Automated captures never grab the mouse but still play.
        let controls = self.menus.is_empty() && (self.grabbed || self.capture.is_some());
        if self.opts.parachute
            && let (Some(sess), crate::settings::Binding::Key(k)) = (&self.session, self.settings.binding(crate::settings::Action::Jump))
        {
            self.input.key(k, sess.game.falling(), false);
        }
        if let Some(sess) = &mut self.session
            && sess.game.is_idle()
        {
            if let Some(name) = &self.opts.open_screen
                && sess.game.open_named_screen(name)
            {
                self.opts.open_screen = None;
            }
            if self.opts.board {
                self.opts.board = !sess.game.board_nearest();
            }
            if self.opts.ride
                && let crate::settings::Binding::Key(k) = self.settings.binding(crate::settings::Action::Jump)
            {
                let aboard = sess.game.board_nearest();
                self.input.key(k, aboard && !sess.game.fire_lit(), false);
                self.opts.ride = !sess.game.fire_lit();
            }
            if self.opts.hold_attack {
                self.input.mouse_held[0] = true;
            }
            if self.opts.hold_forward
                && let crate::settings::Binding::Key(k) = self.settings.binding(crate::settings::Action::Forward)
            {
                self.input.key(k, true, true);
            }
            if self.opts.zoom
                && let crate::settings::Binding::Key(k) = self.settings.binding(crate::settings::Action::Zoom)
            {
                self.input.key(k, true, true);
            }
            if self.opts.drop > 0 {
                self.opts.drop -= 1;
                sess.game.drop_held();
            }
            if let Some((yaw, pitch)) = self.opts.look {
                sess.game.set_look(yaw.to_radians(), pitch.to_radians());
                // A cannon turns you with it, so there it's held.
                if !self.opts.hold_look {
                    self.opts.look = None;
                }
            }
            if let Some(mode) = self.opts.camera.take() {
                sess.game.set_camera_mode(mode);
            }
            if self.opts.debug_overlay {
                sess.game.show_debug = true;
                self.opts.debug_overlay = false;
            }
        }
        self.ui.clear();
        if let Some(sess) = &mut self.session {
            let gfx = self.gfx.as_mut().expect("graphics initialised");
            if self.grabbed && self.input.mouse_delta != (0.0, 0.0) {
                sess.game.look(self.input.mouse_delta.0, self.input.mouse_delta.1);
            }
            let screen_input = self.menus.is_empty() && self.focused;
            sess.game.update(dt, &self.input, controls, screen_input, &mut self.gui.clipboard, (s, wf, hf), &mut gfx.renderer);
            update_ms = now.elapsed().as_secs_f32() * 1000.0;
            if !sess.reported_loaded && sess.game.is_idle() {
                sess.reported_loaded = true;
                tracing::info!(secs = format!("{:.2}", sess.started.elapsed().as_secs_f32()), "view fully loaded and meshed");
            }
            if sess.game.take_screenshot_request() {
                let stamp = chrono_stamp();
                let path = self.opts.paths.screenshots().join(format!("opencraft-{stamp}.png"));
                gfx.renderer.request_screenshot(path.clone());
                sess.game.toast("Screenshot saved");
            }
            if let Some(h) = sess.game.hinted() {
                self.settings.hinted.clone_from(h);
                self.settings_dirty = true;
            }
            sess.game.build_hud(&mut self.ui, s, wf, hf, &gfx.gpu, self.input.cursor);
        }

        // Menus on top.
        if let Some(top) = self.menus.last_mut() {
            if self.session.is_some() {
                self.ui.rect(0.0, 0.0, wf, hf, [16, 13, 18, 170]);
            } else {
                title_backdrop(&mut self.ui, wf, hf);
            }
            let mut ctx = MenuContext {
                settings: &mut self.settings,
                paths: &self.opts.paths,
                settings_changed: false,
                in_game: self.session.is_some(),
                remote: self.session.as_ref().is_some_and(|s| s.remote),
                updater: &self.updater,
                hosting: self.hosting.as_mut(),
                data_dir: self.opts.data_dir.as_deref(),
            };
            let mut g = Gui::new(&mut self.ui, &self.input, &mut self.gui, s, wf, hf);
            let action = menu::draw(top, &mut g, &mut ctx);
            if ctx.settings_changed {
                self.settings_dirty = true;
                self.apply_settings();
            }
            self.handle_menu_action(action);
        }

        if let Some(reason) = self.session.as_ref().and_then(|s| s.game.disconnected.clone()) {
            tracing::warn!("disconnected: {reason}");
            self.end_session();
            self.menus = vec![self.home(), Screen::Message { title: "Disconnected".into(), body: reason }];
        }
        self.update_capture(now);
        self.input.end_frame();

        // Its inventory too: there it drops a whole stack.
        let playing = self.session.is_some() && self.menus.is_empty();
        if self.menu_keys.is_some() != (playing && self.settings.uses_super()) {
            self.menu_keys = if self.menu_keys.is_some() { None } else { Some(crate::platform::MenuKeysOff::new()) };
        }
        let want = self.wants_grab();
        if want != self.grabbed {
            self.set_grab(want);
        }

        let gfx = self.gfx.as_mut().expect("graphics initialised");
        match &mut self.session {
            Some(sess) => {
                let t_build = Instant::now();
                let input = sess.game.frame(&self.ui);
                let t_render = Instant::now();
                let stats = gfx.renderer.render(&input)?;
                let t_end = Instant::now();
                sess.game.set_render_stats(stats);
                if let Some(c) = &mut self.capture
                    && c.ready_since.is_some()
                    && !c.requested
                {
                    let ms = |a: Instant, b: Instant| (b - a).as_secs_f32() * 1000.0;
                    c.frames.push([dt * 1000.0, update_ms, ms(t_build, t_render), ms(t_render, t_end)]);
                }
            }
            None => {
                let t = self.started.elapsed().as_secs_f32();
                let frame = FrameInput {
                    camera: Camera {
                        pos: glam::DVec3::new(0.0, 80.0, 0.0),
                        yaw: t * 0.02,
                        pitch: 0.28,
                        fov_y: 70f32.to_radians(),
                    },
                    sky: game::sky_params(0.06, 0.0, ViewDistance { horizontal: 12, vertical: 4 }, false, t, 0.0),
                    selection: None,
                    models: &ModelBatch::default(),
                    ui: &self.ui,
                    chart: None,
                    world: None,
                    water: None,
                    held_light: None,
                    far: None,
                    loaded: (0.0, 0.0),
                };
                match gfx.renderer.render(&frame) {
                    // People may be playing: that matters more than a picture.
                    Err(e) if self.hosting.is_some() => tracing::error!("drawing the window: {e:#}"),
                    done => drop(done?),
                }
            }
        }
        if self.unproven > 0 {
            self.unproven -= 1;
            if self.unproven == 0 {
                self.updater.say_started();
            }
        }
        Ok(())
    }

    fn update_capture(&mut self, now: Instant) {
        let Some(c) = &mut self.capture else { return };
        if c.requested {
            let pending = self.gfx.as_ref().is_some_and(|g| g.renderer.screenshot_pending());
            if !pending {
                self.exit_requested = true;
            }
            return;
        }
        let ready = match &self.session {
            Some(s) => s.game.is_idle(),
            None => true,
        };
        // Walking forward keeps streaming in new chunks: count from the first
        // time the world was idle.
        let moving = (self.opts.hold_forward || c.late_done > 0) && c.ready_since.is_some();
        if !ready && !moving {
            c.ready_since = None;
            return;
        }
        let since = *c.ready_since.get_or_insert(now);
        while let (Some((lead, cmd)), Some(s)) = (self.opts.exec_late.get(c.late_done), &mut self.session)
            && (now - since).as_secs_f32() >= self.opts.screenshot_delay - lead
        {
            s.game.run_command(cmd);
            c.late_done += 1;
        }
        if let (Some(lead), Some(s)) = (self.opts.put_down, &mut self.session)
            && (now - since).as_secs_f32() >= self.opts.screenshot_delay - lead
        {
            s.game.put_down_held();
            self.opts.put_down = None;
            // From here on it looks where the cannon points.
            self.opts.look = None;
        }
        if (now - since).as_secs_f32() >= self.opts.screenshot_delay
            && let Some(gfx) = &mut self.gfx
        {
            gfx.renderer.request_screenshot(c.path.clone());
            c.requested = true;
            // Skip the first second: streaming and shader warm-up.
            let skip = c.frames.len().min(60);
            let f = &c.frames[skip..];
            tracing::info!(
                frames = f.len(),
                interval = timing_summary(f, 0),
                update = timing_summary(f, 1),
                build = timing_summary(f, 2),
                render = timing_summary(f, 3),
                "capture frame timings (ms)"
            );
        }
    }

    /// A server's window is only drawn again when there's a reason to, or a
    /// couple of times a second.
    fn hardly_changes(&self) -> bool {
        self.hosting.is_some() && self.session.is_none() && self.capture.is_none()
    }

    fn shutdown(&mut self) {
        self.end_session();
        self.hosting = None;
        self.save_settings();
    }
}

fn couldnt_open(e: &anyhow::Error) -> Screen {
    Screen::Message { title: "Couldn't open the world".into(), body: format!("{e:#}") }
}

/// Darkens the sky behind title menus, heavier towards the bottom.
fn title_backdrop(ui: &mut UiBatch, w: f32, h: f32) {
    ui.gradient(0.0, 0.0, w, h * 0.5, [0, 0, 0, 30], [0, 0, 0, 90]);
    ui.gradient(0.0, h * 0.5, w, h * 0.5, [0, 0, 0, 90], [0, 0, 0, 200]);
}

/// `YYYYMMDD-HHMMSS` in UTC, for file names.
fn chrono_stamp() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem / 60 % 60, rem % 60)
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_none()
            && let Err(e) = self.init(event_loop)
        {
            self.error = Some(e);
            event_loop.exit();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if self.gfx.is_none() {
            return;
        }
        // Automated captures ignore whatever the real mouse is doing.
        let pointer = matches!(
            event,
            WindowEvent::CursorMoved { .. } | WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. }
        );
        if pointer && self.capture.is_some() {
            return;
        }
        self.stir = 3;
        match event {
            WindowEvent::CloseRequested => {
                let playing = self.hosting.as_ref().is_some_and(|h| h.door.board.here().iter().any(|p| p.delay.is_some()));
                if playing && !matches!(self.menus.last(), Some(Screen::StopServer)) {
                    self.end_session();
                    self.menus = vec![self.home(), Screen::StopServer];
                } else {
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(size) => {
                // How Windows says that a window has been minimized.
                if cfg!(windows) {
                    self.occluded = size.width == 0;
                }
                if self.opts.offscreen.is_none()
                    && let Some(g) = &mut self.gfx
                {
                    g.renderer.resize(size.width, size.height);
                    self.pacing.refresh = refresh_period(&g.window);
                }
            }
            WindowEvent::Moved(_) => {
                if let Some(g) = &self.gfx {
                    self.pacing.refresh = refresh_period(&g.window);
                }
            }
            WindowEvent::Occluded(occluded) => self.occluded = occluded,
            WindowEvent::Focused(focused) => {
                self.focused = focused;
                if !focused {
                    if self.grabbed {
                        self.set_grab(false);
                    }
                    self.input.release_all();
                    let console = self.session.as_ref().is_some_and(|s| s.game.console.open);
                    if self.session.is_some() && self.menus.is_empty() && !console && self.capture.is_none() {
                        self.menus.push(Screen::Pause);
                    }
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                let st = m.state();
                self.input.modifiers =
                    crate::input::Modifiers { shift: st.shift_key(), ctrl: st.control_key(), alt: st.alt_key(), logo: st.super_key() };
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(code) = event.physical_key else { return };
                let down = event.state == ElementState::Pressed;
                self.input.key(code, down, event.repeat);
                if down
                    && let Some(text) = &event.text
                {
                    self.input.typed(text);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.input.cursor = (position.x as f32, position.y as f32);
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let idx = match button {
                    MouseButton::Left => 0,
                    MouseButton::Right => 1,
                    MouseButton::Middle => 2,
                    MouseButton::Back => 3,
                    MouseButton::Forward => 4,
                    MouseButton::Other(_) => return,
                };
                self.input.mouse(idx, state == ElementState::Pressed);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                match delta {
                    MouseScrollDelta::LineDelta(_, y) => {
                        self.input.scroll += y;
                        // One, however fast it's turned.
                        self.input.clicks += if y == 0.0 { 0.0 } else { y.signum() };
                    }
                    MouseScrollDelta::PixelDelta(p) => {
                        self.input.scroll += (p.y / 40.0) as f32;
                        self.input.swipe += p.y as f32;
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.frame() {
                    self.error = Some(e);
                    event_loop.exit();
                    return;
                }
                if self.exit_requested {
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn device_event(&mut self, _el: &ActiveEventLoop, _id: DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = event
            && self.grabbed
        {
            self.input.mouse_delta.0 += delta.0;
            self.input.mouse_delta.1 += delta.1;
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if crate::asked_to_quit() {
            el.exit();
            return;
        }
        // Here, and not with the drawing, which stops while the window is
        // out of sight.
        if self.hosting.as_mut().is_some_and(|h| h.tend(&self.updater)) {
            self.install_update();
            if self.exit_requested {
                el.exit();
                return;
            }
        }
        let Some(g) = &self.gfx else { return };
        if self.opts.offscreen.is_some() {
            // Hidden windows are never asked to redraw.
            el.set_control_flow(ControlFlow::Poll);
            if let Err(e) = self.frame() {
                self.error = Some(e);
                self.exit_requested = true;
            }
            if self.exit_requested {
                el.exit();
            }
            return;
        }
        // Hidden behind other windows: tick slowly instead of rendering
        // frames nobody sees.
        let period = if self.hardly_changes() && self.stir == 0 {
            Some(Duration::from_millis(500))
        } else if self.occluded && self.capture.is_none() {
            Some(Duration::from_millis(100))
        } else if self.settings.max_fps > 0 {
            Some(Duration::from_secs_f64(1.0 / self.settings.max_fps as f64))
        } else if self.pacing.half {
            self.pacing.refresh.map(|r| r * 2)
        } else {
            None
        };
        match period {
            Some(p) => {
                // With vsync, aim a little early: the present waits for the
                // next refresh anyway, which keeps frames on the beat.
                let slack = if self.settings.vsync { Duration::from_micros(1500) } else { Duration::ZERO };
                let now = Instant::now();
                let due = self.last_frame.max(self.asked) + p.saturating_sub(slack);
                if now >= due {
                    self.asked = now;
                    if cfg!(windows) && self.occluded {
                        // Windows never asks a minimized window to draw.
                        el.set_control_flow(ControlFlow::WaitUntil(now + p));
                        if let Err(e) = self.frame() {
                            self.error = Some(e);
                            el.exit();
                        }
                        return;
                    }
                    el.set_control_flow(ControlFlow::Poll);
                    g.window.request_redraw();
                } else {
                    el.set_control_flow(ControlFlow::WaitUntil(due));
                }
            }
            None => {
                el.set_control_flow(ControlFlow::Poll);
                g.window.request_redraw();
            }
        }
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn stamps_are_civil_dates() {
        let s = super::chrono_stamp();
        assert_eq!(s.len(), 15);
        assert!(s.starts_with("20"));
    }
}

/// The display's refresh period, where the monitor reports one.
fn refresh_period(window: &Window) -> Option<Duration> {
    let mhz = window.current_monitor()?.refresh_rate_millihertz()?;
    (mhz >= 20_000).then(|| Duration::from_secs_f64(1000.0 / mhz as f64))
}

/// "Smooth" frame pacing: when the GPU keeps missing the display's refresh,
/// frames alternate between one and two refreshes, which reads as judder.
/// Then run at exactly half the rate. While at half rate nothing says whether
/// the full rate would fit again (the GPU clocks down), so it tries the full
/// rate now and then, backing off while the scene stays heavy.
#[derive(Default)]
struct Pacing {
    refresh: Option<Duration>,
    half: bool,
    /// Frames and missed refreshes in the current window (at the full rate).
    frames: u32,
    missed: u32,
    window_start: Option<Instant>,
    /// When the rate last changed.
    changed: Option<Instant>,
    /// How long to stay at half rate before trying the full rate again.
    probe_wait: Duration,
}

impl Pacing {
    const WINDOW: Duration = Duration::from_millis(750);
    /// Share of frames that may miss a refresh before the rate halves.
    const MISS_SHARE: f32 = 0.15;
    const PROBE_MIN: Duration = Duration::from_secs(3);
    const PROBE_MAX: Duration = Duration::from_secs(60);

    /// Called once per frame with the time since the previous one.
    fn frame(&mut self, enabled: bool, interval: Duration) {
        let Some(refresh) = self.refresh.filter(|_| enabled) else {
            *self = Self { refresh: self.refresh, ..Default::default() };
            return;
        };
        let now = Instant::now();
        let since_change = self.changed.map_or(Duration::MAX, |t| now - t);
        if self.half {
            if since_change >= self.probe_wait.max(Self::PROBE_MIN) {
                self.half = false;
                self.changed = Some(now);
                self.window_start = None;
            }
            return;
        }
        let start = *self.window_start.get_or_insert(now);
        self.frames += 1;
        if interval > refresh.mul_f32(1.5) {
            self.missed += 1;
        }
        if now - start < Self::WINDOW {
            return;
        }
        let share = self.missed as f32 / self.frames.max(1) as f32;
        (self.frames, self.missed, self.window_start) = (0, 0, None);
        if share > Self::MISS_SHARE {
            // Dropping right after a probe: the scene is still heavy, so wait
            // longer before the next one.
            let failed_probe = since_change < Self::WINDOW * 2;
            self.probe_wait = if failed_probe { (self.probe_wait * 2).clamp(Self::PROBE_MIN, Self::PROBE_MAX) } else { Self::PROBE_MIN };
            self.half = true;
            self.changed = Some(now);
            tracing::debug!(missed = share, next_probe = ?self.probe_wait, "frame pacing: half rate");
        }
    }
}

#[cfg(test)]
mod pacing_tests {
    use super::*;

    fn run(p: &mut Pacing, interval_ms: f32, for_ms: u64) {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_millis(for_ms) {
            p.frame(true, Duration::from_secs_f32(interval_ms / 1000.0));
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn pacing_halves_on_missed_refreshes_and_probes_back() {
        let mut p = Pacing { refresh: Some(Duration::from_micros(8333)), ..Default::default() };
        run(&mut p, 8.4, 900);
        assert!(!p.half, "on time");
        run(&mut p, 16.7, 900);
        assert!(p.half, "missing every refresh halves the rate");
        assert_eq!(p.probe_wait, Pacing::PROBE_MIN);
        // Pretend the probe time has come.
        p.changed = Some(Instant::now() - Pacing::PROBE_MIN);
        p.frame(true, Duration::from_millis(17));
        assert!(!p.half, "tries the full rate again");
        // Still too heavy: back to half, and the next probe waits longer.
        run(&mut p, 16.7, 900);
        assert!(p.half);
        assert_eq!(p.probe_wait, Pacing::PROBE_MIN * 2);
        // Turning it off goes straight back to the full rate.
        p.frame(false, Duration::from_millis(17));
        assert!(!p.half);
    }
}
