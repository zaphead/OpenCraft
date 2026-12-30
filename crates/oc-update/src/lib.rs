//! Keeps the game up to date. On launch it asks GitHub what the newest
//! release is; on the player's word it fetches that, checks it, and puts it
//! in the place of the app that's running. See `docs/releasing.md`.

pub mod install;
pub mod manifest;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result, ensure};

pub use manifest::Manifest;

/// This build's version; releases are given theirs as they are made.
pub const VERSION: &str = match option_env!("OPENCRAFT_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};
const RELEASED: bool = option_env!("OPENCRAFT_VERSION").is_some();
/// Where releases are; only a build made for testing looks anywhere else.
const HOME: &str = match option_env!("OPENCRAFT_UPDATE_URL") {
    Some(u) => u,
    None => "https://github.com/zaphead/OpenCraft/releases",
};

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Nothing new, or nobody to ask.
    Quiet,
    Available,
    /// How much of it is here, 0 to 1.
    Downloading(f32),
    /// Checked and waiting for a restart.
    Ready,
    Failed(String),
}

struct Shared {
    status: Status,
    news: Option<Manifest>,
}

/// Cheap to clone; all clones are the same one.
#[derive(Clone)]
pub struct Updater {
    shared: Arc<Mutex<Shared>>,
    app: Option<PathBuf>,
    cache: PathBuf,
}

impl Updater {
    /// Does nothing at all unless this is a released app.
    pub fn new(cache: PathBuf) -> Self {
        let app = std::env::current_exe().ok().filter(|_| RELEASED && cfg!(any(target_os = "macos", windows))).and_then(|e| install::app_of(&e));
        Self { shared: Arc::new(Mutex::new(Shared { status: Status::Quiet, news: None })), app, cache }
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn status(&self) -> Status {
        self.lock().status.clone()
    }

    /// The version there is to be had.
    pub fn news(&self) -> Option<Manifest> {
        self.lock().news.clone()
    }

    /// Why the app can't be replaced where it is, if it can't.
    pub fn stuck(&self) -> Option<&'static str> {
        self.app.as_deref().and_then(install::stuck)
    }

    /// Asks whether there's anything newer, in the background. Being offline
    /// is nothing to bother anyone with.
    pub fn check(&self) {
        if self.app.is_none() {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || match me.look() {
            Ok(Some(m)) => {
                tracing::info!("version {} is out", m.version);
                *me.lock() = Shared { status: Status::Available, news: Some(m) };
            }
            Ok(None) => tracing::info!("version {VERSION} is the newest"),
            Err(e) => tracing::info!("couldn't look for a new version: {e:#}"),
        });
    }

    fn look(&self) -> Result<Option<Manifest>> {
        let at = format!("{HOME}/latest/download/{}", install::ANNOUNCED_IN);
        let json = fetch(&at)?;
        let signature = if manifest::signed_only() { Some(String::from_utf8(fetch(&format!("{at}.sig"))?)?) } else { None };
        let m = Manifest::open(&json, signature.as_deref())?;
        ensure!(m.file.ends_with(install::FILE_ENDS), "{:?} isn't for this kind of computer", m.file);
        // One that wouldn't start isn't offered again.
        let failed = install::failed(&self.cache);
        Ok(Some(m).filter(|m| manifest::is_newer(&m.version, VERSION) && failed.as_ref() != Some(&m.version)))
    }

    /// Fetches and checks the new version, in the background.
    pub fn download(&self) {
        let (Some(app), Some(news)) = (self.app.clone(), self.news()) else { return };
        {
            let mut s = self.lock();
            if matches!(s.status, Status::Downloading(_) | Status::Ready) {
                return;
            }
            s.status = Status::Downloading(0.0);
        }
        let me = self.clone();
        std::thread::spawn(move || {
            let done = me.prepare(&news, &app);
            me.lock().status = match done {
                Ok(()) => Status::Ready,
                Err(e) => {
                    tracing::warn!("fetching version {}: {e:#}", news.version);
                    Status::Failed(format!("{e:#}"))
                }
            };
        });
    }

