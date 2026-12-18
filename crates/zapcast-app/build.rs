fn main() {
    // Embed the app icon in zapcast.exe so Explorer, the taskbar and shortcuts show it.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/zapcast.ico");
        // Code signing checks these: product name must be the project name.
        res.set("ProductName", "ZapCast");
        res.set("FileDescription", "ZapCast");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the icon: {e}");
        }
    }
}
