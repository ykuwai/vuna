//! What the machine can spare. A fast desktop gets every cache and thread the app was designed
//! with; a small one (little memory, two cores) gets fewer, so a folder of a hundred thousand
//! files does not fill its memory or starve the window of CPU. Everything that decides is a pure
//! function of the numbers, tested without a machine; the readers at the bottom give it the real
//! ones and fall back to a conservative guess when the system will not say.

use std::time::Duration;

/// Memory of the machine, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub total: u64,
    /// What a program can still take without the system swapping.
    pub available: u64,
}

const MB: u64 = 1 << 20;
const GB: u64 = 1 << 30;

/// The memory the full-size caches were designed for: with this much total and this much free,
/// nothing is scaled down.
const FULL_TOTAL: u64 = 8 * GB;
const FULL_AVAILABLE: u64 = 3 * GB;
/// What the scale never goes below, so a cache is still a cache.
const MIN_SCALE: f64 = 0.1;
/// Assumed when the system does not say: a modest machine, so the guess errs on the small side.
const FALLBACK: Memory = Memory {
    total: 4 * GB,
    available: 2 * GB,
};

/// How much of the full-size caches this machine gets, from 0.1 to 1. 1 for a machine with at
/// least 8 GB in all and 3 GB free; less in proportion to whichever of the two is short.
pub fn scale(memory: Memory) -> f64 {
    let by_total = memory.total as f64 / FULL_TOTAL as f64;
    let by_free = memory.available as f64 / FULL_AVAILABLE as f64;
    by_total.min(by_free).clamp(MIN_SCALE, 1.0)
}

/// `full` scaled for this machine, never below `floor` (and never above `full`).
pub fn scaled(memory: Memory, full: usize, floor: usize) -> usize {
    let n = (full as f64 * scale(memory)).round() as usize;
    n.max(floor.min(full)).min(full)
}

/// How many threads to run for a kind of background work that is designed for `wanted` of
/// them. One core is left to the window, and a machine that is short of memory runs one: more
/// threads are more pictures held half-made at the same time. Always at least 1.
pub fn workers(cores: usize, memory: Memory, wanted: usize) -> usize {
    let by_cores = cores.saturating_sub(1).max(1);
    let by_memory = if memory.available < GB { 1 } else { wanted };
    wanted.min(by_cores).min(by_memory).max(1)
}

/// The time a search of a folder's subtree may take, given what it is at best (`base`) and how
/// long the first folder read took. Reads under 20 ms (cold caches included) are a normal disk and keep the whole `base`;
/// a slow one (a network share, an old disk, a busy machine) gets a share, down to an eighth,
/// because the search would only find the same few answers at a great cost. Never below 150 ms
/// (or `base` itself when that is less).
pub fn census_time(base: Duration, first_read: Duration) -> Duration {
    const NORMAL: Duration = Duration::from_millis(20);
    const FLOOR: Duration = Duration::from_millis(150);
    if first_read <= NORMAL {
        return base;
    }
    let slowness = (first_read.as_secs_f64() / NORMAL.as_secs_f64()).clamp(1.0, 8.0);
    base.div_f64(slowness).max(FLOOR.min(base))
}

/// How many cores the app may use.
pub fn cores() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get())
}

/// The memory now, as the system says it, or a modest guess. Read at most every 20 seconds
/// (reading is cheap on Linux and Windows but a program on macOS).
pub fn memory() -> Memory {
    // Tests see a roomy machine whatever they run on, so their numbers do not depend on it.
    #[cfg(test)]
    return Memory {
        total: 16 * GB,
        available: 12 * GB,
    };
    #[cfg(not(test))]
    cached_memory()
}

#[cfg(not(test))]
fn cached_memory() -> Memory {
    use std::sync::Mutex;
    use std::time::Instant;
    static LAST: Mutex<Option<(Instant, Memory)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, memory)) = *last
        && at.elapsed() < Duration::from_secs(20)
    {
        return memory;
    }
    let now = read().unwrap_or(FALLBACK);
    *last = Some((Instant::now(), now));
    now
}

