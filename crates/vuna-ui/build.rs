fn main() {
    // Slint names the translation domain after the package, and the catalogues are
    // `locales/<code>/LC_MESSAGES/vuna-app.po` (the name translators and `cargo xtask i18n` use).
    // SAFETY: the build script has not started a thread yet, so nothing reads the environment
    // while it changes.
    unsafe { std::env::set_var("CARGO_PKG_NAME", "vuna-app") };

    // The compiler recurses deeply through a UI this size; Windows gives a main thread 1 MiB of
    // stack, so it runs on a thread that has more.
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(|| {
            let config = slint_build::CompilerConfiguration::new()
                .with_style("fluent-dark".into())
                .with_bundled_translations(concat!(env!("CARGO_MANIFEST_DIR"), "/../../locales"));
            slint_build::compile_with_config("ui/app.slint", config).expect("Slint build failed");
        })
        .expect("starting the Slint compiler thread")
        .join()
        .expect("the Slint compiler thread panicked");
}
