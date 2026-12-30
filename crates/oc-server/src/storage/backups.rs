//! Backups made now and then: what they're called, which are kept, and going
//! back to one.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};

/// The newest few are kept, and one for each of the last few days there are
/// any from.
const NEWEST: usize = 6;
const DAYS: usize = 7;

/// "2026-12-29 18-05 UTC".
pub fn name_for(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (y, m, d) = date(secs / 86_400);
    format!("{y:04}-{m:02}-{d:02} {:02}-{:02} UTC", secs / 3600 % 24, secs / 60 % 60)
}

/// The date so many days after the first of January 1970.
fn date(days: u64) -> (u64, u64, u64) {
    // Years from March, so that a leap day comes last.
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    (yoe + era * 400 + u64::from(m <= 2), m, d)
}

/// Whether a backup was made now and then, and not before an update.
fn dated(name: &str) -> bool {
    let shape = "0000-00-00 00-00 UTC";
    let fits = |(c, s): (char, char)| if s == '0' { c.is_ascii_digit() } else { c == s };
    name.len() >= shape.len() && name.is_ascii() && name.chars().zip(shape.chars()).all(fits)
}

/// Those that aren't needed any more.
fn spare(mut names: Vec<String>) -> Vec<String> {
    names.retain(|n| dated(n));
    names.sort_unstable_by(|a, b| b.cmp(a));
    let mut days: Vec<String> = Vec::new();
    let mut n = 0;
    names.retain(|name| {
        n += 1;
        let day = name[..10].to_string();
        let first = !days.contains(&day);
        if first {
            days.push(day);
        }
        n > NEWEST && !(first && days.len() <= DAYS)
    });
    names
}

/// Copies a world that nobody is changing, under today's date, and says what
/// the copy is called. Older ones make room for it.
pub(super) fn make(world: &Path) -> Result<String> {
    let name = super::back_up(world, &name_for(SystemTime::now()))?;
    thin_out(&world.join("backups"));
    Ok(name)
}

/// The same for a world that isn't open.
pub fn back_up(world: &Path) -> Result<String> {
    let _lock = super::lock(world)?;
    make(world)
}

/// A world's backups, newest first.
pub fn list(world: &Path) -> Vec<String> {
    let Ok(all) = std::fs::read_dir(world.join("backups")) else { return Vec::new() };
    let whole = all.flatten().filter(|e| e.path().join("level.json").is_file());
    let mut names: Vec<(SystemTime, String)> = whole
        .filter_map(|e| Some((e.path().join("level.json").metadata().ok()?.modified().ok()?, e.file_name().into_string().ok()?)))
        .filter(|(_, n)| n != "unfinished" && !n.starts_with("before "))
        .collect();
    names.sort_by(|a, b| b.cmp(a));
    names.into_iter().map(|n| n.1).collect()
}

/// Puts a world back to how it was. How it is now is kept beside the backups,
/// as "before" and the time. Who may join stays as it is.
///
/// If it's incomplete, doing it again puts everything right.
pub fn restore(world: &Path, name: &str) -> Result<()> {
    let _lock = super::lock(world)?;
    let from = world.join("backups").join(name);
    super::read_level_meta(&from).with_context(|| format!("the backup {name} can't be read"))?;
    let base = format!("before {}", name_for(SystemTime::now()));
    let aside = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") }).map(|n| world.join("backups").join(n)).find(|p| !p.exists()).unwrap();
    // `level.json` goes first and comes back last: without it there's no
    // world here to be opened half done.
    for sub in ["", "chunks", "columns"] {
        std::fs::create_dir_all(aside.join(sub))?;
        let mut files = files(&world.join(sub))?;
        files.sort_by_key(|f| f != "level.json");
        for f in files {
            std::fs::rename(world.join(sub).join(&f), aside.join(sub).join(&f))?;
        }
    }
    for sub in ["chunks", "columns", ""] {
        std::fs::create_dir_all(world.join(sub))?;
        let mut files = files(&from.join(sub))?;
        files.sort_by_key(|f| f == "level.json");
        for f in files {
            std::fs::copy(from.join(sub).join(&f), world.join(sub).join(&f))?;
        }
    }
    ensure!(super::read_level_meta(world).is_ok(), "the backup didn't copy well");
    tracing::info!(%name, "went back to a backup");
    Ok(())
}

