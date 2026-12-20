//! Prints the numeric installer version for the workspace version, or for the
//! version given as the first argument. CI uses it for the MSI (see installer_version.rs).
fn main() {
    let v = std::env::args()
        .nth(1)
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    match zapcast_core::installer_version::installer_version_string(&v) {
        Ok(s) => println!("{s}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
