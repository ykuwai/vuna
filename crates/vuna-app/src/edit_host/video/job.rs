//! The export: how it is made (chosen by itself from the plans), its sheet, the job on its
//! worker, and the question before closing what an export runs in.

use super::*;

/// The question before closing stops an export ignores its stopping button this long after it
/// opened (as the Slint side's `Theme.arm-delay`), so a held key cannot answer it.
pub(super) const ARM_AFTER: Duration = Duration::from_millis(450);

/// The ledger of temporary export files, in the app's own data folder.
pub(super) const LEDGER_FILE: &str = "video-edit-temp.json";

/// An export in progress or finished. Dropping a running one stops it (see [`ExportJob`]).
pub(super) enum Job {
    Idle,
    Running(ExportJob),
    Done(ExportResult),
    Failed(ExportError),
    /// Not started: a sound clip's file (this name) is not there.
    MissingClip(String),
    /// Not started: this many masks of the edit (from a newer vuna) cannot be drawn by this
    /// build; exporting would leave what they cover as it is.
    UndrawableMasks(usize),
    Cancelled,
}

impl Job {
    /// As the sheet reads it (`VideoEditState.job`): 0 nothing, 1 running, 2 done, 3 done but
    /// the file could not be read back, 4 failed or not started, 5 stopped.
    pub(super) fn state(&self) -> i32 {
        match self {
            Job::Idle => 0,
            Job::Running(_) => 1,
            Job::Done(r) if r.report.ok() => 2,
            Job::Done(_) => 3,
            Job::Failed(_) | Job::MissingClip(_) | Job::UndrawableMasks(_) => 4,
            Job::Cancelled => 5,
        }
    }

    /// Why it failed (`VideoEditState.job-error`: 1 no space, 2 a read-only folder, 3 too many
    /// parts, 4 nothing kept, 5 no ffmpeg, 6 a video over the picture is missing, 7 a sound
    /// clip is missing, 8 masks of a newer vuna; 0 anything else) and the small print.
    fn error(&self) -> (i32, String) {
        match self {
            Job::Done(r) => (0, unreadable_detail(r)),
            Job::Failed(err) => {
                let code = match err {
                    ExportError::NoSpace { .. } => 1,
                    ExportError::ReadOnly(_) => 2,
                    ExportError::Plan(PlanError::TooManySegments { .. }) => 3,
                    ExportError::Plan(PlanError::NothingKept) => 4,
                    ExportError::ToolMissing => 5,
                    ExportError::OverlayMissing(_) => 6,
                    _ => 0,
                };
                (code, error_detail(err))
            }
            Job::MissingClip(name) => (7, name.clone()),
            Job::UndrawableMasks(n) => (8, n.to_string()),
            _ => (0, String::new()),
        }
    }
}

/// The quality the sheet's number stands for.
pub(super) fn quality_of(n: u8) -> vuna_videoedit::Quality {
    use vuna_videoedit::Quality;
    match n {
        1 => Quality::High,
        2 => Quality::Standard,
        3 => Quality::Small,
        _ => Quality::Keep,
    }
}

/// An editor's export: how it is made, its plans, its sheet and its job.
pub(super) struct Export {
    /// How the export is made is chosen by itself (see [`Editor::effective`]). Only the
    /// advanced choice to make the whole video again is the user's.
    pub(super) reencode_all: bool,
    /// The advanced choice to leave the location tags (GPS) out of the result.
    pub(super) strip_location: bool,
    /// The picture's quality (0 as it is: a copy when it can be one) and the height it is scaled
    /// down to (0: its own). Either one makes the whole video again.
    pub(super) quality: u8,
    pub(super) height: u32,
    pub(super) smart_ok: bool,
    pub(super) exact_ok: bool,
    /// Why the video cannot be made again in pieces (`VideoEditState.reencode-why`, 0 when it
    /// can), and its picture's codec, for the sheet's plain words.
    pub(super) smart_why: i32,
    pub(super) codec: String,
    /// Plans for the estimates, made when the edit list or the index changes, and the
    /// editor's version they are of.
    pub(super) plans: [Option<Result<ExportPlan, PlanError>>; 3],
    pub(super) plans_for: u64,
    pub(super) sheet_open: bool,
    pub(super) job: Job,
    /// [`Editor::edits`] when the running export started: it is marked as the edit's only when
    /// nothing changed while it ran (the file it made does not have those changes).
    pub(super) for_edits: u64,
    /// The name the export will get, looked for once (it asks the folder about each name it
    /// tries) until an export starts or ends.
    pub(super) out_name: Option<OutName>,
    /// Where the new file goes (the sheet's "Save to").
    pub(super) dest: Dest,
    /// The name typed in the sheet, without the extension (`None`: the proposed one).
    pub(super) typed: Option<String>,
    /// After an export that went well the original moves to this folder (off: `None`), once
    /// the user agreed to what will move (`move_ask`: the video, from and to).
    pub(super) move_to: Option<PathBuf>,
    pub(super) move_ask: Option<(PathBuf, PathBuf)>,
    /// After an export that went well the original goes to the trash instead (`move_ask` then
    /// holds the video and an empty place).
    pub(super) trash: bool,
    /// The new file to open once the original's question is answered.
    pub(super) open_result: Option<PathBuf>,
    /// The running or last export was started by the assistant: the original is left where it is
    /// and no tab opens.
    pub(super) assistant: bool,
}

/// Where the export's file goes: next to the original (the default), in the folder used last
/// time, or in one chosen now.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum Dest {
    #[default]
    Same,
    Last(PathBuf),
    Chosen(PathBuf),
}

/// What the sheet says of the new file before it is made.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct OutName {
    pub(super) dir: PathBuf,
    /// The name in the field, without the extension (typed, or proposed).
    pub(super) stem: String,
    pub(super) ext: String,
    /// The name the file will get (with the next number when the typed one is taken).
    pub(super) file: String,
    /// The typed name is taken: a number is added.
    pub(super) taken: bool,
    /// 0 fine, 1 the folder is not there, 2 it cannot be written to, 3 the typed name cannot
    /// be a file name.
    pub(super) problem: i32,
}

/// The new file of an export of `source` (ffprobe's `format`) into `dir`, named `typed` (or
/// the first free name of a cut). Looks at the folder, never writes to it.
pub(super) fn out_name(source: &Path, format: &str, dir: &Path, typed: Option<&str>) -> OutName {
    let container = naming::container_for(source, format);
    let ext = container.extension.clone();
    let free = |name: &dyn Fn(u32) -> String| {
        (1..10_000)
            .find(|&n| dir.join(name(n)).symlink_metadata().is_err())
            .unwrap_or(1)
    };
    let mut problem = match std::fs::metadata(dir) {
        Ok(m) if m.is_dir() && m.permissions().readonly() => 2,
        Ok(m) if m.is_dir() => 0,
        _ => 1,
    };
    // Another folder than the original's: a file of ours is made there and removed again, so a
    // folder of someone else's or a read-only drive is said before the export (the original's
    // folder is the export's own question).
    if problem == 0 && Some(dir) != source.parent() {
        match vuna_edit::create_temp_file(dir, "vuna-write-check") {
            Ok((tmp, file)) => {
                drop(file);
                let _ = std::fs::remove_file(tmp);
            }
            Err(_) => problem = 2,
        }
    }
    let typed = typed.map(str::trim).filter(|t| !t.is_empty());
    let probe = Path::new("x").with_extension(&ext);
    match typed {
        Some(t) => {
            let ok = crate::app::renamed_file_name(&probe, t, cfg!(windows)).is_ok();
            let n = free(&|n| naming::named_file(t, &ext, n));
            OutName {
                dir: dir.to_path_buf(),
                stem: t.to_string(),
                file: naming::named_file(t, &ext, n),
                taken: n > 1,
                problem: if problem == 0 && !ok { 3 } else { problem },
                ext,
            }
        }
        None => {
            let stem = source
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let n = free(&|n| naming::cut_file_name(&stem, &ext, n));
            let file = naming::cut_file_name(&stem, &ext, n);
            OutName {
                dir: dir.to_path_buf(),
                stem: file
                    .strip_suffix(&format!(".{ext}"))
                    .unwrap_or(&file)
                    .to_string(),
                file,
                taken: false,
                problem,
                ext,
            }
        }
    }
}

