//! The scan's mpv instance: loads the file, hands out the rendered frames one by one and stops
//! cleanly.

use super::analysis::{read_stamp, time_stamp_filter};
use super::*;

/// The silent mpv core and its software renderer, plus what the scan knows about the file.
pub(super) struct Engine {
    pub(super) core: SwCore<()>,
    /// Frames whose timestamp could not be read (should stay 0).
    unstamped: usize,
    /// Duration of the file in seconds, once mpv answered.
    pub(super) duration: Option<f64>,
    /// `loadfile` was sent.
    load_requested: bool,
    /// The file ended (END_FILE was seen).
    ended: bool,
}

impl Drop for Engine {
    fn drop(&mut self) {
        if self.unstamped > 0 {
            warn!(
                "scene detection: {} frames without a readable timestamp",
                self.unstamped
            );
        }
        self.quiesce();
    }
}

impl Engine {
    pub(super) fn new(shared: Arc<Shared>, mode: Mode) -> Result<Self, Exit> {
        // Measured on 1080p/4K H.264: with keyframes only, more decoder threads only add
        // latency (one thread is fastest); decoding all P-frames profits from a few.
        let (skip_frames, threads) = match mode {
            Mode::Keyframes => ("nonkey", "1"),
            // `nonref` and not `bidir`: skipping B-frames that other frames refer to makes the
            // decoded pictures drift from the real ones until the next keyframe, which shows
            // up as a cut at every keyframe.
            Mode::Dense => ("nonref", "4"),
        };
        let filter = time_stamp_filter();
        let mpv = Mpv::with_initializer(|init| {
            // Required: without these the instance would play sound, show a window or not
            // deliver the frames the detector expects.
            for (name, value) in [
                ("vo", "libmpv"),
                ("vf", filter.as_str()),
                ("vd-lavc-skipframe", skip_frames),
                ("aid", "no"),
                ("sid", "no"),
                ("keep-open", "no"),
                ("untimed", "yes"),
                // Rotation would move the timestamp rows; orientation does not matter here.
                ("video-rotate", "no"),
                ("framedrop", "no"),
                ("config", "no"),
                ("terminal", "no"),
            ] {
                init.set_option(name, value.to_owned())?;
            }
            // Speed and isolation tweaks; some depend on how libmpv was built, so failures are
            // only logged.
            for (name, value) in [
                ("audio", "no"),
                ("ao", "null"),
                ("audio-display", "no"),
                ("sub-auto", "no"),
                ("audio-file-auto", "no"),
                ("hwdec", "no"),
                ("vd-lavc-threads", threads),
                ("vd-lavc-skiploopfilter", "all"),
                ("vd-lavc-fast", "yes"),
                ("sw-fast", "yes"),
                ("cache", "no"),
                ("ytdl", "no"),
                ("load-scripts", "no"),
                ("load-stats-overlay", "no"),
                ("load-osd-console", "no"),
                ("load-auto-profiles", "no"),
                ("osc", "no"),
                ("osd-level", "0"),
                ("input-default-bindings", "no"),
                ("input-vo-keyboard", "no"),
                // macOS: no media keys or Now Playing, which would ask for the Music library.
                ("input-media-keys", "no"),
                ("msg-level", "all=error"),
            ] {
                if let Err(e) = init.set_option(name, value.to_owned()) {
                    debug!("scene detection: option {name}={value} not supported: {e}");
                }
            }
            Ok(())
        })
        .map_err(|e| Exit::Failed(format!("cannot create mpv instance: {e}")))?;

        let core = SwCore::new(mpv, shared, THUMB_W as u32, FULL_H as u32).map_err(Exit::Failed)?;
        debug_assert_eq!(core.stride(), STRIDE);
        Ok(Self {
            core,
            unstamped: 0,
            duration: None,
            load_requested: false,
            ended: false,
        })
    }

    /// Loads the file and waits until it is open. Files without video simply end without frames.
    ///
    /// Everything after `loadfile` talks to mpv asynchronously: right after loading, the core
    /// waits until its first frame has been rendered, so a synchronous property read here would
    /// stall until the VO gives up on us (200 ms).
    pub(super) fn open(&mut self, path: &str) -> Result<(), Exit> {
        self.open_range(path, None)
    }

    /// Like [`Self::open`], but playing only `range` (seconds): the file starts at the keyframe
    /// at or before its start and ends at its end.
    pub(super) fn open_range(&mut self, path: &str, range: Option<(f64, f64)>) -> Result<(), Exit> {
        if let Some((start, end)) = range {
            for (name, value) in [
                ("hr-seek", "no".to_owned()),
                ("start", format!("{start:.3}")),
                ("end", format!("{end:.3}")),
            ] {
                self.core
                    .mpv
                    .set_property(name, value.as_str())
                    .map_err(|e| Exit::Failed(format!("{name}: {e}")))?;
            }
        }
        self.core
            .mpv
            .command("loadfile", &[path])
            .map_err(|e| Exit::Failed(format!("loadfile: {e}")))?;
        self.load_requested = true;
        let deadline = Instant::now() + STALL_TIMEOUT;
        loop {
            self.core.clear_wakeups();
            while let Some(event) = self.next_event() {
                match event? {
                    MpvEvent::FileLoaded => {
                        // SAFETY: valid handle and a NUL-terminated name; the reply arrives as
                        // an event and is handled in `next_event`.
                        unsafe {
                            sys::mpv_get_property_async(
                                self.core.mpv.ctx.as_ptr(),
                                DURATION_REPLY,
                                c"duration".as_ptr(),
                                sys::mpv_format_MPV_FORMAT_DOUBLE,
                            )
                        };
                        return Ok(());
                    }
                    MpvEvent::EndFile => {
                        return Err(Exit::Failed("mpv could not open the file".into()));
                    }
                    MpvEvent::Other => {}
                }
            }
            // Keep the VO from waiting on a frame nobody renders.
            self.poll_frame()?;
            if Instant::now() >= deadline {
                return Err(Exit::Failed("timed out opening the file".into()));
            }
            self.core.sleep(Some(deadline), |_| false)?;
        }
    }

