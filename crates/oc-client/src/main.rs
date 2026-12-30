//! OpenCraft client entry point. Opens the title screen, or with `--new`,
//! `--continue` or `--world` goes straight into a world run by an integrated
//! authoritative server connected in-process.

// No black console window beside the game on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ambience;
mod app;
mod body;
mod camera;
mod cannon_panel;
mod card;
mod chart;
mod console;
mod creatures;
mod far;
mod field_guide;
mod fx;
mod game;
mod gui;
mod guide;
mod help;
mod gunner;
mod headless;
mod hosting;
mod input;
mod inv_screen;
mod item_art;
mod join;
mod menu;
mod mesher;
mod moving;
mod others;
mod platform;
mod render;
mod rides;
mod server_window;
mod settings;
mod sight;
mod solids;
mod sound;
mod vitals_hud;
mod waters;
mod wires;
mod workers;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use clap::Parser;
use winit::event_loop::{ControlFlow, EventLoop};

use crate::app::{AppOptions, Launch};
use crate::menu::PlayRequest;
use crate::settings::{Paths, Settings};

#[derive(Parser, Debug, Clone)]
#[command(name = "opencraft", version = oc_update::VERSION, about = "OpenCraft voxel sandbox")]
pub struct Args {
    /// Skip the title screen: create a fresh world and jump in.
    #[arg(long, conflicts_with_all = ["world", "world_dir", "continue_"])]
    pub new: bool,
    /// Skip the title screen: open the most recently played world (or create one).
    #[arg(long = "continue", conflicts_with_all = ["world", "world_dir"])]
    pub continue_: bool,
    /// Open (or create) the world with this name.
    #[arg(long)]
    pub world: Option<String>,
    /// Open (or create) a world at an explicit folder.
    #[arg(long)]
    pub world_dir: Option<PathBuf>,
    /// Host the world with this name (or at this folder) for others to join.
    #[arg(long, value_name = "WORLD", conflicts_with_all = ["world", "world_dir", "continue_", "new"])]
    pub serve: Option<String>,
    /// With --serve: no window; commands are read from the terminal.
    #[arg(long, requires = "serve")]
    pub headless: bool,
    /// Join a server, with an invite from its owner.
    #[arg(long, value_name = "INVITE", conflicts_with_all = ["world", "world_dir", "continue_", "new", "serve"])]
    pub join: Option<String>,
    /// Seed for a newly created world (number or text). Ignored for existing worlds.
    #[arg(long)]
    pub seed: Option<String>,
    /// Game mode for a newly created world: survival or creative.
    #[arg(long, value_parser = ["survival", "creative"])]
    pub mode: Option<String>,
    /// Folder for settings, worlds and screenshots
    /// (default: ~/Library/Application Support/OpenCraft, or
    /// %LOCALAPPDATA%\OpenCraft on Windows).
    #[arg(long)]
    pub data_dir: Option<PathBuf>,

    // Overrides for this run; settings changed in-game are still saved.
    /// Horizontal view distance in chunks (32 blocks each).
    #[arg(long)]
    pub view: Option<u8>,
    /// Vertical view distance in chunks.
    #[arg(long)]
    pub view_vertical: Option<u8>,
    #[arg(long)]
    pub fov: Option<f32>,
    /// Mouse sensitivity multiplier (1.0 = default).
    #[arg(long)]
    pub sensitivity: Option<f32>,
    /// Brightness, 0 (moody) to 1 (bright).
    #[arg(long)]
    pub brightness: Option<f32>,
    /// Uncapped frame rate.
    #[arg(long)]
    pub no_vsync: bool,
    /// Cap the frame rate (0 = no cap).
    #[arg(long)]
    pub max_fps: Option<u16>,
    /// Lighting quality: fast or fancy.
    #[arg(long)]
    pub lighting: Option<String>,
    #[arg(long)]
    pub name: Option<String>,