/// Where the original goes after the export: `dir` under its own name, or the next free one
/// (`name (2).ext`); nothing there is replaced.
pub(super) fn moved_to(original: &Path, dir: &Path) -> PathBuf {
    let stem = original
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = original
        .extension()
        .map(|e| e.to_string_lossy().into_owned());
    let name = |n: u32| match (&ext, n) {
        (Some(e), 1) => format!("{stem}.{e}"),
        (None, 1) => stem.clone(),
        (Some(e), n) => format!("{stem} ({n}).{e}"),
        (None, n) => format!("{stem} ({n})"),
    };
    (1..10_000)
        .map(|n| dir.join(name(n)))
        .find(|p| p.symlink_metadata().is_err())
        .unwrap_or_else(|| dir.join(name(1)))
}

/// How long the tabs that showed the original get to let go of it before it goes to the trash.
const TRASH_AFTER: Duration = Duration::from_millis(1500);

impl Default for Export {
    fn default() -> Export {
        Export {
            reencode_all: false,
            strip_location: false,
            quality: super::settings::Settings::load().export_quality(),
            height: super::settings::Settings::load().export_height(),
            smart_ok: false,
            exact_ok: false,
            smart_why: 0,
            codec: String::new(),
            plans: [None, None, None],
            plans_for: u64::MAX,
            sheet_open: false,
            job: Job::Idle,
            for_edits: 0,
            out_name: None,
            dest: Dest::Same,
            typed: None,
            move_to: None,
            move_ask: None,
            trash: false,
            open_result: None,
            assistant: false,
        }
    }
}

/// Where the plan of `precision` is kept (`Editor::plans`), also its number for the sheet.
fn slot_of(precision: Precision) -> usize {
    match precision {
        Precision::Fast => 0,
        Precision::Smart => 1,
        Precision::Exact => 2,
    }
}

