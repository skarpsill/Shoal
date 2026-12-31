fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=assets/icons/shoal.ico");

    // Release packaging runs on Windows with the MSVC resource compiler.
    #[cfg(windows)]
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