    #[arg(long, default_value_t = 1600, default_value_if("serve", clap::builder::ArgPredicate::IsPresent, "1360"))]
    pub width: u32,
    #[arg(long, default_value_t = 900)]
    pub height: u32,
    /// Capture a screenshot once ready (world loaded, or menus drawn), then exit.
    #[arg(long)]
    pub screenshot: Option<PathBuf>,
    /// Seconds to wait once ready before the automatic screenshot.
    #[arg(long, default_value_t = 0.5)]
    pub screenshot_delay: f32,
    /// Draw into a hidden image of this many pixels ("3456x2234") instead of
    /// a window, as fast as the GPU goes, and report its median time per pass
    /// with the screenshot.
    #[arg(long, hide = true, value_parser = parse_size)]
    pub offscreen: Option<(u32, u32)>,
    /// Open a menu at startup: title, worlds, create, settings, lighting,
    /// controls, pause, update, servers, backups.
    #[arg(long, hide = true)]
    pub open_menu: Option<String>,
    /// Open the chat/command bar at startup with this text.
    #[arg(long, hide = true)]
    pub open_console: Option<String>,
    /// Open an inventory screen once the world loads: inventory, creative.
    #[arg(long, hide = true)]
    pub open_screen: Option<String>,
    /// Camera to start in: first, shoulder or front (F5 cycles in game).
    #[arg(long, value_parser = parse_camera)]
    pub camera: Option<camera::CameraMode>,
    /// Look direction once the world loads: "yaw,pitch" in degrees (yaw 0
    /// faces north, -Z; positive pitch looks up). For captures.
    #[arg(long, hide = true, value_parser = parse_look, allow_hyphen_values = true)]
    pub look: Option<(f32, f32)>,
    /// Hold the attack button once the world loads (for captures).
    #[arg(long, hide = true)]
    pub hold_attack: bool,
    /// Hold the walk-forward key once the world loads (for captures).
    #[arg(long, hide = true)]
    pub hold_forward: bool,
    /// Hold the zoom key once the world loads (for captures).
    #[arg(long, hide = true)]
    pub zoom: bool,
    /// Put down the ride in hand where you look, so many seconds before the
    /// screenshot (for captures).
    #[arg(long, hide = true)]
    pub put_down: Option<f32>,
    /// Tap jump whenever falling, to open a parachute (for captures).
    #[arg(long, hide = true)]
    pub parachute: bool,
    /// Get into the nearest ride (for captures).
    #[arg(long, hide = true)]
    pub board: bool,
    /// Get into the nearest ride and light its fire (for captures).
    #[arg(long, hide = true)]
    pub ride: bool,
    /// Drop this many of the held item, one a frame, once the world loads
    /// (for captures).
    #[arg(long, hide = true, default_value_t = 0)]
    pub drop: u32,
    /// Where the mouse is, in parts of the window's width and height, as
    /// "0.5,0.5" (for captures).
    #[arg(long, hide = true, value_parser = parse_look, allow_hyphen_values = true)]
    pub cursor: Option<(f32, f32)>,
    /// Show the debug overlay (F3) from the start.
    #[arg(long, hide = true)]
    pub debug_overlay: bool,
    /// Run a command after joining, e.g. --exec "time set midnight" (repeatable).
    #[arg(long = "exec", value_name = "COMMAND")]
    pub exec: Vec<String>,
    /// Run a command this many seconds before the screenshot, as
    /// "seconds:command" (for captures of things in motion).
    #[arg(long, hide = true)]
    pub exec_late: Vec<String>,
    /// Take a new version without being asked, if there is one (for tests).
    #[arg(long, hide = true)]
    pub update_now: bool,
    /// Print the oldest format of worlds this version still opens, and exit.
    #[arg(long, hide = true)]
    pub world_format: bool,
    /// Worker threads for terrain generation (default: half the cores).
    #[arg(long)]
    pub gen_threads: Option<usize>,
}

impl Args {
    fn cores() -> usize {
        std::thread::available_parallelism().map_or(4, |n| n.get())
    }

    fn gen_threads(&self) -> usize {
        self.gen_threads.unwrap_or((Self::cores() / 2).max(2))
    }

    fn client_threads(&self) -> usize {
        (Self::cores().saturating_sub(self.gen_threads()).saturating_sub(1)).max(2)
    }