/// The export sheet: how the export is made and why, the estimates, the job and its result.
/// `detail` is the index's problem, said while no export ran.
pub(super) fn push_sheet(e: &mut Editor, st: &VideoEditState<'_>, detail: String) {
    let precision = e.effective();
    st.set_sheet_open(e.export.sheet_open);
    st.set_precision(slot_of(precision) as i32);
    // Copied although a cut needs making again: this ffmpeg cannot (the cuts move a little).
    st.set_cuts_move(precision == Precision::Fast && e.edl.is_modified() && !e.copy_is_exact());
    // Made again whole without being asked: why, in plain words.
    st.set_reencode_why(if precision == Precision::Exact && !e.export.reencode_all {
        if e.export.smart_why == 0 {
            5
        } else {
            e.export.smart_why
        }
    } else {
        0
    });
    st.set_codec(e.export.codec.clone().into());
    st.set_exact_ok(e.export.exact_ok);
    st.set_reencode_all(e.export.reencode_all && e.export.exact_ok);
    st.set_strip_location(e.export.strip_location);
    st.set_quality(i32::from(e.export.quality));
    st.set_height(e.export.height as i32);
    st.set_src_height(e.index.as_ref().map_or(0, |i| {
        i.main_video().map_or(0, |v| {
            vuna_videoedit::mask::Picture::displayed(&i.streams[v]).height as i32
        })
    }));
    st.set_has_location(e.index.as_ref().is_some_and(|i| i.has_location()));
    let mut mb = [0f32; 3];
    let mut secs = [0f32; 3];
    if let Some(index) = &e.index {
        for (i, p) in e.export.plans.iter().enumerate() {
            if let Some(Ok(p)) = p {
                mb[i] = (p.estimated_bytes as f64 / 1_048_576.0) as f32;
                secs[i] = vuna_videoedit::plan::estimate_seconds(p, index) as f32;
            }
        }
    }
    // A lower quality and a smaller picture make a smaller file (a rough guess).
    if precision == Precision::Exact {
        let q = quality_of(e.export.quality).size_factor();
        let src = e.index.as_ref().map_or(0, |i| {
            i.main_video().map_or(0, |v| {
                vuna_videoedit::mask::Picture::displayed(&i.streams[v]).height
            })
        });
        let scale = if e.export.height >= 2 && src > e.export.height {
            (f64::from(e.export.height) / f64::from(src)).powi(2)
        } else {
            1.0
        };
        mb[2] *= (q * scale) as f32;
    }
    st.set_est_mb(ModelRc::new(VecModel::from(mb.to_vec())));
    st.set_est_secs(ModelRc::new(VecModel::from(secs.to_vec())));
    st.set_max_parts(PlanOptions::default().max_ranges as i32);
    if e.export.out_name.is_none() {
        e.export.out_name = Some(output_name(e));
    }
    let out = e.export.out_name.clone().expect("just set");
    let out_name = match &e.export.job {
        Job::Done(r) => r
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        _ => out.file.clone(),
    };
    st.set_out_name(out_name.into());
    // Where it goes and under which name (More options), and what happens to the original.
    st.set_dest_kind(match e.export.dest {
        Dest::Same => 0,
        Dest::Last(_) => 1,
        Dest::Chosen(_) => 2,
    });
    st.set_dest_dir(out.dir.to_string_lossy().into_owned().into());
    st.set_last_dir(
        settings::Settings::load()
            .export_dir()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_default()
            .into(),
    );
    st.set_out_stem(out.stem.into());
    st.set_out_ext(format!(".{}", out.ext).into());
    st.set_out_named(e.export.typed.is_some());
    st.set_out_taken(out.taken);
    st.set_out_problem(out.problem);
    st.set_move_on(e.export.move_to.is_some());
    st.set_move_dir(
        e.export
            .move_to
            .as_ref()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_default()
            .into(),
    );
    let (from, to) = e.export.move_ask.clone().unzip();
    let text = |p: Option<PathBuf>| {
        p.map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let saved = settings::Settings::load();
    st.set_move_ask(saved.move_ask());
    st.set_open_new(saved.open_result());
    st.set_trash_on(e.export.trash);
    st.set_move_confirm_open(from.is_some());
    st.set_move_from(text(from).into());
    st.set_move_to(text(to).into());
    let (job, (job_error, job_detail)) = (e.export.job.state(), e.export.job.error());
    let problems = match &e.export.job {
        Job::Done(r) => problem_rows(&r.report.problems),
        _ => Vec::new(),
    };
    st.set_problems(ModelRc::new(VecModel::from(problems)));
    st.set_job(job);
    st.set_job_error(job_error);
    st.set_detail(if job <= 1 { detail } else { job_detail }.into());
}

/// Why a video cannot be made again in pieces, as the export sheet says it
/// (`VideoEditState.reencode-why`): 1 its picture is not H.264, 2 interlaced, 3 Dolby Vision,
/// 4 mirrored, 5 how its picture is stored, 6 this ffmpeg cannot; 0 when it can (`smart` is the
/// tools' answer).
pub(super) fn reencode_reason(info: &vuna_videoedit::StreamInfo, smart: Option<&str>) -> i32 {
    let Some(why) = smart else { return 0 };
    if info.codec != "h264" {
        1
    } else if matches!(info.field_order.as_deref(), Some("tt" | "bb" | "tb" | "bt")) {
        2
    } else if info.dolby_vision {
        3
    } else if info.mirrored {
        4
    } else if why.contains("ffmpeg") {
        6
    } else {
        5
    }
}

pub(super) fn ledger_file() -> Option<PathBuf> {
    profile().map(|p| p.data.join(LEDGER_FILE))
}

/// A new ledger for one export (in memory only when there is no data folder).
pub(super) fn new_ledger() -> TempLedger {
    ledger_file().map(TempLedger::new).unwrap_or_default()
}

/// Removes, on a worker thread, the leftovers on the ledger that `allowed` lets it look at.
pub(in crate::edit_host) fn clean_leftovers(allowed: impl Fn(&Path) -> bool + Send + 'static) {
    let Some(file) = ledger_file().filter(|f| f.exists()) else {
        return;
    };
    crate::spawn::named("vuna-edit-leftovers", move || {
        // Which volumes are removable must be known first (D-084).
        crate::volumes::wait_ready(crate::volumes::READY_WAIT);
        let removed = vuna_videoedit::leftovers::sweep(&file, allowed);
        if !removed.is_empty() {
            tracing::info!("removed {} unfinished export file(s)", removed.len());
        }
    });
}

/// How much a closing takes with it: the app, then a window, then a tab.
pub(super) fn breadth(closing: Closing) -> u8 {
    match closing {
        Closing::Tab(_) | Closing::Editor => 0,
        Closing::Window => 1,
        Closing::Quit => 2,
    }
}

/// Moves a finished export's result into the editor. `true` when something changed.
pub(super) fn poll_job(e: &mut Editor) -> bool {
    let Job::Running(job) = &mut e.export.job else {
        return false;
    };
    let Some(result) = job.take_result() else {
        return false;
    };
    // The next export looks for a free name again (this one took one).
    e.export.out_name = None;
    e.export.job = match result {
        Ok(r) => {
            // Changed while it ran: the file is of the edit as it was, and the edit stays one
            // being worked on.
            if e.edits == e.export.for_edits {
                e.remember_export(&r.path);
            }
            // The original moves only after an export that went well, once the user agreed.
            // A trimmed song stays where it is, and is not opened (it would play in the music
            // player, away from its editor): the sheet says where it went.
            let settled = r.report.ok() && !e.export.assistant && !e.audio;
            if settled && let Some(dir) = &e.export.move_to {
                e.export.move_ask = Some((e.path.clone(), moved_to(&e.path, dir)));
            } else if settled && e.export.trash {
                e.export.move_ask = Some((e.path.clone(), PathBuf::new()));
            }
            // The new file is shown once that is settled (settings: open it, which is the usual).
            if r.report.ok()
                && !e.export.assistant
                && !e.audio
                && settings::Settings::load().open_result()
            {
                e.export.open_result = Some(r.path.clone());
            }
            Job::Done(r)
        }
        Err(ExportError::Cancelled) => Job::Cancelled,
        Err(err) => Job::Failed(err),
    };
    e.export.sheet_open = true;
    true
}

/// The places where the output is cut, as the sheet lists them: the first few, then a count.
pub(super) fn cut_points_text(points: &[f64]) -> String {
    const SHOWN: usize = 6;
    let mut text: Vec<String> = points
        .iter()
        .take(SHOWN)
        .map(|t| Clock(*t).to_string())
        .collect();
    if points.len() > SHOWN {
        text.push(format!("+{}", points.len() - SHOWN));
    }
    text.join(", ")
}

/// The folder the export goes to.
pub(super) fn out_dir(e: &Editor) -> PathBuf {
    match &e.export.dest {
        Dest::Same => naming::default_dir(&e.path),
        Dest::Last(d) | Dest::Chosen(d) => d.clone(),
    }
}

/// The name the export will get: the first free one in its folder.
pub(super) fn output_name(e: &Editor) -> OutName {
    let format = e.index.as_ref().map_or("", |i| i.format_name.as_str());
    out_name(&e.path, format, &out_dir(e), e.export.typed.as_deref())
}

/// What the check after exporting found, one row per finding: `kind` picks the sentence in the
/// sheet (`ExportSheet.problem-text`), `a` and `b` are the numbers it names.
pub(super) fn problem_rows(problems: &[VerifyProblem]) -> Vec<ExportProblem> {
    let row = |kind: i32, a: String, b: String| ExportProblem {
        kind,
        a: a.into(),
        b: b.into(),
    };
    let mut rows: Vec<ExportProblem> = Vec::new();
    for p in problems {
        let next = match p {
            VerifyProblem::DurationOff { expected, actual } => {
                row(0, fine_clock(*actual), fine_clock(*expected))
            }
            VerifyProblem::AvOffset(offset) if *offset >= 0.0 => {
                row(1, format!("{offset:.2}"), String::new())
            }
            VerifyProblem::AvOffset(offset) => row(2, format!("{:.2}", -offset), String::new()),
            VerifyProblem::NonMonotonic { .. } => row(3, String::new(), String::new()),
            VerifyProblem::Gap { at, .. } => row(4, Clock(*at).to_string(), String::new()),
            VerifyProblem::MissingStream(StreamKind::Video) => row(5, String::new(), String::new()),
            VerifyProblem::MissingStream(StreamKind::Audio) => row(6, String::new(), String::new()),
            VerifyProblem::MissingStream(StreamKind::Subtitle) => {
                row(7, String::new(), String::new())
            }
            VerifyProblem::MissingStream(_) => row(9, String::new(), String::new()),
            VerifyProblem::Unreadable(_) => row(8, String::new(), String::new()),
        };
        // One sentence says it once (several streams can have the same finding).
        if !rows
            .iter()
            .any(|r| r.kind == next.kind && r.a == next.a && r.b == next.b)
        {
            rows.push(next);
        }
    }
    rows
}

/// A length as the player shows it, with hundredths: `1:02.50`.
pub(super) fn fine_clock(secs: f64) -> String {
    let secs = secs.max(0.0);
    let whole = secs.floor();
    let hundredths = (((secs - whole) * 100.0).round() as u32).min(99);
    format!("{}.{hundredths:02}", Clock(whole))
}

/// ffprobe's words when the new file could not be read back, for the small print.
pub(super) fn unreadable_detail(r: &ExportResult) -> String {
    r.report
        .problems
        .iter()
        .find_map(|p| match p {
            VerifyProblem::Unreadable(why) => Some(why.chars().take(240).collect()),
            _ => None,
        })
        .unwrap_or_default()
}

/// The technical end of an error for the small print (ffmpeg's last line).
pub(super) fn error_detail(err: &ExportError) -> String {
    match err {
        ExportError::OverlayMissing(path) => path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        ),
        ExportError::Ffmpeg { log, .. } => log
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .chars()
            .take(240)
            .collect(),
        other => other.to_string(),
    }
}

impl Editor {
    pub(super) fn exporting(&self) -> bool {
        matches!(self.export.job, Job::Running(_))
    }

    /// How the export is made, without asking anyone. The cuts are always where the user put
    /// them: the picture is copied as it is when nothing needs making again (only the sound
    /// changed, or every cut falls where a copy can start); else only the moments around the
    /// cuts (and masks, videos over the picture) are made again and the rest copied (smart); a
    /// video that cannot be made again in pieces is made again whole (exact). A copy whose cuts
    /// move is only the last resort, for an ffmpeg that cannot make the picture at all. Making the
    /// whole video again is also the advanced option.
    pub(super) fn effective(&self) -> Precision {
        let looks = self.export.quality != 0 || self.export.height > 0;
        // A transition or a part played faster makes the planner choose it already.
        let forced = self
            .plan(Precision::Fast)
            .is_some_and(|p| p.precision == Precision::Exact);
        if (self.export.reencode_all || looks || forced) && self.export.exact_ok {
            Precision::Exact
        } else if self.copy_is_exact() {
            Precision::Fast
        } else if self.export.smart_ok && self.plan(Precision::Smart).is_some() {
            Precision::Smart
        } else if self.export.exact_ok {
            Precision::Exact
        } else {
            Precision::Fast
        }
    }

