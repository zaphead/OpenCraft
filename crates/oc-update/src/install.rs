//! Puts a new app where the old one is, and the old one back if the new one
//! doesn't start.

#[cfg(not(windows))]
mod mac;
#[cfg(any(windows, test))]
mod windows;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};

#[cfg(not(windows))]
use mac as system;
#[cfg(windows)]
use windows as system;

pub use system::{ANNOUNCED_IN, APP, FILE_ENDS, app_of, check, hand_over, stuck, swap, swap_back, unpack};

/// How long a new version has to show itself.
const STARTS_WITHIN: Duration = Duration::from_secs(90);

/// Where a new version says that it started.
fn started_file(cache: &Path) -> PathBuf {
    cache.join("started")
}

/// Where it's noted that a version didn't.
fn failed_file(cache: &Path) -> PathBuf {
    cache.join("failed")
}

/// The version that was tried last and didn't start.
pub fn failed(cache: &Path) -> Option<String> {
    std::fs::read_to_string(failed_file(cache)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// That version, the first time it's asked for after the old one is back.
pub fn undone(cache: &Path) -> Option<String> {
    let version = std::fs::read_to_string(cache.join("undone")).ok()?;
    let _ = std::fs::remove_file(cache.join("undone"));
    Some(version)
}

/// Tells the helper that this version runs.
pub fn say_started(app: &Path, cache: &Path, version: &str) {
    if cache.is_dir() {
        let _ = std::fs::write(started_file(cache), version);
    }
    system::proven(app);
}

/// The helper's whole life: `args` as given by `hand_over`.
pub fn finish(args: &[String]) -> Result<()> {
    let [app, version, cache, pid, pass @ ..] = args else { bail!("not enough to finish an update with") };
    let (app, cache) = (Path::new(app), Path::new(cache));
    // The old one saves and quits first.
    if !system::quits(pid, Duration::from_secs(60))? {
        swap_back(app)?;
        bail!("the old version never quit");
    }
    let _ = std::fs::remove_file(started_file(cache));
    let mut new = system::open(app, pass, true)?;
    let starts = Instant::now() + STARTS_WITHIN;
    loop {
        let runs = std::fs::read_to_string(started_file(cache)).is_ok_and(|v| v.trim() == version);
        if runs {
            system::seen_off(app);
            let _ = std::fs::remove_file(started_file(cache));
            let _ = std::fs::remove_file(failed_file(cache));
            return Ok(());
        }
        if new.try_wait()?.is_some() {
            // It's gone, and never got as far as a picture.
            swap_back(app)?;
            for note in [failed_file(cache), cache.join("undone")] {
                let _ = std::fs::write(note, version);
            }
            system::open(app, pass, false)?;
            return Ok(());
        }
        if Instant::now() > starts {
            // Slow, but there. The old one stays beside it to be safe.
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