    fn apply_overrides(&self, s: &mut Settings) {
        if let Some(v) = self.view {
            s.view_distance = v;
        }
        if let Some(v) = self.view_vertical {
            s.view_vertical = v;
        }
        if let Some(v) = self.fov {
            s.fov = v;
        }
        if let Some(v) = self.sensitivity {
            s.mouse_sensitivity = v;
        }
        if let Some(name) = &self.lighting {
            match render::config::Preset::ALL.into_iter().find(|p| p.label().eq_ignore_ascii_case(name)) {
                Some(p) => s.lighting = render::LightingConfig::preset(p),
                None => tracing::warn!("unknown lighting preset {name:?}"),
            }
        }
        if let Some(v) = self.brightness {
            s.brightness = v;
        }
        if let Some(v) = self.max_fps {
            s.max_fps = v;
        }
        if self.no_vsync {
            s.vsync = false;
        }
        if let Some(n) = &self.name {
            s.player_name = n.clone();
        }
        s.sanitize();
    }

    fn launch(&self, paths: &Paths) -> Result<Launch> {
        let seed = self.seed.as_deref().and_then(menu::parse_seed);
        let worlds = paths.worlds();
        let mode = match self.mode.as_deref() {
            Some("creative") => oc_core::GameMode::Creative,
            _ => oc_core::GameMode::Survival,
        };
        let req = |name: String, dir: PathBuf| Launch::Play(PlayRequest { name, dir, seed, mode, serve: self.serve.is_some() });
        let by_path = self.serve.as_deref().map(Path::new).filter(|p| p.is_absolute());
        Ok(if let Some(invite) = &self.join {
            Launch::Join(invite.clone())
        } else if let Some(dir) = self.world_dir.as_deref().or(by_path) {
            let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("world").to_string();
            req(name, dir.to_path_buf())
        } else if let Some(name) = self.world.as_ref().or(self.serve.as_ref()) {
            let name = menu::validate_world_name(name).map_err(anyhow::Error::msg).context("the world's name")?;
            req(name.clone(), worlds.join(name))
        } else if self.continue_ {
            match menu::last_played(&worlds) {
                Some(w) => req(w.name, w.dir),
                None => {
                    let name = menu::unique_world_name(&worlds, "New World");
                    req(name.clone(), worlds.join(name))
                }
            }
        } else if self.new {
            let name = menu::unique_world_name(&worlds, "New World");
            req(name.clone(), worlds.join(name))
        } else {
            Launch::Title
        })
    }
}

static QUIT: AtomicBool = AtomicBool::new(false);

/// Whether the system, or somebody at a terminal, wants the program to end.
pub fn asked_to_quit() -> bool {
    QUIT.load(Ordering::Relaxed)
}

fn main() -> Result<()> {
    // The old version seeing off the new one: no window, no worlds.
    let mut given = std::env::args().skip(1);
    if given.next().as_deref() == Some("--finish-update") {
        return oc_update::install::finish(&given.collect::<Vec<_>>());
    }
    let args = Args::parse();
    if args.world_format {
        println!("{}", oc_server::storage::OLDEST_FORMAT);
        return Ok(());
    }
    let done = play(&args);
    if let Err(e) = &done {
        tracing::error!("{e:#}");
        // Nobody is there to press OK while taking pictures.
        #[cfg(all(windows, not(debug_assertions)))]
        if args.screenshot.is_none() {
            show_error(&format!("OpenCraft couldn't go on: {e:#}"));
        }
    }
    done
}

