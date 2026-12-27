//! What the installer asks of Windows.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE, LPARAM, RECT};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SPI_GETWORKAREA,
    SystemParametersInfoW, WM_CLOSE,
};

use crate::state;

/// The Setup.exe that Velopack made. Empty in a build without one (see build.rs).
static PAYLOAD: &[u8] = include_bytes!(env!("VUNA_SETUP_PAYLOAD_FILE"));

/// Velopack's Setup in a folder of its own, which goes away with it.
pub struct Payload {
    folder: tempfile::TempDir,
}

impl Payload {
    pub fn unpack() -> io::Result<Self> {
        if PAYLOAD.is_empty() {
            return Err(io::Error::other("this build has no package inside"));
        }
        let folder = tempfile::Builder::new().prefix("vuna-setup-").tempdir()?;
        std::fs::write(folder.path().join("vuna-win-Setup.exe"), PAYLOAD)?;
        Ok(Self { folder })
    }

    pub fn start(&self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> io::Result<Child> {
        Command::new(self.folder.path().join("vuna-win-Setup.exe"))
            .args(args)
            .spawn()
    }
}

/// Runs Velopack's Setup with these arguments and returns its exit code.
pub fn run_payload(args: &[OsString]) -> io::Result<i32> {
    // Velopack's Setup works from its own folder: a path given from here has to be whole.
    let here = std::env::current_dir()?;
    let mut whole = Vec::with_capacity(args.len());
    let mut path_next = false;
    for arg in args {
        whole.push(if path_next {
            here.join(arg).into_os_string()
        } else {
            arg.clone()
        });
        path_next = ["--log", "-l", "--installto", "-t"]
            .iter()
            .any(|a| arg == a);
    }
    let payload = Payload::unpack()?;
    let status = payload.start(whole)?.wait()?;
    Ok(status.code().unwrap_or(1))
}

/// Where vuna is installed: Velopack's place for it, for this user alone.
pub fn root() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|local| Path::new(&local).join("vuna"))
}

/// Whether there is anything in the folder.
pub fn occupied(root: &Path) -> bool {
    std::fs::read_dir(root).is_ok_and(|mut entries| entries.next().is_some())
}

/// The version of the vuna in the folder.
pub fn installed_version(root: &Path) -> Option<String> {
    let manifest = std::fs::read_to_string(root.join("current").join("sq.version")).ok()?;
    state::version_in(&manifest)
}

/// Opens the installed vuna.
pub fn open_vuna(root: &Path) -> io::Result<()> {
    Command::new(root.join("vuna.exe"))
        .current_dir(root)
        .spawn()
        .map(drop)
}

/// Has the desktop and the taskbar read their icons anew. While Velopack replaces the files there
/// is no vuna.exe, and a shortcut drawn in that moment keeps the blank page of a missing program.
pub fn refresh_icons() {
    // SAFETY: this event takes no items.
    unsafe {
        SHChangeNotify(
            SHCNE_ASSOCCHANGED as i32,
            SHCNF_IDLIST,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
}

/// Shows a file in the program for its kind.
pub fn show_file(path: &Path) {
    let _ = Command::new("notepad.exe").arg(path).spawn();
}

/// The processes whose program is in this folder.
pub fn running_in(root: &Path) -> Vec<u32> {
    let root = lower(root.as_os_str());
    let mut found = Vec::new();
    // SAFETY: the structures are of the sizes they say, and every handle is closed.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return found;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            let id = entry.th32ProcessID;
            if program_of(id)
                .is_some_and(|p| lower(p.as_os_str()).starts_with(&format!("{root}\\")))
            {
                found.push(id);
            }
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    found
}

fn lower(path: &OsStr) -> String {
    path.to_string_lossy().to_lowercase()
}

fn program_of(id: u32) -> Option<PathBuf> {
    // SAFETY: the buffer is as long as `length` says, and the handle is closed.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        if process.is_null() {
            return None;
        }
        let mut path = [0u16; 1024];
        let mut length = path.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length);
        CloseHandle(process);
        (ok != 0).then(|| OsString::from_wide(&path[..length as usize]).into())
    }
}

/// Asks the windows of these processes to close, as their X does, and waits a little for them.
/// What is still there afterwards, Velopack's Setup ends.
pub fn close(root: &Path) {
    unsafe extern "system" fn each(window: HWND, ids: LPARAM) -> i32 {
        // SAFETY: `ids` is the vector below, which outlives the call of EnumWindows.
        unsafe {
            let ids = &*(ids as *const Vec<u32>);
            let mut id = 0;
            GetWindowThreadProcessId(window, &mut id);
            if ids.contains(&id) && IsWindowVisible(window) != 0 {
                PostMessageW(window, WM_CLOSE, 0, 0);
            }
        }
        1
    }
    let ids = running_in(root);
    // SAFETY: `each` reads `ids` only during the call.
    unsafe { EnumWindows(Some(each), &raw const ids as LPARAM) };
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(6) && !running_in(root).is_empty() {
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// Where a window of this size (logical pixels, without its title bar) is in the middle of the
/// screen, in physical pixels.
pub fn centered(width: f64, height: f64) -> Option<(i32, i32)> {
    let mut area = RECT::default();
    // SAFETY: SPI_GETWORKAREA fills in one RECT.
    let (known, dpi) = unsafe {
        let known = SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0);
        (known != 0, GetDpiForSystem())
    };
    let scale = f64::from(dpi) / 96.0;
    let title_bar = 32.0;
    let middle =
        |from: i32, to: i32, size: f64| from + (f64::from(to - from) - size * scale) as i32 / 2;
    known.then(|| {
        (
            middle(area.left, area.right, width),
            middle(area.top, area.bottom, height + title_bar),
        )
    })
}

/// Whether the system's apps are dark.
pub fn dark() -> bool {
    let wide = |s: &str| OsStr::new(s).encode_wide().chain([0]).collect::<Vec<u16>>();
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide("AppsUseLightTheme");
    let mut light = 1u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: both names end with a zero, and the value is as large as `size` says.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut light).cast(),
            &mut size,
        )
    };
    result == 0 && light == 0
}
