// Tell the linker where libmpv lives on each OS (`mpv::sys` links `mpv`).
// Search paths from this build script apply to every binary that depends on vuna-player.
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=LIBMPV_DIR");
    match env::var("CARGO_CFG_TARGET_OS").unwrap().as_str() {
        "macos" => {
            // The LGPL build of scripts/build-libmpv-lgpl.sh comes first: it is what ships.
            let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
            let lgpl = env::var_os("LIBMPV_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| manifest.join("../../vendor/mpv-lgpl/lib"));
            println!(
                "cargo:rerun-if-changed={}",
                lgpl.join("libmpv.dylib").display()
            );
            if lgpl.join("libmpv.dylib").exists() {
                println!("cargo:rustc-link-search=native={}", lgpl.display());
            }
            // Otherwise Homebrew's (a GPL build, fine for development): Apple Silicon and Intel
            // prefixes are not on the default search path.
            for dir in ["/opt/homebrew/lib", "/usr/local/lib"] {
                if Path::new(dir).exists() {
                    println!("cargo:rustc-link-search=native={dir}");
                }
            }
        }
        "windows" => {
            let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
            let dir = env::var_os("LIBMPV_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| manifest.join("../../vendor/libmpv"));
            if !dir.join("libmpv-2.dll").exists() {
                panic!(
                    "libmpv not found in {}. Run `cargo xtask fetch-libmpv` or set LIBMPV_DIR.",
                    dir.display()
                );
            }
            // MSVC looks for mpv.lib; the GNU import library in mpv-dev works under that name.
            let msvc_lib = dir.join("mpv.lib");
            if !msvc_lib.exists() {
                fs::copy(dir.join("libmpv.dll.a"), &msvc_lib).expect("copy import library");
            }
            println!("cargo:rustc-link-search=native={}", dir.display());
            // Put the DLL next to the executable so `cargo run` works.
            let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
            if let Some(profile_dir) = out_dir.ancestors().nth(3) {
                let _ = fs::copy(dir.join("libmpv-2.dll"), profile_dir.join("libmpv-2.dll"));
            }
        }
        _ => {}
    }
}