fn files(dir: &Path) -> Result<Vec<std::ffi::OsString>> {
    let Ok(all) = std::fs::read_dir(dir) else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for f in all {
        let f = f?;
        if f.file_type()?.is_file() && f.file_name() != "session.lock" {
            out.push(f.file_name());
        }
    }
    Ok(out)
}

/// Removes the ones that aren't needed any more.
fn thin_out(backups: &Path) {
    let Ok(list) = std::fs::read_dir(backups) else { return };
    let names = list.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    for name in spare(names) {
        if let Err(e) = std::fs::remove_dir_all(backups.join(&name)) {
            tracing::warn!("removing the old backup {name}: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_world_goes_back_to_how_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path();
        let write = |what: &str, text: &str| {
            std::fs::create_dir_all(world.join(what).parent().unwrap()).unwrap();
            std::fs::write(world.join(what), text).unwrap();
        };
        let read = |what: &str| std::fs::read_to_string(world.join(what)).unwrap_or_default();
        drop(super::super::WorldStorage::open(world, super::super::tests::meta).unwrap());
        write("chunks/c.0.0.0.ocr", "then");
        write("server/server.json", "then");
        let name = back_up(world).unwrap();
        write("chunks/c.0.0.0.ocr", "now");
        write("chunks/c.1.0.0.ocr", "now");
        write("server/server.json", "now");
        assert_eq!(list(world), std::slice::from_ref(&name));
        assert!(restore(world, "nothing of the sort").is_err());
        assert_eq!(read("chunks/c.0.0.0.ocr"), "now", "and nothing has changed");
        restore(world, &name).unwrap();
        assert_eq!((read("chunks/c.0.0.0.ocr"), read("chunks/c.1.0.0.ocr"), read("server/server.json")), ("then".into(), "".into(), "now".into()));
        // Cut short with the world moved aside, and done again.
        std::fs::remove_file(world.join("level.json")).unwrap();
        restore(world, &name).unwrap();
        assert!(super::super::read_level_meta(world).is_ok());
        assert_eq!(list(world), [name]);
        let open = super::super::WorldStorage::open(world, || unreachable!()).unwrap();
        assert!(back_up(world).is_err(), "it's in use");
        drop(open);
    }

    #[test]
    fn names_say_when() {
        let at = |s| name_for(UNIX_EPOCH + Duration::from_secs(s));
        assert_eq!(at(0), "1970-01-01 00-00 UTC");
        assert_eq!(at(951_827_696), "2000-02-29 12-34 UTC");
        assert_eq!(at(1_798_567_500), "2026-12-29 18-05 UTC");
        assert!(dated(&at(5)) && !dated("format-3") && !dated("generator-6"));
    }

    #[test]
    fn old_backups_make_room_but_none_made_for_an_update_does() {
        // Every two hours for twenty days.
        let mut names: Vec<String> = (0..240).map(|i| name_for(UNIX_EPOCH + Duration::from_secs(1_798_000_000 + i * 7200))).collect();
        names.push("format-3".into());
        let gone = spare(names.clone());
        let kept: Vec<_> = names.iter().filter(|n| !gone.contains(n)).collect();
        assert!(kept.contains(&&"format-3".to_string()));
        assert!(names[240 - NEWEST..240].iter().all(|n| kept.contains(&n)));
        let day = |n: &str| n[..10].to_string();
        let days: std::collections::BTreeSet<_> = kept.iter().filter(|k| dated(k)).map(|k| day(k)).collect();
        assert_eq!(days.len(), DAYS);
        // Of earlier days, the last one.
        for d in days.iter().rev().skip(2) {
            let last = names.iter().filter(|n| dated(n) && day(n) == *d).max().unwrap();
            assert_eq!(kept.iter().filter(|k| day(&format!("{k:10}")) == *d).collect::<Vec<_>>(), [&last]);
        }
    }
}
