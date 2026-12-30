//! The Windows side: the app is a single program. One that's running can't be
//! deleted or written over, but it can be renamed.
#![cfg_attr(not(windows), allow(dead_code))]

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};

/// What the app is called in a download.
pub const APP: &str = "OpenCraft.exe";
/// Where a release says what it is, and how the name of its download ends.
pub const ANNOUNCED_IN: &str = "latest-windows.json";
pub const FILE_ENDS: &str = "-windows-x64.exe";

/// The program itself is all there is.
pub fn app_of(exe: &Path) -> Option<PathBuf> {
    Some(exe.to_path_buf())
}

/// Another file beside the app.
fn beside(app: &Path, what: &str) -> PathBuf {
    let mut name = app.file_stem().map_or_else(|| OsString::from("OpenCraft"), OsString::from);
    name.push(format!("-{what}.exe"));
    app.with_file_name(name)
}

fn previous(app: &Path) -> PathBuf {
    beside(app, "previous")
}

/// Why this app can't be replaced where it is, if it can't.
pub fn stuck(app: &Path) -> Option<&'static str> {
    let probe = beside(app, &format!("probe-{}", std::process::id()));
    match std::fs::write(&probe, "").and_then(|_| std::fs::remove_file(&probe)) {
        Ok(()) => None,
        Err(_) => Some("OpenCraft isn't allowed to change the folder it's in. Move it to another one, such as Documents."),
    }
}

/// Virus scanners hold on to new programs for a moment.
fn patiently<T>(mut f: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match f() {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound && Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            done => return done,
        }
    }
}

fn remove(file: &Path) -> std::io::Result<()> {
    if file.exists() { patiently(|| std::fs::remove_file(file)) } else { Ok(()) }
}

/// Checks that a program runs here and is the version it should be. Where it
/// comes from is known from the signed hash it was downloaded against.
pub fn check(new: &Path, version: &str, _running: &Path) -> Result<()> {
    let out = Command::new(new).arg("--version").stdin(Stdio::null()).output().context("the new version doesn't run on this PC")?;
    let is = String::from_utf8_lossy(&out.stdout);
    let is = is.split_whitespace().last().unwrap_or("nothing");
    ensure!(out.status.success() && is == version, "it's version {is} and not {version}");
    Ok(())
}

/// The download is the program.
pub fn unpack(file: &Path, to: &Path) -> Result<PathBuf> {
    let _ = std::fs::remove_dir_all(to);
    std::fs::create_dir_all(to)?;
    let app = to.join(APP);
    std::fs::copy(file, &app)?;
    Ok(app)
}

/// Puts `new` in the place of `app`, which stays beside it. The running
/// program carries on from there.
pub fn swap(app: &Path, new: &Path, _version: &str) -> Result<()> {
    let (old, fresh) = (previous(app), beside(app, "new"));
    for left in [&old, &fresh] {
        remove(left).with_context(|| format!("removing {}", left.display()))?;
    }
    // Next to it first, so that all that's left is two renames.
    let copied = std::fs::copy(new, &fresh).context("copying the new version").and_then(|_| {
        ensure!(crate::manifest::sha256(new)? == crate::manifest::sha256(&fresh)?, "the copy is damaged");
        Ok(())
    });
    if let Err(e) = copied {
        let _ = remove(&fresh);
        return Err(e);
    }
    patiently(|| std::fs::rename(app, &old)).context("moving the old version aside")?;
    if let Err(e) = patiently(|| std::fs::rename(&fresh, app)) {
        patiently(|| std::fs::rename(&old, app)).context("putting the old version back")?;
        let _ = remove(&fresh);
        return Err(e).context("moving the new version into place");
    }
    Ok(())
}

/// Undoes a swap.
pub fn swap_back(app: &Path) -> Result<()> {
    let (old, bad) = (previous(app), beside(app, "new"));
    ensure!(old.exists(), "there's no old version to go back to");
    let _ = remove(&bad);
    if app.exists() {
        patiently(|| std::fs::rename(app, &bad))?;
    }
    patiently(|| std::fs::rename(&old, app))?;
    let _ = remove(&bad);
    Ok(())
}

/// Leaves the old version's program behind to see the new one off, once this
/// one has quit. `pass` goes on to the new one.
pub fn hand_over(app: &Path, version: &str, cache: &Path, pass: &[String]) -> Result<()> {
    let mut helper = Command::new(previous(app))
        .arg("--finish-update")
        .args([app.as_os_str(), version.as_ref(), cache.as_os_str(), std::process::id().to_string().as_ref()])
        .args(pass)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("starting the helper")?;
    // Held open for as long as this program runs: see `quits`.
    std::mem::forget(helper.stdin.take());
    Ok(())
}

/// Waits for the program that started this one to quit, which closes the pipe
/// between them; false if it doesn't.
pub fn quits(_pid: &str, within: Duration) -> Result<bool> {
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        let _ = tell.send(());
    });
    Ok(told.recv_timeout(within).is_ok())
}

/// Opens an app; what's returned runs for as long as it does.
pub fn open(app: &Path, pass: &[String], _wait: bool) -> Result<Child> {
    let mut c = Command::new(app);
    c.args(pass).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    Ok(patiently(|| c.spawn())?)
}

/// The helper is the old version, and can't delete itself.
pub fn seen_off(_app: &Path) {}

/// The new version runs: the old one can go, as soon as the helper has quit.
pub fn proven(app: &Path) {
    let old = previous(app);
    if old.exists() {
        std::thread::spawn(move || (0..12).any(|_| remove(&old).is_ok()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn left(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn programs_are_swapped_and_swapped_back() {
        let (here, there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        // As browsers name a second download.
        let (app, download) = (here.path().join("OpenCraft (1).exe"), there.path().join("x.exe"));
        std::fs::write(&app, "old").unwrap();
        std::fs::write(&download, "new").unwrap();
        assert_eq!(stuck(&app), None);
        let new = unpack(&download, &there.path().join("out")).unwrap();
        swap(&app, &new, "").unwrap();
        assert_eq!((std::fs::read(&app).unwrap(), std::fs::read(previous(&app)).unwrap()), (b"new".to_vec(), b"old".to_vec()));
        swap_back(&app).unwrap();
        assert_eq!((std::fs::read(&app).unwrap(), left(here.path())), (b"old".to_vec(), 1));
        assert!(swap_back(&app).is_err());
        assert!(swap(&app, &there.path().join("missing.exe"), "").is_err());
        assert_eq!((std::fs::read(&app).unwrap(), left(here.path())), (b"old".to_vec(), 1), "a failed swap changes nothing");
    }

    /// The one thing all of this rests on.
    #[cfg(windows)]
    #[test]
    fn a_running_program_can_be_swapped() {
        let here = tempfile::tempdir().unwrap();
        let (app, new) = (here.path().join(APP), here.path().join("x.exe"));
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        std::fs::copy(system.join("PING.EXE"), &app).unwrap();
        std::fs::copy(system.join("where.exe"), &new).unwrap();
        let mut runs = Command::new(&app).args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        swap(&app, &new, "").unwrap();
        assert!(runs.try_wait().unwrap().is_none(), "still running");
        swap_back(&app).unwrap();
        assert!(runs.try_wait().unwrap().is_none(), "still running");
        runs.kill().unwrap();
        runs.wait().unwrap();
        assert!(check(&new, "0.1.2", &app).is_err());
    }
}
