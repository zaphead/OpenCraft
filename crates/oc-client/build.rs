//! Gives the Windows program its icon and its details.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=../../packaging/icon.ico");
    println!("cargo::rerun-if-env-changed=OPENCRAFT_VERSION");
    // The tool that does it comes with Windows' own build tools.
    if !cfg!(windows) || std::env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    let mut about = winresource::WindowsResource::new();
    about.set_icon("../../packaging/icon.ico").set("ProductName", "OpenCraft").set("FileDescription", "OpenCraft");
    if let Ok(v) = std::env::var("OPENCRAFT_VERSION") {
        let mut n = v.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
        let packed = (0..4).fold(0, |all, _| all << 16 | n.next().unwrap_or(0) & 0xffff);
        about.set("FileVersion", &v).set("ProductVersion", &v);
        about.set_version_info(winresource::VersionInfo::FILEVERSION, packed).set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed);
    }
    about.compile().expect("putting the icon in");
}
