//! What there is to decide, apart from Windows: which vuna is here, and how far the installing is.

use std::cmp::Ordering;

/// The version this installer brings.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What to do first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// No vuna here: install.
    Install,
    /// An older one, or one that says no version (damaged): bring it up to date.
    Update,
    /// This version is here already: ask.
    Same,
    /// A newer one is here: ask.
    Newer(String),
}

/// The plan for a folder that holds something (`occupied`) and says it is `installed`.
pub fn plan(occupied: bool, installed: Option<&str>) -> Plan {
    match installed {
        None if occupied => Plan::Update,
        None => Plan::Install,
        Some(installed) => match compare(installed, VERSION) {
            Some(Ordering::Equal) => Plan::Same,
            Some(Ordering::Greater) => Plan::Newer(installed.to_owned()),
            _ => Plan::Update,
        },
    }
}

/// Compares the numbers of two versions. `None` when one is not a version.
fn compare(a: &str, b: &str) -> Option<Ordering> {
    let numbers = |v: &str| -> Option<Vec<u64>> {
        let numbers = v.split(['-', '+']).next()?;
        numbers.split('.').map(|n| n.parse().ok()).collect()
    };
    Some(numbers(a)?.cmp(&numbers(b)?))
}

/// The version in Velopack's `sq.version` (a small XML file).
pub fn version_in(manifest: &str) -> Option<String> {
    let (_, rest) = manifest.split_once("<version>")?;
    let (version, _) = rest.split_once("</version>")?;
    Some(version.trim().to_owned()).filter(|v| !v.is_empty())
}

/// The steps in the log of Velopack's Setup: from which line on, how far that is, and how far it
/// may creep until the next one. Only the bar uses them: whether it went well, the exit code and
/// the version on the disk say.
const STEPS: [(&str, f32, f32); 6] = [
    ("Starting Velopack Setup", 0.08, 0.12),
    ("Starting installation!", 0.14, 0.18),
    ("Copying nupkg", 0.20, 0.28),
    ("Extracting ", 0.30, 0.68),
    ("Creating shortcuts", 0.70, 0.78),
    ("Starting process install hook", 0.80, 0.97),
];

/// How far the log is: where the bar is at least, and where it stops for now.
pub fn progress(log: &str) -> (f32, f32) {
    let step = STEPS.iter().rev().find(|(line, ..)| {
        // "Extracting Update.exe" comes earlier than the files of the app.
        log.lines().any(|l| {
            l.contains(line) && !l.contains("Extracting Update") && !l.contains("Extracting stub")
        })
    });
    step.map_or((0.02, 0.07), |&(_, from, to)| (from, to))
}

/// The last thing Velopack's Setup called an error, without the time and the like before it.
pub fn last_error(log: &str) -> Option<String> {
    let line = log.lines().rev().find(|l| l.contains("[ERROR]"))?;
    let (_, error) = line.split_once("[ERROR]")?;
    Some(error.trim().to_owned()).filter(|e| !e.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_and_a_newer_version_ask() {
        assert_eq!(plan(false, None), Plan::Install);
        assert_eq!(plan(true, None), Plan::Update);
        assert_eq!(plan(true, Some("0.1.2")), Plan::Update);
        assert_eq!(plan(true, Some("not a version")), Plan::Update);
        assert_eq!(plan(true, Some(VERSION)), Plan::Same);
        assert_eq!(plan(true, Some("999.0.0")), Plan::Newer("999.0.0".into()));
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert_eq!(compare("0.1.10", "0.1.9"), Some(Ordering::Greater));
        assert_eq!(compare("0.1.3", "0.2.0"), Some(Ordering::Less));
        assert_eq!(compare("0.1.x", "0.1.3"), None);
    }

    #[test]
    fn the_version_comes_out_of_the_manifest() {
        let manifest = "<metadata>\n<id>vuna</id>\n<version>0.1.3</version>\n</metadata>";
        assert_eq!(version_in(manifest).as_deref(), Some("0.1.3"));
        assert_eq!(version_in("<metadata/>"), None);
    }

    #[test]
    fn the_bar_follows_the_log_and_never_goes_back() {
        let lines = [
            "[INFO] Starting Velopack Setup (1.2.161)",
            "[INFO] Starting installation!",
            "[INFO] Extracting Update.exe...",
            "[INFO] Extracting stub 'vuna_ExecutionStub.exe' to '...'",
            "[INFO] Copying nupkg to packages directory...",
            "[INFO] Extracting 13 app files to '...'...",
            "[INFO] Creating shortcuts...",
            "[INFO] Starting process install hook",
        ];
        let mut log = String::new();
        let mut before = progress(&log).0;
        for line in lines {
            log.push_str(line);
            log.push('\n');
            let (from, to) = progress(&log);
            assert!(from >= before && to > from && to < 1.0, "{line}");
            before = from;
        }
        assert!(before >= 0.8);
    }

    #[test]
    fn the_last_error_is_found() {
        let log = "[setup:1] [03:11:28] [ERROR] Installation failed!\n[setup:1] [03:11:29] [ERROR] No room\n[INFO] bye";
        assert_eq!(last_error(log).as_deref(), Some("No room"));
        assert_eq!(last_error("[INFO] fine"), None);
    }
}
