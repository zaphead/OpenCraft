//! What a server needs of the computer it runs on: to be started when its
//! owner logs in, to keep the computer from going to sleep, and to be let
//! through the firewall.

use anyhow::Result;

/// Keeps the computer awake, and this program at full speed however long
/// nobody has looked at its window, until it's dropped.
pub struct Awake {
    #[cfg(target_os = "macos")]
    activity: objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2::runtime::NSObjectProtocol>>,
}

impl Awake {
    /// Has to be called from the main thread.
    pub fn stay() -> Self {
        #[cfg(target_os = "macos")]
        {
            use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
            let why = NSString::from_str("Running a server");
            let how = NSActivityOptions::UserInitiated | NSActivityOptions::LatencyCritical;
            Self { activity: NSProcessInfo::processInfo().beginActivityWithOptions_reason(how, &why) }
        }
        #[cfg(not(target_os = "macos"))]
        {
            #[cfg(windows)]
            stay_awake(true);
            Self {}
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        // SAFETY: it's what `beginActivity` gave us, and it's ended only once.
        unsafe {
            objc2_foundation::NSProcessInfo::processInfo().endActivity(&self.activity)
        };
        #[cfg(windows)]
        stay_awake(false);
    }
}

/// Keeps the shortcuts of the Mac's menu bar out of the way until it's
/// dropped: with Cmd held in the game, Q would quit it and H hide it.
pub struct MenuKeysOff {
    #[cfg(target_os = "macos")]
    was: Vec<(objc2::rc::Retained<objc2::runtime::AnyObject>, objc2::rc::Retained<objc2_foundation::NSString>)>,
}

impl MenuKeysOff {
    /// Has to be called, and dropped, on the main thread.
    pub fn new() -> Self {
        #[cfg(target_os = "macos")]
        {
            use objc2::rc::Retained;
            use objc2::runtime::AnyObject;
            use objc2::{class, msg_send};
            use objc2_foundation::NSString;
            let mut was = Vec::new();
            // SAFETY: these are the documented methods of NSApplication, NSMenu
            // and NSMenuItem, with the types they have; the indices are within
            // the menus, which only this thread changes.
            unsafe {
                let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
                let bar: Option<Retained<AnyObject>> = msg_send![&app, mainMenu];
                let items = |menu: &AnyObject| -> Vec<Retained<AnyObject>> {
                    let n: isize = msg_send![menu, numberOfItems];
                    (0..n).filter_map(|i| msg_send![menu, itemAtIndex: i]).collect()
                };
                for menu in bar.iter().flat_map(|b| items(b)) {
                    let inner: Option<Retained<AnyObject>> = msg_send![&menu, submenu];
                    for item in inner.iter().flat_map(|m| items(m)) {
                        let key: Retained<NSString> = msg_send![&item, keyEquivalent];
                        if !key.is_empty() {
                            let _: () = msg_send![&item, setKeyEquivalent: &*NSString::new()];
                            was.push((item, key));
                        }
                    }
                }
            }
            Self { was }
        }
        #[cfg(not(target_os = "macos"))]
        Self {}
    }
}

impl Drop for MenuKeysOff {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        for (item, key) in &self.was {
            // SAFETY: as above; it takes back what it had.
            let _: () = unsafe { objc2::msg_send![item, setKeyEquivalent: &**key] };
        }
    }
}

#[cfg(windows)]
fn stay_awake(on: bool) {
    use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
    // SAFETY: it takes flags and nothing else.
    unsafe { SetThreadExecutionState(if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS }) };
}

/// Whether a world's server starts when its owner logs in.
pub fn starts_at_login(world: &str) -> bool {
    login::is_on(world)
}

/// Has a world's server started whenever its owner logs in, with these
/// arguments, or not any more.
pub fn start_at_login(world: &str, args: Option<&[String]>) -> Result<()> {
    match args {
        Some(args) => login::turn_on(world, &std::env::current_exe()?, args),
        None => login::turn_off(world),
    }
}

/// On the Mac, a launch agent for each world.
#[cfg(not(windows))]
mod login {
    use std::path::{Path, PathBuf};

    use anyhow::{Context, Result};

    fn label(world: &str) -> String {
        let plain: String = world.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        // Different worlds may look alike by now.
        let sum = world.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
        format!("opencraft.server.{plain}-{sum:08x}")
    }

    fn file(world: &str) -> Option<PathBuf> {
        Some(dirs::home_dir()?.join("Library/LaunchAgents").join(label(world) + ".plist"))
    }

    pub fn is_on(world: &str) -> bool {
        file(world).is_some_and(|f| f.exists())
    }

    pub fn turn_on(world: &str, program: &Path, args: &[String]) -> Result<()> {
        let file = file(world).context("there's no home folder")?;
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::write(&file, plist(&label(world), &program.to_string_lossy(), args)).with_context(|| format!("writing {}", file.display()))
    }

