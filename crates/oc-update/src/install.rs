//! Puts a new app where the old one is, and the old one back if the new one
//! doesn't start.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};

/// How long a new version has to show itself.
const STARTS_WITHIN: Duration = Duration::from_secs(90);

/// The app bundle a program is running from.
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let app = macos.parent()?.parent()?;
    (macos.ends_with("Contents/MacOS") && app.extension()? == "app").then(|| app.to_path_buf())
}

/// Why this app can't be replaced where it is, if it can't.
pub fn stuck(app: &Path) -> Option<&'static str> {
    // macOS runs a freshly downloaded app from a hidden read-only copy until
    // it's been moved somewhere.
    let at = app.to_string_lossy();
    if at.contains("/AppTranslocation/") || at.starts_with("/Volumes/") {
        return Some("Drag OpenCraft into your Applications folder first, and open it from there.");
    }
    let probe = app.with_file_name(format!(".OpenCraft-probe-{}", std::process::id()));
    match std::fs::create_dir(&probe).and_then(|_| std::fs::remove_dir(&probe)) {
        Ok(()) => None,
        Err(_) => Some("OpenCraft isn't allowed to change the folder it's in."),
    }
}

fn run(program: &str, args: &[&std::ffi::OsStr]) -> Result<String> {
    let out = Command::new(program).args(args).stdin(Stdio::null()).output().with_context(|| format!("running {program}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    ensure!(out.status.success(), "{program}: {}", text.trim());
    Ok(text)
}

/// Who signed an app; nobody, for a test build.
fn team(app: &Path) -> Option<String> {
    let text = run("/usr/bin/codesign", &["-dv".as_ref(), app.as_ref()]).ok()?;
    let team = text.lines().find_map(|l| l.strip_prefix("TeamIdentifier="))?.trim().to_string();
    (!team.is_empty() && team.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(team)
}

/// Checks that an app is whole, is the version it should be, and comes from
/// whoever made the one that's running.
pub fn check(new: &Path, version: &str, running: &Path) -> Result<()> {
    let plist = new.join("Contents/Info.plist");
    let is = run("/usr/bin/plutil", &["-extract".as_ref(), "CFBundleShortVersionString".as_ref(), "raw".as_ref(), plist.as_ref()])?;
    ensure!(is.trim() == version, "it's version {} and not {version}", is.trim());
    run("/usr/bin/codesign", &["--verify".as_ref(), "--deep".as_ref(), "--strict".as_ref(), new.as_ref()]).context("the app is damaged")?;
    if let Some(team) = team(running) {
        let from_us = format!("-R=anchor apple generic and certificate leaf[subject.OU] = \"{team}\"");
        run("/usr/bin/codesign", &["--verify".as_ref(), from_us.as_ref(), new.as_ref()]).context("the app isn't from the makers of this one")?;
    }
    Ok(())
}

/// Unpacks an app that was zipped with `ditto`.
pub fn unpack(zip: &Path, to: &Path) -> Result<PathBuf> {
    let _ = std::fs::remove_dir_all(to);
    std::fs::create_dir_all(to)?;
    run("/usr/bin/ditto", &["-x".as_ref(), "-k".as_ref(), zip.as_ref(), to.as_ref()])?;
    let app = to.join("OpenCraft.app");
    ensure!(app.join("Contents/MacOS").is_dir(), "there's no app in the download");
    Ok(app)
}

fn previous(app: &Path) -> PathBuf {
    app.with_file_name(".OpenCraft-previous.app")
}

/// Puts `new` in the place of `app`, which stays beside it, hidden. The
/// running program carries on from there.
pub fn swap(app: &Path, new: &Path, version: &str) -> Result<()> {
    let (old, fresh) = (previous(app), app.with_file_name(".OpenCraft-new.app"));
    for left in [&old, &fresh] {
        if left.exists() {
            std::fs::remove_dir_all(left).with_context(|| format!("removing {}", left.display()))?;
        }
    }
    // Next to it first, so that all that's left is two renames.
    let copied = run("/usr/bin/ditto", &[new.as_ref(), fresh.as_ref()]).and_then(|_| check(&fresh, version, app));
    if let Err(e) = copied {
        let _ = std::fs::remove_dir_all(&fresh);
        return Err(e);
    }
    std::fs::rename(app, &old).context("moving the old version aside")?;
    if let Err(e) = std::fs::rename(&fresh, app) {
        std::fs::rename(&old, app).context("putting the old version back")?;
        let _ = std::fs::remove_dir_all(&fresh);
        return Err(e).context("moving the new version into place");
    }
    Ok(())
}

/// Undoes a swap.
pub fn swap_back(app: &Path) -> Result<()> {
    let (old, bad) = (previous(app), app.with_file_name(".OpenCraft-new.app"));
    ensure!(old.exists(), "there's no old version to go back to");
    let _ = std::fs::remove_dir_all(&bad);
    if app.exists() {
        std::fs::rename(app, &bad)?;
    }
    std::fs::rename(&old, app)?;
    let _ = std::fs::remove_dir_all(&bad);
    Ok(())
}

/// Leaves the old version's program behind to see the new one off, once this
/// one has quit. `pass` goes on to the new one.
pub fn hand_over(app: &Path, version: &str, cache: &Path, pass: &[String]) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe()?;
    let name = exe.file_name().context("a program without a name")?;
    let helper = previous(app).join("Contents/MacOS").join(name);
    Command::new(helper)
        .arg("--finish-update")
        .args([app.as_os_str(), version.as_ref(), cache.as_os_str(), std::process::id().to_string().as_ref()])
        .args(pass)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .context("starting the helper")?;
    Ok(())
}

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
pub fn say_started(cache: &Path, version: &str) {
    if cache.is_dir() {
        let _ = std::fs::write(started_file(cache), version);
    }
}

/// The helper's whole life: `args` as given by `hand_over`.
pub fn finish(args: &[String]) -> Result<()> {
    let [app, version, cache, pid, pass @ ..] = args else { bail!("not enough to finish an update with") };
    let (app, cache) = (Path::new(app), Path::new(cache));
    // The old one saves and quits first.
    let quits = Instant::now() + Duration::from_secs(60);
    while Command::new("/bin/ps").args(["-p", pid]).stdout(Stdio::null()).status()?.success() {
        if Instant::now() > quits {
            swap_back(app)?;
            bail!("the old version never quit");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_file(started_file(cache));
    let open = |wait: bool| {
        let mut c = Command::new("/usr/bin/open");
        c.arg("-n").args(wait.then_some("-W")).arg(app);
        if !pass.is_empty() {
            c.arg("--args").args(pass);
        }
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    };
    let mut new = open(true)?;
    let starts = Instant::now() + STARTS_WITHIN;
    loop {
        let runs = std::fs::read_to_string(started_file(cache)).is_ok_and(|v| v.trim() == version);
        if runs {
            let _ = std::fs::remove_dir_all(previous(app));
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
            open(false)?;
            return Ok(());
        }
        if Instant::now() > starts {
            // Slow, but there. The old one stays beside it to be safe.
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn app(at: &Path, version: &str) -> PathBuf {
        let app = at.join("OpenCraft.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::copy("/usr/bin/true", app.join("Contents/MacOS/OpenCraft")).unwrap();
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>OpenCraft</string>\
             <key>CFBundleIdentifier</key><string>test.opencraft</string><key>CFBundlePackageType</key><string>APPL</string>\
             <key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"
        );
        std::fs::write(app.join("Contents/Info.plist"), plist).unwrap();
        run("/usr/bin/codesign", &["--force".as_ref(), "-s".as_ref(), "-".as_ref(), app.as_ref()]).unwrap();
        app
    }

    fn version(app: &Path) -> String {
        run("/usr/bin/plutil", &["-extract".as_ref(), "CFBundleShortVersionString".as_ref(), "raw".as_ref(), app.join("Contents/Info.plist").as_ref()])
            .unwrap()
            .trim()
            .to_string()
    }

    #[test]
    fn bundles_are_recognised() {
        assert_eq!(bundle_of(Path::new("/Applications/OpenCraft.app/Contents/MacOS/OpenCraft")), Some("/Applications/OpenCraft.app".into()));
        assert_eq!(bundle_of(Path::new("/x/target/release/opencraft")), None);
        assert!(stuck(Path::new("/private/var/folders/x/AppTranslocation/y/d/OpenCraft.app")).is_some());
        assert!(stuck(Path::new("/Volumes/OpenCraft/OpenCraft.app")).is_some());
    }

    #[test]
    fn apps_are_swapped_and_swapped_back() {
        let (here, there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (old, new) = (app(here.path(), "0.1.1"), app(there.path(), "0.1.2"));
        assert_eq!(stuck(&old), None);
        swap(&old, &new, "0.1.2").unwrap();
        assert_eq!((version(&old), version(&previous(&old))), ("0.1.2".into(), "0.1.1".into()));
        swap_back(&old).unwrap();
        assert_eq!(version(&old), "0.1.1");
        assert_eq!(std::fs::read_dir(here.path()).unwrap().count(), 1, "nothing is left lying about");
    }

    #[test]
    fn a_wrong_or_damaged_app_changes_nothing() {
        let (here, there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (old, new) = (app(here.path(), "0.1.1"), app(there.path(), "0.1.2"));
        assert!(swap(&old, &new, "0.1.3").is_err());
        std::fs::write(new.join("Contents/MacOS/OpenCraft"), "not that").unwrap();
        assert!(swap(&old, &new, "0.1.2").is_err());
        assert_eq!(version(&old), "0.1.1");
        assert_eq!(std::fs::read_dir(here.path()).unwrap().count(), 1);
    }

    #[test]
    fn zips_come_apart_again() {
        let (here, there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let a = app(here.path(), "0.1.1");
        let zip = there.path().join("a.zip");
        run("/usr/bin/ditto", &["-c".as_ref(), "-k".as_ref(), "--keepParent".as_ref(), a.as_ref(), zip.as_ref()]).unwrap();
        let out = unpack(&zip, &there.path().join("out")).unwrap();
        check(&out, "0.1.1", &a).unwrap();
        std::fs::write(&zip, "rubbish").unwrap();
        assert!(unpack(&zip, &there.path().join("out")).is_err());
    }
}