/// `full` scaled for the machine this runs on (see [`scaled`]).
pub fn scaled_here(full: usize, floor: usize) -> usize {
    scaled(memory(), full, floor)
}

/// Worker threads for work designed for `wanted` of them on this machine (see [`workers`]).
pub fn workers_here(wanted: usize) -> usize {
    workers(cores(), memory(), wanted)
}

/// The megabytes in `mb`, for the readable constants of the callers.
pub const fn mb(mb: usize) -> usize {
    mb * MB as usize
}

#[cfg(target_os = "linux")]
fn read() -> Option<Memory> {
    parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

/// `MemTotal` and `MemAvailable` (kB) of a `/proc/meminfo`. Without `MemAvailable` (very old
/// kernels) the free and cached memory stand in for it.
#[cfg(any(target_os = "linux", test))]
fn parse_meminfo(text: &str) -> Option<Memory> {
    let field = |name: &str| -> Option<u64> {
        let line = text.lines().find(|l| l.starts_with(name))?;
        line.split_whitespace()
            .nth(1)?
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    };
    let total = field("MemTotal:")?;
    let available = field("MemAvailable:")
        .or_else(|| Some(field("MemFree:")? + field("Cached:").unwrap_or(0)))?;
    (total > 0).then_some(Memory {
        total,
        available: available.min(total),
    })
}

#[cfg(target_os = "macos")]
fn read() -> Option<Memory> {
    let run = |program: &str, args: &[&str]| {
        let out = std::process::Command::new(program)
            .args(args)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let total: u64 = run("sysctl", &["-n", "hw.memsize"])?.trim().parse().ok()?;
    let available = run("vm_stat", &[])
        .and_then(|text| parse_vm_stat(&text))
        .unwrap_or(total / 2);
    Some(Memory {
        total,
        available: available.min(total),
    })
}

/// Free, inactive, speculative and purgeable pages of a `vm_stat`, in bytes: what macOS gives
/// back to a program that asks.
#[cfg(any(target_os = "macos", test))]
fn parse_vm_stat(text: &str) -> Option<u64> {
    let page: u64 = text
        .lines()
        .next()?
        .split("page size of")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let pages = |name: &str| -> u64 {
        text.lines()
            .find(|l| l.starts_with(name))
            .and_then(|l| l.split(':').nth(1))
            .and_then(|v| v.trim().trim_end_matches('.').parse().ok())
            .unwrap_or(0)
    };
    let n = pages("Pages free")
        + pages("Pages inactive")
        + pages("Pages speculative")
        + pages("Pages purgeable");
    (n > 0).then_some(n * page)
}

#[cfg(windows)]
fn read() -> Option<Memory> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: a zeroed MEMORYSTATUSEX with its length set is what the call asks for.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `status` is valid for writes and has its length set.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    (ok != 0 && status.ullTotalPhys > 0).then_some(Memory {
        total: status.ullTotalPhys,
        available: status.ullAvailPhys.min(status.ullTotalPhys),
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn read() -> Option<Memory> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gb(total: u64, available_mb: u64) -> Memory {
        Memory {
            total: total * GB,
            available: available_mb * MB,
        }
    }

    #[test]
    fn a_roomy_machine_gets_everything() {
        assert_eq!(scale(gb(16, 9000)), 1.0);
        assert_eq!(scale(gb(8, 3072)), 1.0);
        assert_eq!(scaled(gb(32, 20000), 256, 32), 256);
        assert_eq!(scaled(gb(32, 20000), 400 << 20, 48 << 20), 400 << 20);
    }

    #[test]
    fn a_small_machine_gets_a_share_and_never_less_than_the_floor() {
        // 2 GB in all with 800 MB free: a quarter, set by the total (the free part says 26%).
        assert!((scale(gb(2, 800)) - 0.25).abs() < 1e-9);
        assert_eq!(scaled(gb(2, 800), 256, 32), 64);
        // Plenty in all, but nearly all of it taken: the free part decides.
        assert_eq!(scaled(gb(16, 300), 256, 32), 32);
        // Nothing free at all still keeps the floor, and the floor never exceeds the full size.
        assert_eq!(scaled(gb(1, 0), 256, 32), 32);
        assert_eq!(scaled(gb(1, 0), 20, 32), 20);
    }

    #[test]
    fn the_scale_only_goes_down_as_memory_does() {
        let mut last = usize::MAX;
        for free in [6000, 3000, 2000, 1000, 500, 100, 0] {
            let n = scaled(gb(8, free), 400, 40);
            assert!(n <= last, "{free}: {n} after {last}");
            last = n;
        }
    }

    #[test]
    fn workers_leave_a_core_and_follow_the_memory() {
        let roomy = gb(16, 9000);
        assert_eq!(workers(1, roomy, 2), 1);
        assert_eq!(workers(2, roomy, 2), 1);
        assert_eq!(workers(3, roomy, 2), 2);
        assert_eq!(workers(16, roomy, 2), 2);
        assert_eq!(workers(16, roomy, 3), 3);
        assert_eq!(workers(4, roomy, 3), 3);
        assert_eq!(workers(0, roomy, 2), 1);
        // Short of memory: one, however many cores.
        assert_eq!(workers(16, gb(8, 500), 3), 1);
        // A wish for none is still one.
        assert_eq!(workers(8, roomy, 0), 1);
    }

    #[test]
    fn the_census_keeps_its_time_on_a_normal_disk_and_shrinks_on_a_slow_one() {
        let base = Duration::from_millis(1500);
        let ms = Duration::from_millis;
        assert_eq!(census_time(base, ms(0)), base);
        assert_eq!(census_time(base, ms(20)), base);
        assert_eq!(census_time(base, ms(40)), ms(750));
        assert_eq!(census_time(base, ms(80)), ms(375));
        // At the slowest it is an eighth, and that is still above the floor here.
        assert_eq!(census_time(base, Duration::from_secs(2)), base.div_f64(8.0));
        // The floor holds for a small base, and a base below it is left alone.
        assert_eq!(census_time(ms(400), ms(1000)), ms(150));
        assert_eq!(census_time(ms(100), ms(1000)), ms(100));
        let mut last = base;
        for slow in [25, 40, 60, 120, 300] {
            let t = census_time(base, ms(slow));
            assert!(t <= last);
            last = t;
        }
    }

    #[test]
    fn meminfo_is_read_in_bytes_with_a_fallback_for_old_kernels() {
        let new = "MemTotal:       16384000 kB\nMemFree:          100000 kB\nMemAvailable:    8000000 kB\n";
        assert_eq!(
            parse_meminfo(new),
            Some(Memory {
                total: 16_384_000 * 1024,
                available: 8_000_000 * 1024
            })
        );
        let old = "MemTotal: 2000000 kB\nMemFree: 300000 kB\nCached: 500000 kB\n";
        assert_eq!(parse_meminfo(old).unwrap().available, 800_000 * 1024);
        assert_eq!(parse_meminfo("nonsense"), None);
        // More available than total is nonsense that is clamped.
        let odd = "MemTotal: 1000 kB\nMemAvailable: 5000 kB\n";
        assert_eq!(parse_meminfo(odd).unwrap().available, 1000 * 1024);
    }

    #[test]
    fn vm_stat_pages_become_bytes() {
        let text = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
            Pages free:                               1000.\n\
            Pages active:                             5000.\n\
            Pages inactive:                           2000.\n\
            Pages speculative:                         500.\n\
            Pages purgeable:                           100.\n";
        assert_eq!(parse_vm_stat(text), Some(3600 * 16384));
        assert_eq!(parse_vm_stat("garbage"), None);
    }

    #[test]
    fn this_machine_answers_something_sensible() {
        let m = read().unwrap_or(FALLBACK);
        assert!(m.total > 0 && m.available <= m.total);
        assert_eq!(scale(memory()), 1.0);
        assert!(cores() >= 1);
        assert!(workers_here(2) >= 1);
    }
}
