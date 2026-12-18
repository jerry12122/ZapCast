// Shared with zapcast-core so the exe and the MSI carry the same numbers.
include!("../zapcast-core/src/installer_version.rs");

fn main() {
    println!("cargo:rerun-if-changed=../zapcast-core/src/installer_version.rs");
    // Embed the app icon in zapcast.exe so Explorer, the taskbar and shortcuts show it.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let version = std::env::var("CARGO_PKG_VERSION").unwrap();
        // Fails the build if the workspace version can't become an installer version.
        let (major, minor, build) = installer_version(&version).unwrap_or_else(|e| panic!("{e}"));
        let numeric =
            (u64::from(major) << 48) | (u64::from(minor) << 32) | (u64::from(build) << 16);
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/zapcast.ico");
        // Same numbers as the MSI (e.g. 0.1.102.0); ProductVersion text keeps the full version.
        res.set_version_info(winresource::VersionInfo::FILEVERSION, numeric);
        res.set_version_info(winresource::VersionInfo::PRODUCTVERSION, numeric);
        res.set("FileVersion", &format!("{major}.{minor}.{build}.0"));
        res.set("ProductVersion", &version);
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the icon: {e}");
        }
    }
}
