//! glibc malloc tuning: memory freed by closed players goes back to the system.

/// Caps glibc's malloc arenas at 4 (unless `MALLOC_ARENA_MAX` says otherwise); call first thing
/// in `main`. By default every thread that allocates may get an arena of its own, up to 8 per
/// core, and mpv starts dozens of threads per player: memory freed when players close stayed
/// scattered over those arenas. Waking and putting tabs to sleep over and over (with seek-bar
/// thumbnails) grew to 3.7 GB that way; with 4 arenas it stayed at 2.2 GB (with all tabs
/// awake, as before this: 2.9 GB).
pub fn limit_malloc_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
        unsafe extern "C" {
            fn mallopt(param: std::ffi::c_int, value: std::ffi::c_int) -> std::ffi::c_int;
        }
        const M_ARENA_MAX: std::ffi::c_int = -8;
        // SAFETY: plain glibc call, made before any other thread exists.
        unsafe {
            mallopt(M_ARENA_MAX, 4);
        }
    }
}

/// Hands memory freed by a closed player back to the system. mpv decodes on many threads, and
/// glibc keeps what they freed in per-thread arenas: without this, putting tabs to sleep and
/// waking them again grew the process by ~30 MB each time (a 6-tab round of Ctrl+Tab went
/// from 1.5 to 2.4 GB) instead of saving memory.
pub(super) fn return_freed_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: glibc's malloc_trim only releases free memory; any thread may call it.
        unsafe {
            malloc_trim(0);
        }
    }
}