    pub fn turn_off(world: &str) -> Result<()> {
        match file(world).map(std::fs::remove_file) {
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    pub(super) fn plist(label: &str, program: &str, args: &[String]) -> String {
        let text = |s: &str| format!("<string>{}</string>", s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"));
        let args: Vec<String> = std::iter::once(program).chain(args.iter().map(String::as_str)).map(|a| format!("        {}\n", text(a))).collect();
        // An update quits this program and leaves a helper to start the new
        // one, which mustn't be taken down with it.
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    {}
    <key>ProgramArguments</key>
    <array>
{}    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>AbandonProcessGroup</key>
    <true/>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#,
            text(label),
            args.concat()
        )
    }
}

/// On Windows, a line for each world among the programs to run at login.
#[cfg(windows)]
mod login {
    use std::path::Path;
    use std::ptr::null_mut;

    use anyhow::{Result, ensure};
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    fn name(world: &str) -> Vec<u16> {
        super::wide(&format!("OpenCraft server: {world}"))
    }

    pub fn is_on(world: &str) -> bool {
        // SAFETY: both strings end in a zero; it's only asked whether it's there.
        unsafe { RegGetValueW(HKEY_CURRENT_USER, super::wide(RUN).as_ptr(), name(world).as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), null_mut()) == ERROR_SUCCESS }
    }

    pub fn turn_on(world: &str, program: &Path, args: &[String]) -> Result<()> {
        let line = super::wide(&super::command_line(&program.to_string_lossy(), args));
        // SAFETY: all strings end in a zero, and the length is that of `line` in bytes.
        let e = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, super::wide(RUN).as_ptr(), name(world).as_ptr(), REG_SZ, line.as_ptr().cast(), (line.len() * 2) as u32) };
        ensure!(e == ERROR_SUCCESS, "Windows didn't allow it (error {e})");
        Ok(())
    }

    pub fn turn_off(world: &str) -> Result<()> {
        // SAFETY: both strings end in a zero.
        let e = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, super::wide(RUN).as_ptr(), name(world).as_ptr()) };
        ensure!(e == ERROR_SUCCESS || e == ERROR_FILE_NOT_FOUND, "Windows didn't allow it (error {e})");
        Ok(())
    }
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// A program and its arguments as Windows writes them. None of ours has a
/// quote in it; a folder's name may end in a backslash.
#[cfg(any(windows, test))]
fn command_line(program: &str, args: &[String]) -> String {
    let quoted = |s: &str| {
        let slashes = s.len() - s.trim_end_matches('\\').len();
        format!("\"{s}{}\"", "\\".repeat(slashes))
    };
    std::iter::once(program).chain(args.iter().map(String::as_str)).map(quoted).collect::<Vec<_>>().join(" ")
}

/// Asks Windows to let players through its firewall. It shows its own
/// question first, for somebody who may change such things.
#[cfg(windows)]
pub fn open_firewall(port: u16) -> Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let program = std::env::current_exe()?;
    // Saying no to Windows' own question left rules that forbid it.
    let line = format!(
        "/d /c netsh advfirewall firewall delete rule name=all dir=in program=\"{0}\" & \
         netsh advfirewall firewall add rule name=\"OpenCraft server\" dir=in action=allow protocol=TCP localport={port} program=\"{0}\"",
        program.display()
    );
    // SAFETY: all strings end in a zero and outlive the call; no owner window.
    let done = unsafe { ShellExecuteW(std::ptr::null_mut(), wide("runas").as_ptr(), wide("cmd.exe").as_ptr(), wide(&line).as_ptr(), std::ptr::null(), SW_HIDE) };
    anyhow::ensure!(done as usize > 32, "Windows didn't allow it");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_written_down_for_login() {
        let args = ["--serve".to_string(), "Tom & Ann's".to_string()];
        assert_eq!(command_line(r"C:\Games\Open Craft.exe", &args), r#""C:\Games\Open Craft.exe" "--serve" "Tom & Ann's""#);
        assert_eq!(command_line("a", &[r"D:\data\".to_string()]), r#""a" "D:\data\\""#);
        #[cfg(not(windows))]
        {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("a.plist");
            std::fs::write(&file, login::plist("opencraft.server.x", "/Applications/OpenCraft.app/Contents/MacOS/opencraft", &args)).unwrap();
            if cfg!(target_os = "macos") {
                let read = |what: &str| {
                    let out = std::process::Command::new("/usr/bin/plutil").args(["-extract", what, "raw"]).arg(&file).output().unwrap();
                    String::from_utf8(out.stdout).unwrap().trim().to_string()
                };
                assert_eq!((read("ProgramArguments.2"), read("Label")), ("Tom & Ann's".into(), "opencraft.server.x".into()));
            }
        }
    }
}