fn play(args: &Args) -> Result<()> {
    let root = match &args.data_dir {
        Some(d) => d.clone(),
        None => Paths::default_root().context("no application data directory")?,
    };
    let paths = Paths::new(root);
    std::fs::create_dir_all(paths.worlds()).with_context(|| format!("creating {}", paths.worlds().display()))?;
    start_log(&paths);
    let mut settings = Settings::load(&paths.settings());
    if !paths.settings().exists() {
        // Write defaults so the file is there to inspect or edit.
        if let Err(e) = settings.save(&paths.settings()) {
            tracing::warn!("writing default settings: {e:#}");
        }
    }
    args.apply_overrides(&mut settings);
    tracing::info!(data = %paths.root.display(), "OpenCraft {}", oc_update::VERSION);

    // Asked nicely, it saves first. Asked twice, it goes at once.
    if let Err(e) = ctrlc::set_handler(|| {
        if QUIT.swap(true, Ordering::Relaxed) {
            std::process::exit(1);
        }
    }) {
        tracing::warn!("can't tell when to quit: {e}");
    }
    let launch = args.launch(&paths)?;
    if args.headless
        && let Launch::Play(req) = &launch
    {
        return headless::run(req, args.gen_threads(), &oc_update::Updater::new(paths.updates()));
    }

    let opts = AppOptions {
        launch,
        paths,
        settings,
        width: args.width,
        height: args.height,
        gen_threads: args.gen_threads(),
        client_threads: args.client_threads(),
        screenshot: args.screenshot.clone(),
        screenshot_delay: args.screenshot_delay,
        offscreen: args.offscreen,
        open_menu: args.open_menu.clone(),
        open_console: args.open_console.clone(),
        open_screen: args.open_screen.clone(),
        hold_attack: args.hold_attack,
        hold_forward: args.hold_forward,
        zoom: args.zoom,
        put_down: args.put_down,
        parachute: args.parachute,
        board: args.board,
        hold_look: args.board,
        ride: args.ride,
        drop: args.drop,
        camera: args.camera,
        look: args.look,
        data_dir: args.data_dir.clone(),
        update_now: args.update_now,
        cursor: args.cursor,
        debug_overlay: args.debug_overlay,
        exec: args.exec.clone(),
        exec_late: args.exec_late.iter().filter_map(|s| s.split_once(':')).filter_map(|(t, c)| Some((t.parse().ok()?, c.to_string()))).collect(),
    };

    let mut events = EventLoop::builder();
    #[cfg(target_os = "macos")]
    if args.offscreen.is_some() {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        // Leaves whatever the person at the keyboard is doing in front.
        events.with_activation_policy(ActivationPolicy::Prohibited).with_activate_ignoring_other_apps(false);
    }
    let event_loop = events.build()?;
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = app::App::new(opts);
    event_loop.run_app(&mut app)?;
    if let Some(e) = app.error.take() {
        return Err(e);
    }
    Ok(())
}

fn start_log(paths: &Paths) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,wgpu_core=warn,wgpu_hal=warn,naga=warn".into());
    let log = tracing_subscriber::fmt().with_env_filter(filter);
    // Released on Windows, there's no terminal even when started from one.
    if cfg!(all(windows, not(debug_assertions))) {
        // The one before is what's wanted after a crash and a restart.
        let _ = std::fs::rename(paths.log(), paths.log().with_file_name("log-previous.txt"));
        if let Ok(file) = std::fs::File::create(paths.log()) {
            log.with_ansi(false).with_writer(std::sync::Mutex::new(file)).init();
            std::panic::set_hook(Box::new(|p| tracing::error!("{p}\n{}", std::backtrace::Backtrace::force_capture())));
            return;
        }
    }
    log.init();
}

/// A message box, for when there's no window to say it in.
#[cfg(all(windows, not(debug_assertions)))]
fn show_error(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    // SAFETY: both strings end in a zero and outlive the call; no owner window.
    unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide("OpenCraft").as_ptr(), MB_OK | MB_ICONERROR) };
}

fn parse_size(s: &str) -> Result<(u32, u32), String> {
    let (w, h) = s.split_once('x').ok_or("expected WIDTHxHEIGHT")?;
    let num = |v: &str| v.parse::<u32>().map_err(|e| e.to_string());
    Ok((num(w)?, num(h)?))
}

fn parse_look(s: &str) -> Result<(f32, f32), String> {
    let (y, p) = s.split_once(',').ok_or("expected yaw,pitch")?;
    let num = |v: &str| v.trim().parse::<f32>().map_err(|e| e.to_string());
    Ok((num(y)?, num(p)?))
}

fn parse_camera(s: &str) -> Result<camera::CameraMode, String> {
    camera::CameraMode::parse(s).ok_or_else(|| format!("unknown camera '{s}' (first, shoulder, front)"))
}