    /// The plain copy gives exactly the edit: every kept part starts and ends where it was put
    /// (within half a frame; the end of the video counts as put), nothing is merged, and there
    /// is nothing to draw on the picture.
    pub(super) fn copy_is_exact(&self) -> bool {
        let half = self.frame * 0.5;
        let total = self.edl.duration();
        self.edl.masks().is_empty()
            && self.edl.overlays().is_empty()
            && self.edl.tail() <= 0.0
            && self.export.plans_for == self.version
            && self.plan(Precision::Fast).is_some_and(|p| {
                p.warnings.is_empty()
                    && p.kept.iter().all(|k| {
                        let ((ra, rb), (ea, eb)) = (k.requested, k.effective);
                        (ea - ra).abs() <= half && ((eb - rb).abs() <= half || rb >= total - half)
                    })
            })
    }

    /// The plan options of `precision` for this edit (its sound included).
    pub(super) fn options(&self, precision: Precision) -> PlanOptions {
        PlanOptions {
            precision,
            audio: sound::plan_audio(self),
            tail_mode: self.edl.tail_mode(),
            overlays: overlays::plan_overlays(self),
            hold_until: if self.edl.hold() > 0.0 {
                self.edl.duration() + self.edl.hold()
            } else {
                0.0
            },
            transition: self.edl.transition(),
            speeds: self.edl.speeds().to_vec(),
            ..PlanOptions::default()
        }
    }

    /// The plans for the three precisions, for the marks and the estimates.
    pub(super) fn refresh_plans(&mut self) {
        let Some(index) = self.index.clone() else {
            return;
        };
        if self.export.plans_for == self.version {
            return;
        }
        let keep = self.edl.kept_ranges();
        let options =
            [Precision::Fast, Precision::Smart, Precision::Exact].map(|p| self.options(p));
        let planned = |i: usize| plan_with_masks(&index, &keep, &options[i], self.edl.masks());
        self.export.plans[0] = Some(planned(0));
        self.export.plans[1] = self.export.smart_ok.then(|| planned(1));
        self.export.plans[2] = self.export.exact_ok.then(|| planned(2));
        self.export.plans_for = self.version;
    }

    /// The plan of `precision`, when it could be made.
    pub(super) fn plan(&self, precision: Precision) -> Option<&ExportPlan> {
        self.export.plans[slot_of(precision)]
            .as_ref()?
            .as_ref()
            .ok()
    }
}

