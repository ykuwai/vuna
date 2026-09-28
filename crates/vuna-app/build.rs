fn main() {
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent-dark".into())
        .with_bundled_translations(concat!(env!("CARGO_MANIFEST_DIR"), "/../../locales"));
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint build failed");

    // Windows: embed the app icon into the .exe.
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/logo/vuna.ico");
        res.compile().expect("embedding the Windows icon failed");
    }
}
