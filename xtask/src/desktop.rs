//! `cargo xtask install-desktop`: register the release build with a Linux desktop (application
//! menu, dock icon, "Open with"). Writes to `$XDG_DATA_HOME` (default `~/.local/share`) only.

use crate::util::{self, repo_root};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn install() -> Result<()> {
    if !cfg!(target_os = "linux") {
        bail!("install-desktop is for Linux; Windows and macOS get their icon from the app bundle");
    }
    let root = repo_root();
    let exe = root.join("target").join("release").join("vuna");
    if !exe.is_file() {
        bail!(
            "{} not found; build it first with `cargo build --release -p vuna-app`",
            util::display_rel(&exe)
        );
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .context("neither XDG_DATA_HOME nor HOME is set")?;

    copy_icons(&data)?;

    let apps = data.join("applications");
    std::fs::create_dir_all(&apps)?;
    let desktop = apps.join("vuna.desktop");
    std::fs::write(&desktop, entry(&format!("\"{}\"", exe.display())))?;

    // Refresh the MIME cache when the tool exists; harmless if it doesn't. No icon cache: a
    // user's hicolor folder has no index.theme, gtk-update-icon-cache then fails and leaves a
    // temporary file behind, and GTK finds the icon without a cache anyway.
    let _ = Command::new("update-desktop-database").arg(&apps).status();

    println!("installed {}", desktop.display());
    println!(
        "vuna now appears in the application menu with its icon, and its window uses that icon in the dock (restart vuna if it is running)."
    );
    println!(
        "To make it the default video player: xdg-mime default vuna.desktop video/mp4 video/x-matroska"
    );
    Ok(())
}

/// Copies the app icons into the `icons/hicolor` theme under `data` (a `share` folder).
pub fn copy_icons(data: &Path) -> Result<()> {
    let root = repo_root();
    // The icon without a plate, as the dock and the panel show it.
    for size in ["16", "24", "32", "48", "64", "128", "256", "512"] {
        let src = root
            .join("assets")
            .join("logo")
            .join("app")
            .join(format!("icon-{size}.png"));
        let dir = data
            .join("icons/hicolor")
            .join(format!("{size}x{size}"))
            .join("apps");
        std::fs::create_dir_all(&dir)?;
        std::fs::copy(&src, dir.join("vuna.png"))
            .with_context(|| format!("copying {}", src.display()))?;
    }
    let scalable = data.join("icons/hicolor/scalable/apps");
    std::fs::create_dir_all(&scalable)?;
    std::fs::copy(
        root.join("assets/logo/app/icon.svg"),
        scalable.join("vuna.svg"),
    )?;
    Ok(())
}

/// The text of `vuna.desktop`, with `exec` as the program to run.
pub fn entry(exec: &str) -> String {
    let mime_types = vuna_core::kinds::desktop_mime_types();
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=vuna\n\
         GenericName=Video Player\n\
         GenericName[ja]=動画プレイヤー\n\
         Comment=A beautiful local video player\n\
         Comment[ja]=美しいローカル動画プレイヤー\n\
         Exec={exec} %F\n\
         Icon=vuna\n\
         Terminal=false\n\
         Categories=AudioVideo;Video;Player;\n\
         MimeType={mime_types}\n\
         StartupWMClass=vuna\n\
         StartupNotify=true\n"
    )
}