impl App {
    pub(super) fn video_edit_sheet(&mut self, open: bool) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.exporting() {
            // While it runs the sheet only opens (its Stop must stay reachable).
            if open && !e.export.sheet_open {
                e.export.sheet_open = true;
                e.pushed.forget();
                self.video_edit_sync();
            }
            return;
        }
        e.export.sheet_open = open;
        if !open {
            e.export.job = Job::Idle;
        } else {
            // A file may have come or gone since: the name is looked for again.
            e.export.out_name = None;
            // Someone who moves the original after exports starts the next one that way.
            if e.export.move_to.is_none() {
                let s = settings::Settings::load();
                e.export.trash = s.trash_original();
                if s.move_on()
                    && let Some(dir) = s.move_dir().filter(|d| d.is_dir())
                {
                    e.export.move_to = Some(dir);
                }
            }
        }
        e.pushed.forget();
        self.video_edit_sync();
    }

    /// "Save to": the original's folder (0) or the one used last time (1). Choosing another
    /// is [`App::video_edit_browse_folder`].
    pub(super) fn video_edit_set_dest(&mut self, kind: i32) {
        let last = settings::Settings::load().export_dir();
        if let Some(e) = self.front_editor_mut()
            && !e.exporting()
        {
            e.export.dest = match (kind, last) {
                (1, Some(dir)) => Dest::Last(dir),
                _ => Dest::Same,
            };
            e.export.out_name = None;
            e.pushed.forget();
        }
        self.video_edit_sync();
    }

    /// The name field of the sheet: the name the file will get (empty: the proposed one).
    pub(super) fn video_edit_set_out_stem(&mut self, text: &str) {
        if let Some(e) = self.front_editor_mut()
            && !e.exporting()
        {
            let proposed = e
                .export
                .out_name
                .as_ref()
                .filter(|_| e.export.typed.is_none());
            let text = text.trim();
            // Back to what was proposed, or emptied: the proposed name again.
            e.export.typed = (!text.is_empty() && proposed.is_none_or(|p| p.stem != text))
                .then(|| text.to_string());
            e.export.out_name = None;
            e.pushed.forget();
        }
        self.video_edit_sync();
    }

    /// "After exporting, move the original": on (with the folder last used, or one to
    /// choose) or off.
    pub(super) fn video_edit_set_move(&mut self, on: bool) {
        if on && let Some(e) = self.front_editor_mut() {
            e.export.trash = false;
        }
        if !on {
            settings::Settings::change(|s| s.set_move_on(false));
            if let Some(e) = self.front_editor_mut() {
                e.export.move_to = None;
                e.pushed.forget();
            }
            self.video_edit_sync();
            return;
        }
        match settings::Settings::load().move_dir() {
            Some(dir) if dir.is_dir() => {
                settings::Settings::change(|s| s.set_move_on(true));
                if let Some(e) = self.front_editor_mut() {
                    e.export.move_to = Some(dir);
                    e.pushed.forget();
                }
                self.video_edit_sync();
            }
            _ => self.video_edit_browse_folder(1),
        }
    }

    /// The folder dialog for where the export goes (0) or where the original moves (1); the
    /// answer is picked up on a later sync ([`App::pick_up_folder`]).
    pub(super) fn video_edit_browse_folder(&self, what: u8) {
        let slot = self.slot().folder_browsed.clone();
        let (dialog, parent) = crate::dialog::parented(&self.ui(), rfd::AsyncFileDialog::new());
        let future = dialog.pick_folder();
        crate::dialog::raise_when_shown(parent);
        let weak = self.ui.clone();
        crate::spawn::named("vuna-folder-dialog", move || {
            if let Some(dir) = pollster::block_on(future) {
                *slot.locked() = Some((what, dir.path().to_path_buf()));
                crate::app::notify::tick(&weak);
            }
        });
    }

    /// A folder chosen in the dialog of [`App::video_edit_browse_folder`].
    pub(super) fn pick_up_folder(&mut self) {
        let Some((what, dir)) = self.slot().folder_browsed.locked().take() else {
            return;
        };
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.exporting() {
            return;
        }
        if what == 0 {
            e.export.dest = if Some(dir.as_path()) == e.path.parent() {
                Dest::Same
            } else {
                Dest::Chosen(dir)
            };
            e.export.out_name = None;
        } else {
            // 1: the folder of the export sheet; 2: the one chosen in the question itself,
            // which then names the new place.
            settings::Settings::change(|s| {
                s.set_move_dir(&dir);
                s.set_move_on(true);
            });
            if let Some((from, _)) = e.export.move_ask.clone() {
                e.export.move_ask = Some((from.clone(), moved_to(&from, &dir)));
            }
            e.export.trash = false;
            e.export.move_to = Some(dir);
        }
        e.pushed.forget();
    }

    /// "Move" in the question after the export: the original goes to its folder as a rename
    /// does (its edit and takes with it); a move the system refuses leaves it where it was.
    pub(super) fn video_edit_move_yes(&mut self) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let Some((from, _)) = e.export.move_ask.take() else {
            return;
        };
        let open = e.export.open_result.take();
        e.pushed.forget();
        // To the trash instead of a folder.
        if std::mem::take(&mut e.export.trash) {
            self.video_edit_trash(&from, open);
            return;
        }
        let Some(dir) = e.export.move_to.take() else {
            // The folder was cleared while the question showed: nothing moves, the new file opens.
            if let Some(p) = open {
                self.open_export_result(&p);
            }
            return;
        };
        // Worked out again: a file may have come since the question opened.
        let to = moved_to(&from, &dir);
        match self.move_file(&from, &to) {
            Ok(to) => self.say(Note::Moved(
                to.parent()
                    .map(|d| d.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            )),
            Err(err) => {
                let why = self.rename_error_text(&err);
                self.say(Note::NotMoved(why));
            }
        }
        if let Some(p) = open {
            self.open_export_result(&p);
        }
        self.video_edit_sync();
    }

    /// The original goes to the trash after an export: the new file opens first (when that is
    /// wanted), the editor and the tabs that show the original let go of it, and the file goes a
    /// moment later (`trash_due`, when nothing has it open any more). The system's trash keeps it
    /// for "Put back".
    fn video_edit_trash(&mut self, from: &Path, open: Option<PathBuf>) {
        if let Some(p) = open {
            self.open_export_result(&p);
        }
        let holders: Vec<usize> = (0..self.tabs.len())
            .filter(|&i| self.tabs[i].path.as_deref() == Some(from))
            .collect();
        // Closing every tab of the window would close the window, which nobody asked for: the
        // original stays where it is (it can be trashed from its folder).
        if holders.len() >= self.tabs.len() {
            self.say(Note::NotMoved("it is still open in the only tab".into()));
            self.video_edit_sync();
            return;
        }
        self.video_edit_close_now();
        for i in holders.into_iter().rev() {
            self.close_tab_at(i);
        }
        self.slot_mut()
            .trash_later
            .push((Instant::now() + TRASH_AFTER, from.to_path_buf()));
        self.video_edit_sync();
    }

    /// Every sync: the originals waiting to go to the trash, once their tabs are gone.
    pub(super) fn trash_due(&mut self) {
        let now = Instant::now();
        let due: Vec<PathBuf> = {
            let later = &mut self.slot_mut().trash_later;
            let (due, wait): (Vec<_>, Vec<_>) = later.drain(..).partition(|(at, _)| *at <= now);
            *later = wait;
            due.into_iter().map(|(_, p)| p).collect()
        };
        if !due.is_empty() {
            self.trash_in_background(due);
        }
    }

    /// Opens the file an export made in a tab of its own, with a word about it.
    pub(super) fn open_export_result(&mut self, path: &Path) {
        self.open_in_new_tab(path);
        self.say(Note::OpenedResult);
    }

    /// "After exporting, move the original to the trash": on or off (it stands in for the move
    /// to a folder).
    pub(super) fn video_edit_set_trash(&mut self, on: bool) {
        settings::Settings::change(|s| {
            s.set_trash_original(on);
            if !on {
                s.set_trash_original(false);
            }
        });
        if let Some(e) = self.front_editor_mut() {
            e.export.trash = on;
            if on {
                e.export.move_to = None;
            }
            e.pushed.forget();
        }
        self.video_edit_sync();
    }

    /// "Open the new file after exporting" on the sheet.
    pub(super) fn video_edit_set_open_result(&mut self, on: bool) {
        settings::Settings::change(|s| s.set_open_result(on));
        if let Some(e) = self.front_editor_mut() {
            e.pushed.forget();
        }
        self.video_edit_sync();
    }

    /// "Ask before moving" on the sheet and "Don't ask again" in the question: off, the original
    /// moves at once after an export that went well.
    pub(super) fn video_edit_set_move_ask(&mut self, ask: bool) {
        settings::Settings::change(|s| s.set_move_ask(ask));
        if let Some(e) = self.front_editor_mut() {
            e.pushed.forget();
        }
        self.video_edit_sync();
    }

    /// "Keep it here", Esc: nothing moves.
    pub(super) fn video_edit_move_no(&mut self) {
        let mut open = None;
        if let Some(e) = self.front_editor_mut() {
            e.export.move_ask = None;
            e.export.move_to = None;
            e.export.trash = false;
            open = e.export.open_result.take();
            e.pushed.forget();
        }
        if let Some(p) = open {
            self.open_export_result(&p);
        }
        self.video_edit_sync();
    }

    /// The advanced choice of the export sheet: leave the location tags out of the result.
    pub(super) fn video_edit_strip_location(&mut self, on: bool) {
        if let Some(e) = self.front_editor_mut()
            && !e.exporting()
        {
            e.export.strip_location = on;
            e.pushed.forget();
        }
        self.video_edit_sync();
    }

    /// The export sheet's picture quality (0 as it is, 1 high, 2 standard, 3 small) and size (the
    /// height in pixels, 0 as it is); remembered for the next export.
    pub(super) fn video_edit_export_look(&mut self, quality: i32, height: i32) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.exporting() {
            return;
        }
        let (quality, height) = (quality.clamp(0, 3) as u8, height.max(0) as u32);
        e.export.quality = quality;
        e.export.height = height;
        e.export.job = Job::Idle;
        e.pushed.forget();
        super::settings::Settings::change(|s| s.set_export_look(quality, height));
        self.video_edit_sync();
    }

    /// The advanced choice of the export sheet: make the whole video again.
    pub(super) fn video_edit_reencode_all(&mut self, on: bool) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if on != e.export.reencode_all && !e.exporting() {
            e.export.reencode_all = on && e.export.exact_ok;
            e.export.job = Job::Idle;
            // The precision may be Exact already, so nothing else the window is given changes.
            e.pushed.forget();
        }
        self.video_edit_sync();
    }

    pub(super) fn video_edit_export(&mut self) {
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let Some(index) = e.index.clone() else { return };
        if e.exporting() || !e.edl.has_changes() {
            return;
        }
        if e.sound.recording() {
            self.say(Note::ExportWhileRecording);
            return;
        }
        // Each refusal below is a new error text: the window is given it whatever it had.
        e.pushed.forget();
        let tools = match find_tools() {
            Ok(t) => t,
            Err(_) => {
                e.export.job = Job::Failed(ExportError::ToolMissing);
                self.video_edit_sync();
                return;
            }
        };
        // Masks this build cannot draw (made by a newer vuna) would leave what they hide as it
        // is: no export.
        let undrawable = e
            .loaded
            .as_ref()
            .map_or(0, |sc| vuna_videoedit::mask::undrawable(&sc.extra));
        if undrawable > 0 {
            e.export.job = Job::UndrawableMasks(undrawable);
            e.export.sheet_open = true;
            self.video_edit_sync();
            return;
        }
        // A sound file that is gone would stop ffmpeg with its own words: said plainly first.
        if sound::plan_audio(e).is_some()
            && let Some(name) = e.first_missing_clip()
        {
            e.export.job = Job::MissingClip(name);
            e.export.sheet_open = true;
            self.video_edit_sync();
            return;
        }
        e.preview.on = false;
        let keep = e.edl.kept_ranges();
        // The plans of this very version decide how it is made (a stale one could copy with a
        // cut moved, or make the whole video again for nothing).
        e.refresh_plans();
        let options = e.options(e.effective());
        let planned = match plan_with_masks(&index, &keep, &options, e.edl.masks()) {
            Ok(p) => p,
            Err(err) => {
                e.export.job = Job::Failed(ExportError::Plan(err));
                self.video_edit_sync();
                return;
            }
        };
        // The folder must be there and writable, and a typed name a file name: said in the
        // sheet, no export.
        let out = output_name(e);
        if out.problem != 0 {
            e.export.out_name = Some(out);
            e.export.sheet_open = true;
            self.video_edit_sync();
            return;
        }
        let dest_dir = (e.export.dest != Dest::Same).then(|| out.dir.clone());
        if let Some(dir) = &dest_dir {
            settings::Settings::change(|s| s.set_export_dir(dir));
        }
        let request = ExportRequest {
            source: e.path.clone(),
            index,
            plan: planned,
            dest_dir,
            dest_name: e.export.typed.clone(),
            temps: new_ledger(),
        };
        // An eject waits for the export (see `volumes::pending_work`): the guard lives in the
        // waker, which the export's thread keeps until it ends.
        let reading = crate::volumes::read_guard(&request.source);
        let wake = move || {
            let _ = &reading;
            crate::app::notify::tick(&weak);
        };
        let options = vuna_videoedit::ExportOptions {
            strip_location: e.export.strip_location,
            quality: quality_of(e.export.quality),
            max_height: e.export.height,
        };
        match ExportJob::start_with(tools, request, options, wake) {
            Ok(job) => {
                e.export.job = Job::Running(job);
                e.export.for_edits = e.edits;
                e.export.sheet_open = true;
            }
            Err(err) => {
                tracing::warn!("thread vuna-edit-export not started: {err}");
                self.say(Note::ExportFailed);
            }
        }
        self.video_edit_sync();
    }

    pub(super) fn video_edit_cancel(&mut self) {
        if let Some(e) = self.slot().editor.as_ref()
            && let Job::Running(job) = &e.export.job
        {
            job.cancel();
        }
    }

    pub(super) fn video_edit_result(&self) -> Option<PathBuf> {
        match &self.front_editor()?.export.job {
            Job::Done(r) => Some(r.path.clone()),
            _ => None,
        }
    }

    /// Before `closing` goes. When it would stop a running export, the question "stop the
    /// export and close?" opens instead, and `true` says to wait for the answer.
    pub fn video_edit_hold_close(&mut self, closing: Closing) -> bool {
        if !self.slot_mut().hold(closing) {
            // No export runs; an edit that is worth keeping asks about its cuts instead.
            return self.ask_keep(closing);
        }
        let ui = self.ui();
        let st = ui.global::<VideoEditState>();
        if !st.get_stop_confirm_open() {
            // "Keep exporting" has the ring: Enter alone never stops an export.
            st.set_stop_confirm_focus(0);
            st.set_stop_confirm_open(true);
        }
        true
    }

    /// Whether the video of tab `id` is being exported.
    pub fn video_edit_exporting(&self, id: TabId) -> bool {
        self.slot()
            .editor
            .as_ref()
            .is_some_and(|e| e.tab == id && e.exporting())
    }

    /// The window or the app is going: a running export stops now (ffmpeg is killed and its
    /// unfinished file removed) and the editor goes with it.
    pub fn video_edit_stop(&mut self) {
        self.slot_mut().confirm = None;
        self.stash_editor();
    }

    /// "Keep exporting", Esc, or a click beside the question.
    pub(super) fn video_edit_confirm_no(&mut self) {
        self.slot_mut().confirm = None;
        self.ui()
            .global::<VideoEditState>()
            .set_stop_confirm_open(false);
    }

    /// "Stop and close": the export stops, then what waited closes.
    pub(super) fn video_edit_confirm_yes(&mut self) {
        let Some(closing) = self.slot_mut().answer_stop() else {
            return;
        };
        self.video_edit_confirm_no();
        self.video_edit_stop();
        match closing {
            Closing::Tab(id) => self.close_by_id(id),
            // Only a tab, a window or the app can wait for an export to stop.
            Closing::Editor => self.video_edit_close_now(),
            Closing::Window => crate::windows::request_close(self.window),
            // Not from inside this window's callback (see `windows::quit`). The other windows
            // still ask about their own exports and edits: this answer was about this one's.
            Closing::Quit => {
                let _ = slint::invoke_from_event_loop(crate::windows::quit);
            }
        }
    }

    /// While the question is open it has the keyboard, and every key stops here. Left, Right
    /// and Tab move between its two buttons, Enter presses the one with the ring, Esc keeps
    /// exporting.
    pub fn video_edit_confirm_key(&mut self, text: &str) -> bool {
        use slint::platform::Key;
        if self.keep_confirm_key(text) {
            return true;
        }
        // The question before the original moves: Esc and Enter keep it where it is (Move is
        // pressed with the pointer).
        if self
            .front_editor()
            .is_some_and(|e| e.export.move_ask.is_some())
        {
            let is = |k: Key| text == SharedString::from(k).as_str();
            if is(Key::Escape) || is(Key::Return) {
                self.video_edit_move_no();
            }
            return true;
        }
        if self.slot().confirm.is_none() {
            return false;
        }
        let is = |k: Key| text == SharedString::from(k).as_str();
        let ui = self.ui();
        let st = ui.global::<VideoEditState>();
        if is(Key::LeftArrow) || is(Key::RightArrow) || is(Key::Tab) || is(Key::Backtab) {
            st.set_stop_confirm_focus(1 - st.get_stop_confirm_focus());
        } else if is(Key::Return) {
            if st.get_stop_confirm_focus() == 1 {
                self.video_edit_confirm_yes();
            } else {
                self.video_edit_confirm_no();
            }
        } else if is(Key::Escape) {
            self.video_edit_confirm_no();
        }
        true
    }
}

