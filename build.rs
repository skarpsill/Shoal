fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=assets/icons/shoal.ico");

    assert!(
        env!("CARGO_PKG_VERSION_PRE").is_empty() && !env!("CARGO_PKG_VERSION").contains('+'),
        "Shoal versions must use numeric major.minor.build"
    );
    let beta = env!("CARGO_PKG_VERSION_MAJOR") == "0";
    let channel = if beta { "Beta" } else { "Stable" };
    let suffix = if beta { "b" } else { "" };
    println!("cargo:rustc-env=SHOAL_CHANNEL={channel}");
    println!(
        "cargo:rustc-env=SHOAL_VERSION={}{suffix}",
        env!("CARGO_PKG_VERSION")
    );

    // Release packaging runs on Windows with the MSVC resource compiler.
    #[cfg(all(windows, feature = "gui"))]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/icons/shoal.ico")
            .set("FileDescription", "Shoal — Hi-Fi Player")
            .set("ProductName", "Shoal")
            .set("CompanyName", "Shoal contributors")
            .set("OriginalFilename", "shoal.exe")
            .set("FileVersion", env!("CARGO_PKG_VERSION"))
            .set("ProductVersion", env!("CARGO_PKG_VERSION"))
            .compile()
            .expect("Failed to embed Shoal resources with the Windows SDK");
    }
}
