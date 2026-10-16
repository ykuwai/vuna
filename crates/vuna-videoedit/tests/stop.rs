//! An export with a real ffmpeg that is dropped halfway: ffmpeg must be gone at once and no
//! temporary file may stay next to the video. Linux only (the child is found through /proc);
//! skips itself when ffmpeg or libx264 is missing.

#![cfg(target_os = "linux")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use vuna_videoedit::{
    Backend, CancelFlag, ExportJob, ExportRequest, Ffmpeg, PlanOptions, Precision, TempLedger, plan,
};

fn tools() -> Option<Ffmpeg> {
    match Ffmpeg::locate(None) {
        Ok(ff) if ff.caps.libx264 && ff.caps.aac => Some(ff),
        Ok(_) => {
            eprintln!("skipped: no libx264 or aac encoder");
            None
        }
        Err(e) => {
            eprintln!("skipped: {e}");
            None
        }
    }
}

/// 1280x720 30 fps H.264 with AAC, `secs` long, made quickly.
fn clip(ff: &Ffmpeg, dir: &Path, secs: u32) -> PathBuf {
    let out = dir.join("clip.mp4");
    let status = Command::new(&ff.ffmpeg)
        .args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg(format!("testsrc2=s=1280x720:r=30:d={secs}"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!("sine=f=440:r=48000:d={secs}"))
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "60",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
        ])
        .arg(&out)
        .status()
        .unwrap();
    assert!(status.success());
    out
}

/// The processes whose command line mentions `needle`.
fn processes_mentioning(needle: &str) -> Vec<u32> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/proc").unwrap().flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(cmdline) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if String::from_utf8_lossy(&cmdline).contains(needle) {
            found.push(pid);
        }
    }
    found
}

fn leftovers_in(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".vuna-tmp-") || n.contains(" edit"))
        .collect()
}

fn request(
    ff: &Ffmpeg,
    src: &Path,
    keep: &[(f64, f64)],
    precision: Precision,
    ledger: TempLedger,
) -> ExportRequest {
    let index = Arc::new(ff.probe(src, &CancelFlag::new()).unwrap());
    let options = PlanOptions {
        precision,
        ..PlanOptions::default()
    };
    let plan = plan(&index, keep, &options).unwrap();
    ExportRequest {
        source: src.to_path_buf(),
        index,
        plan,
        dest_dir: None,
        temps: ledger,
    }
}

#[test]
fn dropping_a_running_export_kills_ffmpeg_and_removes_its_file() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let videos = dir.path().join("videos");
    fs::create_dir(&videos).unwrap();
    let ledger_file = dir.path().join("state").join("export-temp.json");
    let src = clip(&ff, &videos, 60);
    let needle = videos.to_str().unwrap().to_string();

    let job = ExportJob::start(
        Arc::new(ff.clone()),
        request(
            &ff,
            &src,
            &[(5.0, 55.0)],
            Precision::Exact,
            TempLedger::new(ledger_file.clone()),
        ),
        || {},
    )
    .unwrap();

    // Halfway: ffmpeg runs and writes the hidden file, which is on the ledger.
    let start = Instant::now();
    while job.fraction() <= 0.0 || job.temp_files().is_empty() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the export did not start"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let temps = job.temp_files();
    assert!(temps.iter().all(|t| t.exists()));
    assert!(ledger_file.exists());
    let running = processes_mentioning(&needle);
    assert!(!running.is_empty(), "no ffmpeg found");

    let dropped = Instant::now();
    drop(job);
    assert!(
        dropped.elapsed() < Duration::from_secs(2),
        "stopping took too long"
    );

    for pid in running {
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "ffmpeg {pid} still runs"
        );
    }
    assert!(processes_mentioning(&needle).is_empty());
    assert!(temps.iter().all(|t| !t.exists()));
    assert!(
        leftovers_in(&videos).is_empty(),
        "{:?}",
        leftovers_in(&videos)
    );
    assert!(!ledger_file.exists());
    assert!(src.exists());
}

#[test]
fn a_finished_export_leaves_only_the_new_file() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let ledger_file = dir.path().join("export-temp.json");
    let src = clip(&ff, dir.path(), 6);
    let mut job = ExportJob::start(
        Arc::new(ff.clone()),
        request(
            &ff,
            &src,
            &[(2.0, 6.0)],
            Precision::Fast,
            TempLedger::new(ledger_file.clone()),
        ),
        || {},
    )
    .unwrap();
    let start = Instant::now();
    let result = loop {
        if let Some(r) = job.take_result() {
            break r.unwrap();
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the export did not end"
        );
        thread::sleep(Duration::from_millis(20));
    };
    drop(job);
    assert!(result.path.exists());
    assert_eq!(
        result.path.file_name().unwrap().to_str().unwrap(),
        "clip edit.mp4"
    );
    let names: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".vuna-tmp-"))
        .collect();
    assert!(names.is_empty(), "{names:?}");
    assert!(!ledger_file.exists());
}