impl Slot {
    /// Whether `closing` stops a running export and must wait for the user's answer. If so, it
    /// is what the question now waits for.
    pub(super) fn hold(&mut self, closing: Closing) -> bool {
        let Some(e) = self.editor.as_ref() else {
            return false;
        };
        if !e.exporting() || matches!(closing, Closing::Tab(id) if id != e.tab) {
            return false;
        }
        // Asked again while open (the system's close, say): the wider closing is kept, and so
        // is the moment the question opened.
        self.confirm = Some(match self.confirm {
            Some((old, at)) if breadth(old) > breadth(closing) => (old, at),
            Some((_, at)) => (closing, at),
            None => (closing, Instant::now()),
        });
        true
    }

    /// "Stop and close" was pressed: what waited, unless the question opened too recently for
    /// the press to count.
    pub(super) fn answer_stop(&mut self) -> Option<Closing> {
        let (closing, opened) = self.confirm?;
        if opened.elapsed() < ARM_AFTER {
            return None;
        }
        self.confirm = None;
        Some(closing)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{editor, remembering};
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use vuna_videoedit::{Progress, Stage, VerifyReport};

    /// A backend whose export waits until it is let go (`finish`) or cancelled, and notes that
    /// it saw the cancel.
    struct Fake {
        finish: Arc<Mutex<Option<Result<ExportResult, ExportError>>>>,
        saw_cancel: Arc<AtomicBool>,
    }

    impl Backend for Fake {
        fn name(&self) -> &str {
            "fake"
        }
        fn probe(&self, _: &Path, _: &CancelFlag) -> Result<MediaIndex, ExportError> {
            Err(ExportError::ToolMissing)
        }
        fn supports(&self, _: Precision, _: &MediaIndex) -> Result<(), String> {
            Ok(())
        }
        fn export(
            &self,
            _: &ExportRequest,
            progress: &mut dyn FnMut(Progress),
            cancel: &CancelFlag,
        ) -> Result<ExportResult, ExportError> {
            progress(Progress {
                stage: Stage::Copy,
                fraction: 0.25,
            });
            loop {
                if cancel.is_cancelled() {
                    self.saw_cancel.store(true, Ordering::Relaxed);
                    return Err(ExportError::Cancelled);
                }
                if let Some(result) = self.finish.locked().take() {
                    return result;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    type Finish = Arc<Mutex<Option<Result<ExportResult, ExportError>>>>;

    /// An editor on tab `tab` with an export running on a fake backend.
    fn exporting(tab: TabId) -> (Editor, Finish, Arc<AtomicBool>) {
        let mut e = editor();
        e.tab = tab;
        let (finish, saw_cancel) = start_fake_export(&mut e);
        (e, finish, saw_cancel)
    }

    /// Starts an export of `e` on a fake backend, as `video_edit_export` would.
    fn start_fake_export(e: &mut Editor) -> (Finish, Arc<AtomicBool>) {
        let finish: Finish = Arc::default();
        let saw_cancel = Arc::new(AtomicBool::new(false));
        let backend = Arc::new(Fake {
            finish: finish.clone(),
            saw_cancel: saw_cancel.clone(),
        });
        let index = Arc::new(MediaIndex::default());
        let request = ExportRequest {
            source: PathBuf::from("/videos/clip.mp4"),
            index,
            plan: plan_of(Precision::Fast, &[]),
            dest_dir: None,
            dest_name: None,
            temps: TempLedger::default(),
        };
        e.export.job = Job::Running(ExportJob::start(backend, request, || {}).unwrap());
        e.export.for_edits = e.edits;
        (finish, saw_cancel)
    }

    fn result() -> ExportResult {
        ExportResult {
            path: PathBuf::from("/videos/clip cut.mp4"),
            bytes: 1,
            elapsed: Duration::ZERO,
            report: VerifyReport::default(),
        }
    }

    /// Polls until the job leaves `Running`.
    fn poll_until_over(e: &mut Editor) {
        let start = Instant::now();
        while !poll_job(e) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "the job did not end"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The sheet holds the only Stop of a running export: a panel opening over it (a volume
    /// slider by hover, a chosen mask) never puts it away.
    #[test]
    fn the_new_files_name_and_folder_are_the_users_and_never_taken() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("trip.mp4");
        std::fs::write(&src, b"v").unwrap();
        // Proposed: a cut's name, the next number when taken.
        let o = out_name(&src, "mov", dir.path(), None);
        assert_eq!(
            (o.stem.as_str(), o.file.as_str(), o.ext.as_str()),
            ("trip_edit", "trip_edit.mp4", "mp4")
        );
        assert_eq!((o.taken, o.problem), (false, 0));
        std::fs::write(dir.path().join("trip_edit.mp4"), b"x").unwrap();
        assert_eq!(
            out_name(&src, "mov", dir.path(), None).file,
            "trip_edit (2).mp4"
        );
        // Typed: as it is, or numbered with a word when taken.
        let o = out_name(&src, "mov", dir.path(), Some(" For Mum "));
        assert_eq!((o.file.as_str(), o.taken), ("For Mum.mp4", false));
        std::fs::write(dir.path().join("For Mum.mp4"), b"x").unwrap();
        let o = out_name(&src, "mov", dir.path(), Some("For Mum"));
        assert_eq!((o.file.as_str(), o.taken), ("For Mum (2).mp4", true));
        // Not a file name, a folder that is not there.
        assert_eq!(out_name(&src, "mov", dir.path(), Some("a/b")).problem, 3);
        assert_eq!(
            out_name(&src, "mov", &dir.path().join("gone"), None).problem,
            1
        );
        // Another folder that cannot be written to is found before the export, and the check
        // leaves nothing there.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let other = dir.path().join("locked");
            std::fs::create_dir(&other).unwrap();
            std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o555)).unwrap();
            let problem = out_name(&src, "mov", &other, None).problem;
            std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(problem, 2);
            assert_eq!(out_name(&src, "mov", &other, None).problem, 0);
            assert_eq!(std::fs::read_dir(&other).unwrap().count(), 0);
        }
    }

    #[test]
    fn the_original_moves_under_a_free_name() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("trip.mp4");
        let to = dir.path().join("done");
        std::fs::create_dir(&to).unwrap();
        assert_eq!(moved_to(&src, &to), to.join("trip.mp4"));
        std::fs::write(to.join("trip.mp4"), b"x").unwrap();
        assert_eq!(moved_to(&src, &to), to.join("trip (2).mp4"));
    }

    #[test]
    fn only_an_export_that_went_well_asks_to_move_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, video) = remembering(dir.path());
        let done = dir.path().join("done");
        std::fs::create_dir(&done).unwrap();
        e.export.move_to = Some(done.clone());
        let (finish, _) = start_fake_export(&mut e);
        *finish.lock().unwrap() = Some(Ok(result()));
        poll_until_over(&mut e);
        assert_eq!(
            e.export.move_ask,
            Some((video.clone(), done.join("clip.mp4")))
        );
        // A failed one does not.
        e.export.move_ask = None;
        let (finish, _) = start_fake_export(&mut e);
        *finish.lock().unwrap() = Some(Err(ExportError::Cancelled));
        poll_until_over(&mut e);
        assert_eq!(e.export.move_ask, None);
        assert!(video.exists(), "nothing moved by itself");
    }