    fn prepare(&self, m: &Manifest, app: &Path) -> Result<()> {
        std::fs::create_dir_all(&self.cache)?;
        let zip = self.cache.join(&m.file);
        if manifest::sha256(&zip).ok().as_ref() != Some(&m.sha256) {
            self.fetch_file(m, &zip)?;
            ensure!(manifest::sha256(&zip)? == m.sha256, "the download is damaged");
        }
        let new = install::unpack(&zip, &self.cache.join("new"))?;
        let _ = std::fs::remove_file(&zip);
        install::check(&new, &m.version, app)
    }

    fn fetch_file(&self, m: &Manifest, to: &Path) -> Result<()> {
        let _ = std::fs::remove_file(to);
        let mut curl = curl(&format!("{HOME}/download/v{}/{}", m.version, m.file))
            // Give up on a line that's gone dead, not on a slow one.
            .args(["--speed-limit", "1000", "--speed-time", "30", "--max-filesize", &m.size.to_string(), "-o"])
            .arg(to)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let status = loop {
            if let Some(s) = curl.try_wait()? {
                break s;
            }
            let have = std::fs::metadata(to).map_or(0, |f| f.len());
            self.lock().status = Status::Downloading((have as f32 / m.size.max(1) as f32).min(1.0));
            std::thread::sleep(Duration::from_millis(50));
        };
        ensure!(status.success(), "the download was interrupted");
        Ok(())
    }

    /// Puts the new version in place and leaves a helper to open it once this
    /// program has quit, which must follow. `pass` goes on to it.
    pub fn install(&self, pass: &[String]) -> Result<()> {
        let app = self.app.as_ref().context("this copy of the game can't be updated")?;
        let m = self.news().filter(|_| self.status() == Status::Ready).context("there's nothing to install")?;
        install::swap(app, &self.cache.join("new").join(install::APP), &m.version)?;
        if let Err(e) = install::hand_over(app, &m.version, &self.cache, pass) {
            install::swap_back(app)?;
            return Err(e);
        }
        let _ = std::fs::remove_dir_all(self.cache.join("new"));
        Ok(())
    }

    /// A version that was just tried and didn't start, told once.
    pub fn undone(&self) -> Option<String> {
        self.app.as_ref().and_then(|_| install::undone(&self.cache))
    }

    /// Once the game has drawn something: this version works.
    pub fn say_started(&self) {
        if let Some(app) = &self.app {
            install::say_started(app, &self.cache, VERSION);
        }
    }
}

/// The system's own, which knows its certificates and proxies.
fn curl(url: &str) -> Command {
    #[cfg(not(windows))]
    let mut c = Command::new("/usr/bin/curl");
    #[cfg(windows)]
    let mut c = {
        use std::os::windows::process::CommandExt;
        let windows = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let mut c = Command::new(windows.join(r"System32\curl.exe"));
        // CREATE_NO_WINDOW: a black box would flash up otherwise.
        c.creation_flags(0x0800_0000);
        c
    };
    let only = if HOME.starts_with("https:") { "=https" } else { "=http" };
    c.args(["-q", "-fsSL", "--proto", only, "--proto-redir", only, "--connect-timeout", "10", url]).stdin(Stdio::null());
    c
}

/// This network's address on the internet, as another computer sees it. It
/// has to be asked: `api.ipify.org` does nothing but answer that.
pub fn public_address() -> Result<std::net::IpAddr> {
    let answer = String::from_utf8(fetch("https://api.ipify.org")?)?;
    answer.trim().parse().context("no address came back")
}

fn fetch(url: &str) -> Result<Vec<u8>> {
    let out = curl(url).args(["--max-time", "20", "--max-filesize", "100000"]).output()?;
    ensure!(out.status.success(), "{url}: {}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(out.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_that_isnt_a_release_leaves_everything_alone() {
        let dir = tempfile::tempdir().unwrap();
        let u = Updater::new(dir.path().join("updates"));
        u.check();
        u.download();
        u.say_started();
        assert_eq!((u.status(), u.news()), (Status::Quiet, None));
        assert!(u.install(&[]).is_err() && u.stuck().is_none());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
