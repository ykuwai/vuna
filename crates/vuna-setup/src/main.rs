//! The Setup.exe of vuna on Windows. The installing itself is done by the Setup.exe that Velopack
//! makes, which is inside this program and runs without a word. This is the window around it: how
//! far it is, that it is done, and a button that opens vuna. An older vuna is updated without a
//! question.
//!
//! With `--silent` there is no window, and every argument goes on to Velopack's Setup.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))] // Only its tests are there to use it.
mod state;
#[cfg(windows)]
mod system;
#[cfg(windows)]
mod window;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))] // Only its tests are there to use it.
mod words;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let code = if args.iter().any(|a| a == "--silent" || a == "-s") {
        system::run_payload(&args).unwrap_or(1)
    } else {
        window::run().unwrap_or(1)
    };
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}

#[cfg(not(windows))]
fn main() {
    eprintln!("vuna-setup is the installer of vuna on Windows");
}