    #[test]
    fn a_running_exports_sheet_stays_when_another_panel_opens() {
        let (mut e, finish, _) = exporting(1);
        e.export.sheet_open = true;
        assert!(e.settle_popovers(false, false).is_empty());
        e.sound.volume = Some(super::super::sound::VolumeOf::Original);
        assert!(e.settle_popovers(false, false).is_empty());
        assert!(e.export.sheet_open, "the sheet stays while the export runs");
        // Over: the next panel closes it as before.
        *finish.locked() = Some(Ok(result()));
        poll_until_over(&mut e);
        e.sound.volume = None;
        e.settle_popovers(false, false);
        e.add_mask(2.0);
        assert!(
            e.settle_popovers(false, false)
                .contains(&super::super::popovers::Popover::Export)
        );
        assert!(!e.export.sheet_open);
    }

    #[test]
    fn a_finished_export_is_picked_up_once() {
        let (mut e, finish, _) = exporting(1);
        assert!(e.exporting());
        assert!(!poll_job(&mut e));
        *finish.locked() = Some(Ok(result()));
        poll_until_over(&mut e);
        assert!(matches!(e.export.job, Job::Done(_)));
        assert!(!e.exporting());
        assert!(e.export.sheet_open);
        assert!(!poll_job(&mut e));
    }

