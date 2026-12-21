fn main() {
    // The window backends that talk to an X server: every target except Windows, Apple systems,
    // Android and wasm. Build scripts see the target only through these variables.
    println!("cargo::rustc-check-cfg=cfg(x11_backend)");
    let target = |name: &str| std::env::var(name).unwrap_or_default();
    let (os, vendor, arch) = (
        target("CARGO_CFG_TARGET_OS"),
        target("CARGO_CFG_TARGET_VENDOR"),
        target("CARGO_CFG_TARGET_ARCH"),
    );
    if os != "windows" && vendor != "apple" && os != "android" && arch != "wasm32" {
        println!("cargo::rustc-cfg=x11_backend");
    }

    // Windows: embed the app icon into the .exe.
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/logo/app/icon.ico");
        res.compile().expect("embedding the Windows icon failed");
    }
}
