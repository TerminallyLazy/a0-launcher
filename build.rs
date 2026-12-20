fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows_resources();
    }
}

#[cfg(windows)]
fn windows_resources() {
    use winresource::{VersionInfo, WindowsResource};

    println!("cargo::rerun-if-changed=shell/assets/icon.ico");
    println!("cargo::rerun-if-env-changed=A0_LAUNCHER_APP_VERSION");
    let version = std::env::var("A0_LAUNCHER_APP_VERSION")
        .unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_owned());
    let parts = version
        .split('.')
        .map(str::parse::<u16>)
        .collect::<Result<Vec<_>, _>>()
        .expect("Windows version components must be integers from 0 through 65535");
    let [major, minor, patch] = parts[..] else {
        panic!("Expected a major.minor.patch Windows version");
    };
    let numeric = u64::from(major) << 48 | u64::from(minor) << 32 | u64::from(patch) << 16;
    WindowsResource::new()
        .set_icon("shell/assets/icon.ico")
        .set("CompanyName", "Agent Zero Team")
        .set("ProductName", env!("CARGO_PKG_DESCRIPTION"))
        .set("FileDescription", env!("CARGO_PKG_DESCRIPTION"))
        .set("InternalName", env!("CARGO_PKG_NAME"))
        .set("OriginalFilename", "a0-launcher.exe")
        .set("FileVersion", &version)
        .set("ProductVersion", &version)
        .set_version_info(VersionInfo::FILEVERSION, numeric)
        .set_version_info(VersionInfo::PRODUCTVERSION, numeric)
        .compile_for("a0-launcher")
        .expect("Failed to embed the Windows launcher icon and version metadata");
}