    /// Renders the next decoded frame, or returns `None` at the end of the file.
    pub(super) fn next_frame(&mut self) -> Result<Option<Frame>, Exit> {
        let deadline = Instant::now() + STALL_TIMEOUT;
        loop {
            self.core.clear_wakeups();
            while let Some(event) = self.next_event() {
                if let MpvEvent::EndFile = event? {
                    return Ok(None);
                }
            }
            if self.poll_frame()? {
                let image = self.core.image();
                let time = match read_stamp(image, STRIDE) {
                    Some(time) => time,
                    None => {
                        // Should not happen; `time-pos` is at most one frame off.
                        self.unstamped += 1;
                        self.core
                            .mpv
                            .get_property::<f64>("time-pos")
                            .map_err(|e| Exit::Failed(format!("time-pos: {e}")))?
                    }
                };
                return Ok(Some(Frame::from_rgb0(time, image, STRIDE)));
            }
            if Instant::now() >= deadline {
                return Err(Exit::Failed("mpv stalled".into()));
            }
            self.core.sleep(Some(deadline), |_| false)?;
        }
    }

    /// Stops playback without leaving the VO waiting for a render.
    ///
    /// While a frame (or a redraw) is pending, mpv's VO thread waits up to 200 ms for it to be
    /// rendered, and both destroying the VO (which an idle player does after the file ended) and
    /// freeing the render context wait for the VO thread. So unload the file (asynchronously: the
    /// core itself may be waiting for a render) and keep rendering until the core, asked after
    /// the stop, reports that no VO exists.
    fn quiesce(&mut self) {
        if !self.load_requested {
            return;
        }
        if !self.ended {
            let mut args = [c"stop".as_ptr(), ptr::null()];
            // SAFETY: valid handle; a NULL-terminated array of C strings that mpv copies.
            unsafe {
                sys::mpv_command_async(self.core.mpv.ctx.as_ptr(), STOP_REPLY, args.as_mut_ptr())
            };
        }
        let mut stopped = self.ended;
        let mut asked = false;
        let started = Instant::now();
        while started.elapsed() < QUIESCE_MAX {
            if self.core.frame_ready() {
                let _ = self.core.render();
            }
            if stopped && !asked {
                // SAFETY: valid handle and a NUL-terminated name; the reply arrives as an event.
                unsafe {
                    sys::mpv_get_property_async(
                        self.core.mpv.ctx.as_ptr(),
                        VO_REPLY,
                        c"vo-configured".as_ptr(),
                        sys::mpv_format_MPV_FORMAT_FLAG,
                    )
                };
                asked = true;
            }
            while let Some(event) = self.core.mpv.wait_event(0.0) {
                match event {
                    Ok(Event::EndFile(_) | Event::CommandReply(STOP_REPLY)) | Err(_) => {
                        stopped = true;
                    }
                    Ok(Event::GetPropertyReply {
                        reply_userdata: VO_REPLY,
                        result,
                        ..
                    }) => {
                        if matches!(result, PropertyData::Flag(false)) {
                            return;
                        }
                        asked = false;
                    }
                    Ok(_) => {}
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        debug!("scene detection: mpv did not release the VO in time");
    }

    /// Renders a pending frame. Returns true if it was a new video frame (not a redraw).
    fn poll_frame(&mut self) -> Result<bool, Exit> {
        if !self.core.frame_ready() {
            return Ok(false);
        }
        let flags = self.core.next_frame_info().map_or(0, |info| info.flags);
        let present =
            u64::from(sys::mpv_render_frame_info_flag_MPV_RENDER_FRAME_INFO_PRESENT) & flags;
        let redraw =
            u64::from(sys::mpv_render_frame_info_flag_MPV_RENDER_FRAME_INFO_REDRAW) & flags;
        // Render in any case: the VO waits for it before it takes the next frame.
        self.core.render()?;
        Ok(present != 0 && redraw == 0)
    }

    /// Takes one event from mpv's queue without blocking. Also reports a pending shutdown, so
    /// busy loops that never sleep still stop promptly.
    fn next_event(&mut self) -> Option<Result<MpvEvent, Exit>> {
        if self.core.shutdown_requested() {
            return Some(Err(Exit::Shutdown));
        }
        Some(match self.core.mpv.wait_event(0.0)? {
            Ok(Event::FileLoaded) => Ok(MpvEvent::FileLoaded),
            Ok(Event::EndFile(_)) => {
                self.ended = true;
                Ok(MpvEvent::EndFile)
            }
            Ok(Event::Shutdown) => Err(Exit::Shutdown),
            Ok(Event::GetPropertyReply {
                reply_userdata: DURATION_REPLY,
                result: PropertyData::Double(duration),
                ..
            }) => {
                self.duration = Some(duration).filter(|d| d.is_finite() && *d > 0.0);
                Ok(MpvEvent::Other)
            }
            Ok(_) => Ok(MpvEvent::Other),
            // libmpv2 turns an END_FILE carrying an error into `Err`.
            Err(e) => {
                self.ended = true;
                Err(Exit::Failed(e.to_string()))
            }
        })
    }
}

/// The mpv events the worker cares about.
enum MpvEvent {
    FileLoaded,
    EndFile,
    Other,
}
