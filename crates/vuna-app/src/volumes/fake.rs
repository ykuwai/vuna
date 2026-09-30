//! Pretend volumes for testing the device behaviour without hardware. Inert unless the
//! environment asks for it.
//!
//! `VUNA_FAKE_VOLUMES=<dir1>[:<dir2>]` (the OS's path list separator) makes each directory a
//! removable volume: its label is the directory's name, its identity `fake:<label>`, its mount
//! path the directory itself. The real monitor is not started then.
//!
//! `VUNA_FAKE_VOLUMES_CTL=<dir>` adds a thread that looks into that directory a few times a
//! second. Every file in it is read as commands, one per line, and deleted:
//!
//! | line | effect |
//! |---|---|
//! | `plug <label> <path>` | the directory `<path>` appears as a volume (a new identity is not needed to bring one back) |
//! | `unplug <label>` | the volume disappears, as if pulled out |
//! | `busy <label>` | the next ejects of it fail as in use |
//! | `idle <label>` | ejects of it succeed again (the default) |
//! | `delay <ms>` | ejects take this long before they answer |
//! | `rescan` | wake the monitor now |
//!
//! Ejecting a fake volume succeeds unless `busy` was given, and removes it from the list like a
//! real eject does. No file in the directories is ever touched.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;
use vuna_volumes::{DeviceKind, EjectError, FakeSource, VolumeId, VolumeInfo, VolumeSource};

/// The fake source the environment asks for, if it does.
pub(super) fn from_env() -> Option<Box<dyn VolumeSource>> {
    let list = std::env::var_os("VUNA_FAKE_VOLUMES")?;
    let source = FakeSource::new();
    for dir in std::env::split_paths(&list).filter(|d| !d.as_os_str().is_empty()) {
        source.add(volume(&label_of(&dir), &dir));
    }
    if let Some(ctl) = std::env::var_os("VUNA_FAKE_VOLUMES_CTL") {
        watch(PathBuf::from(ctl), source.clone());
    }
    tracing::info!("fake volumes from VUNA_FAKE_VOLUMES");
    Some(Box::new(source))
}

fn label_of(dir: &Path) -> String {
    dir.file_name()
        .map_or_else(|| "FAKE".to_owned(), |n| n.to_string_lossy().into_owned())
}

fn id_of(label: &str) -> VolumeId {
    VolumeId::new(format!("fake:{label}"))
}

fn volume(label: &str, dir: &Path) -> VolumeInfo {
    VolumeInfo {
        id: id_of(label),
        label: label.to_owned(),
        capacity: Some(16_000_000_000),
        mount_path: dir.to_path_buf(),
        fs: Some("exfat".into()),
        kind: DeviceKind::Usb,
        ejectable: true,
        read_only: false,
    }
}

#[derive(Debug, PartialEq)]
enum Command {
    Plug(String, PathBuf),
    Unplug(String),
    Busy(String),
    Idle(String),
    Delay(Duration),
    Rescan,
}

fn parse(line: &str) -> Option<Command> {
    let line = line.trim();
    let mut words = line.splitn(3, ' ');
    let verb = words.next()?;
    let label = words.next().map(str::to_owned);
    match (verb, label) {
        ("plug", Some(label)) => {
            let path = words.next()?.trim();
            (!path.is_empty()).then(|| Command::Plug(label, PathBuf::from(path)))
        }
        ("unplug", Some(label)) => Some(Command::Unplug(label)),
        ("busy", Some(label)) => Some(Command::Busy(label)),
        ("idle", Some(label)) => Some(Command::Idle(label)),
        ("delay", Some(ms)) => ms
            .parse()
            .ok()
            .map(|ms| Command::Delay(Duration::from_millis(ms))),
        ("rescan", _) => Some(Command::Rescan),
        _ => None,
    }
}

fn apply(source: &FakeSource, command: Command) {
    match command {
        Command::Plug(label, dir) => source.add(volume(&label, &dir)),
        Command::Unplug(label) => source.remove(&id_of(&label)),
        Command::Busy(label) => source.set_eject_result(&id_of(&label), Err(EjectError::Busy)),
        Command::Idle(label) => source.set_eject_result(&id_of(&label), Ok(())),
        Command::Delay(d) => source.set_eject_delay(d),
        Command::Rescan => {}
    }
    source.wake();
}

fn watch(ctl: PathBuf, source: FakeSource) {
    crate::spawn::named("vuna-fake-volumes", move || {
        loop {
            std::thread::sleep(Duration::from_millis(200));
            let Ok(entries) = std::fs::read_dir(&ctl) else {
                continue;
            };
            let mut files: Vec<OsString> = entries
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.file_name())
                .collect();
            files.sort();
            for name in files {
                let path = ctl.join(&name);
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let _ = std::fs::remove_file(&path);
                for command in text.lines().filter_map(parse) {
                    tracing::info!("fake volumes: {command:?}");
                    apply(&source, command);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_parsed_with_paths_that_hold_spaces() {
        assert_eq!(
            parse("plug CAM /tmp/my stick/CAM"),
            Some(Command::Plug("CAM".into(), "/tmp/my stick/CAM".into()))
        );
        assert_eq!(parse("unplug CAM"), Some(Command::Unplug("CAM".into())));
        assert_eq!(parse("busy CAM"), Some(Command::Busy("CAM".into())));
        assert_eq!(
            parse("delay 250"),
            Some(Command::Delay(Duration::from_millis(250)))
        );
        assert_eq!(parse("rescan"), Some(Command::Rescan));
        assert_eq!(parse("plug CAM"), None);
        assert_eq!(parse("eject CAM"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn a_volume_is_identified_by_its_label_so_it_can_come_back() {
        let v = volume("CAM", Path::new("/tmp/a/CAM"));
        assert_eq!(v.id, id_of("CAM"));
        assert_eq!(label_of(&v.mount_path), "CAM");
        // Plugged in again at another place: the same volume.
        assert_eq!(volume("CAM", Path::new("/tmp/b/CAM")).id, v.id);
    }
}
