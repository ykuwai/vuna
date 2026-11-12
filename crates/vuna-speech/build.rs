//! On macOS, builds `vuna-speech-helper` (Apple's speech recognition, see
//! `helper/speech_helper.swift`) with `swiftc` and puts it in the build folder beside the `vuna`
//! binary, where the app finds it in a development build; `cargo xtask dist` copies it into the
//! app bundle. Without `swiftc` (the Xcode Command Line Tools) the build goes on with a warning and
//! the app offers whisper.cpp only.

use std::env;
use std::path::PathBuf;
use std::process::Command;

const SOURCE: &str = "helper/speech_helper.swift";
const HELPER: &str = "vuna-speech-helper";

fn main() {
    println!("cargo:rerun-if-changed={SOURCE}");
    println!("cargo:rerun-if-env-changed=VUNA_NO_SPEECH_HELPER");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos")
        || env::var_os("VUNA_NO_SPEECH_HELPER").is_some()
    {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => {
            println!("cargo:warning=no speech helper for {other:?}");
            return;
        }
    };
    let built = out.join(HELPER);
    // OUT_DIR is <target>/<profile>/build/vuna-speech-<hash>/out; the helper goes beside `vuna`.
    let dest = out.ancestors().nth(3).map(|dir| dir.join(HELPER));
    // macOS 12, as the app's Info.plist: the helper chooses SpeechAnalyzer at run time.
    let status = Command::new("swiftc")
        .args(["-O", "-parse-as-library", "-target"])
        .arg(format!("{arch}-apple-macos12.0"))
        .arg(SOURCE)
        .arg("-o")
        .arg(&built)
        .status();
    if !status.is_ok_and(|s| s.success()) {
        println!(
            "cargo:warning=swiftc could not build the speech helper; Apple's speech recognition \
             will not be offered (xcode-select --install)"
        );
        // A helper an earlier build left would go into the app bundle with this build.
        if let Some(dest) = &dest {
            let _ = std::fs::remove_file(dest);
        }
        return;
    }
    if let Some(dest) = &dest
        && let Err(e) = std::fs::copy(&built, dest)
    {
        println!("cargo:warning=the speech helper could not be copied: {e}");
        let _ = std::fs::remove_file(dest);
    }
}
