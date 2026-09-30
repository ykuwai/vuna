//! `cargo xtask install-desktop`: register the release build with a Linux desktop (application
//! menu, dock icon, "Open with"). Writes to `$XDG_DATA_HOME` (default `~/.local/share`) only.

use crate::util::{self, repo_root};
use anyhow::{Context, Result, bail};
use std::path::PathBuf;
use std::process::Command;

const MIME_TYPES: &str = "video/mp4;video/x-matroska;video/webm;video/quicktime;video/x-msvideo;\
video/x-ms-wmv;video/x-flv;video/mp2t;video/mpeg;video/ogg;video/3gpp;application/x-matroska;\
video/dv;video/3gpp2;application/mxf;application/vnd.ms-asf;video/x-ms-asf;";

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

    for size in ["256", "64"] {
        let src = root
            .join("assets")
            .join("logo")
            .join(format!("vuna-{size}.png"));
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
    std::fs::copy(root.join("assets/logo/vuna.svg"), scalable.join("vuna.svg"))?;

    let apps = data.join("applications");
    std::fs::create_dir_all(&apps)?;
    let desktop = apps.join("vuna.desktop");
    std::fs::write(
        &desktop,
        format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=vuna\n\
             GenericName=Video Player\n\
             GenericName[ja]=動画プレイヤー\n\
             Comment=A beautiful local video player\n\
             Comment[ja]=美しいローカル動画プレイヤー\n\
             Exec=\"{}\" %F\n\
             Icon=vuna\n\
             Terminal=false\n\
             Categories=AudioVideo;Video;Player;\n\
             MimeType={MIME_TYPES}\n\
             StartupWMClass=vuna\n\
             StartupNotify=true\n",
            exe.display()
        ),
    )?;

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