    #[test]
    fn a_failed_or_stopped_export_ends_the_job() {
        let (mut e, finish, _) = exporting(1);
        *finish.locked() = Some(Err(ExportError::NoFreeName(PathBuf::from("/videos"))));
        poll_until_over(&mut e);
        assert!(matches!(
            e.export.job,
            Job::Failed(ExportError::NoFreeName(_))
        ));

        let (mut e, _, saw_cancel) = exporting(1);
        if let Job::Running(job) = &e.export.job {
            job.cancel();
        }
        poll_until_over(&mut e);
        assert!(matches!(e.export.job, Job::Cancelled));
        assert!(saw_cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn dropping_the_editor_stops_its_export() {
        let (e, _, saw_cancel) = exporting(1);
        let load_cancel = e.load_cancel.clone();
        drop(e);
        // The drop waited for the export to stop.
        assert!(saw_cancel.load(Ordering::Relaxed));
        assert!(load_cancel.is_cancelled());
    }

    #[test]
    fn only_closing_what_exports_waits_and_the_widest_closing_is_kept() {
        let mut slot = Slot::default();
        assert!(!slot.hold(Closing::Window));
        slot.editor = Some(editor());
        assert!(!slot.hold(Closing::Window));
        assert!(!slot.hold(Closing::Quit));
        let (e, _, _) = exporting(1);
        slot.editor = Some(e);
        // Another tab closes as usual.
        assert!(!slot.hold(Closing::Tab(2)));
        assert!(slot.confirm.is_none());
        assert!(slot.hold(Closing::Tab(1)));
        assert_eq!(slot.confirm.map(|c| c.0), Some(Closing::Tab(1)));
        // Asked again for more (the window, the app): the widest waits, from when it opened.
        let opened = slot.confirm.unwrap().1;
        assert!(slot.hold(Closing::Quit));
        assert!(slot.hold(Closing::Window));
        assert!(slot.hold(Closing::Tab(1)));
        assert_eq!(slot.confirm, Some((Closing::Quit, opened)));
    }

    #[test]
    fn stop_and_close_counts_only_once_armed() {
        let (e, _, _) = exporting(1);
        let mut slot = Slot {
            editor: Some(e),
            ..Slot::default()
        };
        assert_eq!(slot.answer_stop(), None);
        assert!(slot.hold(Closing::Window));
        // A key held down from before the question opened.
        assert_eq!(slot.answer_stop(), None);
        assert!(slot.confirm.is_some());
        slot.confirm = Some((Closing::Window, Instant::now() - ARM_AFTER));
        assert_eq!(slot.answer_stop(), Some(Closing::Window));
        assert!(slot.confirm.is_none());
    }

    #[test]
    fn findings_are_sentences_with_their_numbers() {
        let rows = problem_rows(&[
            VerifyProblem::DurationOff {
                expected: 62.5,
                actual: 61.25,
            },
            VerifyProblem::AvOffset(-0.5),
            VerifyProblem::NonMonotonic { stream: 0 },
            VerifyProblem::NonMonotonic { stream: 1 },
            VerifyProblem::MissingStream(StreamKind::Data),
        ]);
        let got: Vec<(i32, String, String)> = rows
            .iter()
            .map(|r| (r.kind, r.a.to_string(), r.b.to_string()))
            .collect();
        let s = |a: &str| a.to_string();
        assert_eq!(
            got,
            [
                (0, s("1:01.25"), s("1:02.50")),
                // Sound early: a positive number of its own kind.
                (2, s("0.50"), s("")),
                // Said once for both streams.
                (3, s(""), s("")),
                (9, s(""), s("")),
            ]
        );
        assert_eq!(fine_clock(3723.999), "1:02:03.99");
        assert_eq!(fine_clock(-1.0), "0:00.00");
    }

    #[test]
    fn every_finding_has_a_sentence_in_the_sheet() {
        // The sheet's `problem-text` asks for kinds 0 to 8 by number (9 is its last word),
        // whatever the layout of the file around it.
        let sheet = include_str!("../../../ui/videoedit.slint");
        let start = sheet.find("function problem-text").expect("problem-text");
        let body = &sheet[start..];
        // Its body: from its first brace to the one that closes it (the braces of "{0}" in the
        // texts pair up too).
        let open = body.find('{').expect("a body");
        let mut depth = 0;
        let end = body[open..]
            .char_indices()
            .find(|&(_, c)| {
                depth += match c {
                    '{' => 1,
                    '}' => -1,
                    _ => 0,
                };
                depth == 0
            })
            .map_or(body.len(), |(i, _)| open + i);
        for kind in 0..=8 {
            assert!(
                body[..end].contains(&format!("p.kind == {kind}")),
                "kind {kind}"
            );
        }
    }

    #[test]
    fn cut_points_are_listed_in_the_sheet() {
        assert_eq!(cut_points_text(&[]), "");
        assert_eq!(cut_points_text(&[7.0, 73.0]), "0:07, 1:13");
        let many: Vec<f64> = (1..=9).map(f64::from).collect();
        assert_eq!(
            cut_points_text(&many),
            "0:01, 0:02, 0:03, 0:04, 0:05, 0:06, +3"
        );
    }

    /// A kept part as asked for and where it lands.
    type Kept = ((f64, f64), (f64, f64));

    /// A plan of `precision` keeping `kept`: (asked for, where it lands).
    fn plan_of(precision: Precision, kept: &[Kept]) -> ExportPlan {
        ExportPlan {
            precision,
            kept: kept
                .iter()
                .map(|&(requested, effective)| vuna_videoedit::plan::KeptPlan {
                    speed: 1.0,
                    requested,
                    effective,
                    out_start: 0.0,
                })
                .collect(),
            streams: Vec::new(),
            video_pieces: Vec::new(),
            audio_streams: Vec::new(),
            chapters: Vec::new(),
            duration: 1.0,
            estimated_bytes: 1,
            seek_to: None,
            warnings: Vec::new(),
            identity: false,
            audio_mix: None,
            masks: Vec::new(),
            overlays: Vec::new(),
            joins: Vec::new(),
            audio_only: false,
        }
    }

    #[test]
    fn the_export_is_made_the_best_way_without_asking_and_cuts_stay_where_they_are() {
        let mut e = editor();
        // Nothing is known yet and nothing can be made again: a copy is all there is.
        assert_eq!(e.effective(), Precision::Fast);
        // A copy that lands where the cuts are (on keyframes, or only the sound changed): copy.
        e.export.plans[0] = Some(Ok(plan_of(Precision::Fast, &[((0.0, 20.0), (0.0, 20.0))])));
        e.export.plans_for = e.version;
        e.export.exact_ok = true;
        e.export.smart_ok = true;
        e.export.plans[1] = Some(Ok(plan_of(Precision::Smart, &[((0.0, 20.0), (0.0, 20.0))])));
        assert!(e.copy_is_exact());
        assert_eq!(e.effective(), Precision::Fast);
        // A cut a copy would move: only the moments around it are made again.
        e.export.plans[0] = Some(Ok(plan_of(Precision::Fast, &[((0.0, 20.0), (0.0, 21.5))])));
        e.export.plans_for = e.version;
        assert!(!e.copy_is_exact());
        assert_eq!(e.effective(), Precision::Smart);
        // A video that cannot be made again in pieces: made again whole, never moved cuts.
        e.export.smart_ok = false;
        assert_eq!(e.effective(), Precision::Exact);
        // Only an ffmpeg that cannot make the picture at all copies with the cuts moved.
        e.export.exact_ok = false;
        assert_eq!(e.effective(), Precision::Fast);
        // A mask needs making again even where the copy would be exact.
        e.export.exact_ok = true;
        e.export.smart_ok = true;
        e.export.plans[0] = Some(Ok(plan_of(Precision::Fast, &[((0.0, 20.0), (0.0, 20.0))])));
        e.export.plans_for = e.version;
        e.add_mask(2.0);
        assert!(!e.copy_is_exact());
        assert_eq!(e.effective(), Precision::Smart);
        // The advanced option: everything made again.
        e.export.reencode_all = true;
        assert_eq!(e.effective(), Precision::Exact);
    }

    #[test]
    fn the_sheet_says_in_plain_words_why_a_video_is_made_again_whole() {
        let info = |codec: &str| vuna_videoedit::StreamInfo {
            codec: codec.into(),
            ..Default::default()
        };
        assert_eq!(reencode_reason(&info("h264"), None), 0);
        assert_eq!(reencode_reason(&info("hevc"), Some("the video is hevc")), 1);
        let mut i = info("h264");
        i.field_order = Some("tt".into());
        assert_eq!(reencode_reason(&i, Some("interlaced")), 2);
        let mut i = info("h264");
        i.mirrored = true;
        assert_eq!(reencode_reason(&i, Some("mirrored")), 4);
        assert_eq!(
            reencode_reason(&info("h264"), Some("this ffmpeg has no libx264 encoder")),
            6
        );
        assert_eq!(reencode_reason(&info("h264"), Some("needs 8 bit 4:2:0")), 5);
    }

    #[test]
    fn an_edit_changed_while_it_exports_stays_one_being_worked_on() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, video) = remembering(dir.path());
        e.edl.split(20.0);
        e.edl.set_kept(1, false);
        e.changed();
        // Left alone while it runs: the export is the edit's.
        let (finish, _) = start_fake_export(&mut e);
        *finish.locked() = Some(Ok(result()));
        poll_until_over(&mut e);
        assert_eq!(e.state, EditState::Exported);

        // Changed while it runs: the file made does not have the change, so the edit is not
        // marked exported (and closing it still asks).
        let (finish, _) = start_fake_export(&mut e);
        e.edl.split(40.0);
        e.changed();
        *finish.locked() = Some(Ok(result()));
        poll_until_over(&mut e);
        assert!(matches!(e.export.job, Job::Done(_)));
        assert_eq!(e.state, EditState::Editing);
        assert!(e.unsettled());
        drop(e);
        assert_eq!(
            sidecar::read(&video).unwrap().unwrap().state,
            EditState::Editing
        );
    }
}
