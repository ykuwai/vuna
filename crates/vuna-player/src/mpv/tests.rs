//! The binding against a real libmpv core, without a file or a window.

use super::*;
use std::time::{Duration, Instant};

fn core() -> Mpv {
    Mpv::with_initializer(|init| {
        init.set_property("vo", "null")?;
        init.set_property("ao", "null")?;
        init.set_option("config", "no")?;
        init.set_property("idle", "yes")?;
        Ok(())
    })
    .expect("create mpv")
}

/// Waits up to five seconds for the first event `pick` accepts.
fn wait_for<T>(mpv: &Mpv, mut pick: impl FnMut(Result<Event<'_>>) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(event) = mpv.wait_event(0.1)
            && let Some(found) = pick(event)
        {
            return found;
        }
    }
    panic!("no such event in time");
}

#[test]
fn properties_round_trip_in_every_format() {
    let mpv = core();
    mpv.set_property("volume", 42.5).unwrap();
    assert_eq!(mpv.get_property::<f64>("volume").unwrap(), 42.5);
    mpv.set_property("volume-max", 150i64).unwrap();
    assert_eq!(mpv.get_property::<i64>("volume-max").unwrap(), 150);
    mpv.set_property("pause", true).unwrap();
    assert!(mpv.get_property::<bool>("pause").unwrap());
    mpv.set_property("pause", false).unwrap();
    assert!(!mpv.get_property::<bool>("pause").unwrap());
    mpv.set_property("title", "vuna ✓").unwrap();
    assert_eq!(mpv.get_property::<String>("title").unwrap(), "vuna ✓");
    mpv.set_property("title", String::from("again")).unwrap();
    assert_eq!(mpv.get_property::<String>("title").unwrap(), "again");
}

#[test]
fn errors_carry_mpv_codes() {
    let mpv = core();
    let err = mpv.get_property::<f64>("no-such-property").unwrap_err();
    assert!(matches!(err, Error::Raw(code) if code < 0), "{err}");
    assert!(err.to_string().contains("property not found"), "{err}");
    assert!(mpv.command("no-such-command", &[]).is_err());
    assert_eq!(mpv.set_property("title", "a\0b"), Err(Error::Null));
}

#[test]
fn bad_option_fails_the_start() {
    let started = Mpv::with_initializer(|init| init.set_option("no-such-option", "1"));
    assert!(matches!(started, Err(Error::Raw(_))));
}

#[test]
fn commands_run() {
    let mpv = core();
    mpv.command("set", &["volume", "17"]).unwrap();
    assert_eq!(mpv.get_property::<f64>("volume").unwrap(), 17.0);
}

#[test]
fn observed_properties_arrive_on_their_own_client() {
    let mpv = core();
    let client = mpv.create_client(None).unwrap();
    client
        .observe_property("volume", Format::Double, 7)
        .unwrap();
    client.observe_property("mute", Format::Flag, 8).unwrap();
    client
        .observe_property("volume-max", Format::Int64, 9)
        .unwrap();
    client
        .observe_property("title", Format::String, 10)
        .unwrap();
    mpv.set_property("volume", 33.0).unwrap();
    mpv.set_property("mute", true).unwrap();
    mpv.set_property("volume-max", 120i64).unwrap();
    mpv.set_property("title", "seen").unwrap();
    let mut seen = Vec::new();
    wait_for(&client, |event| {
        if let Ok(Event::PropertyChange {
            name,
            change,
            reply_userdata,
        }) = event
        {
            seen.push(match change {
                PropertyData::Double(v) => format!("{reply_userdata} {name} {v}"),
                PropertyData::Flag(v) => format!("{reply_userdata} {name} {v}"),
                PropertyData::Int64(v) => format!("{reply_userdata} {name} {v}"),
                PropertyData::Str(v) | PropertyData::OsdStr(v) => {
                    format!("{reply_userdata} {name} {v}")
                }
            });
        }
        let want = [
            "7 volume 33",
            "8 mute true",
            "9 volume-max 120",
            "10 title seen",
        ];
        want.iter()
            .all(|w| seen.iter().any(|s| s == w))
            .then_some(())
    });
}

#[test]
fn failed_load_is_an_error_and_quit_shuts_down() {
    let mpv = core();
    mpv.command("loadfile", &["/no/such/file.mp4"]).unwrap();
    wait_for(&mpv, |event| {
        matches!(event, Err(Error::Raw(_))).then_some(())
    });
    let client = mpv.create_client(Some("watcher")).unwrap();
    mpv.command("quit", &[]).unwrap();
    wait_for(&client, |event| {
        matches!(event, Ok(Event::Shutdown)).then_some(())
    });
}

#[test]
fn async_get_property_replies() {
    let mpv = core();
    let name = CString::new("volume").unwrap();
    // SAFETY: valid handle; mpv copies the name.
    let err = unsafe {
        sys::mpv_get_property_async(mpv.ctx(), 99, name.as_ptr(), sys::MPV_FORMAT_DOUBLE)
    };
    assert!(err >= 0);
    let (got_name, value) = wait_for(&mpv, |event| match event {
        Ok(Event::GetPropertyReply {
            name,
            result: PropertyData::Double(v),
            reply_userdata: 99,
        }) => Some((name.to_owned(), v)),
        _ => None,
    });
    assert_eq!(got_name, "volume");
    assert_eq!(value, 100.0);
}

#[test]
#[cfg(target_pointer_width = "64")]
fn field_offsets_match_the_header() {
    use std::mem::offset_of;
    assert_eq!(offset_of!(sys::mpv_node, format), 8);
    assert_eq!(offset_of!(sys::mpv_event, error), 4);
    assert_eq!(offset_of!(sys::mpv_event, reply_userdata), 8);
    assert_eq!(offset_of!(sys::mpv_event, data), 16);
    assert_eq!(offset_of!(sys::mpv_event_property, format), 8);
    assert_eq!(offset_of!(sys::mpv_event_property, data), 16);
    assert_eq!(offset_of!(sys::mpv_event_end_file, error), 4);
    assert_eq!(offset_of!(sys::mpv_event_end_file, playlist_entry_id), 8);
    assert_eq!(
        offset_of!(sys::mpv_event_end_file, playlist_insert_num_entries),
        24
    );
    assert_eq!(offset_of!(sys::mpv_node_list, values), 8);
    assert_eq!(offset_of!(sys::mpv_render_frame_info, target_time), 8);
}

#[test]
#[cfg(target_pointer_width = "64")]
fn node_layout_matches_the_header() {
    // mpv_node: an 8-byte union then an int; mpv_event: id, error, u64, pointer.
    assert_eq!(std::mem::size_of::<sys::mpv_node>(), 16);
    assert_eq!(std::mem::size_of::<sys::mpv_event>(), 24);
    assert_eq!(std::mem::size_of::<sys::mpv_event_property>(), 24);
    assert_eq!(std::mem::size_of::<sys::mpv_render_param>(), 16);
    assert_eq!(std::mem::size_of::<sys::mpv_event_end_file>(), 32);
    assert_eq!(std::mem::size_of::<sys::mpv_opengl_fbo>(), 16);
    assert_eq!(std::mem::size_of::<sys::mpv_render_frame_info>(), 16);
}

#[test]
fn only_a_missing_property_counts_as_not_found() {
    assert!(Error::Raw(Error::PROPERTY_NOT_FOUND).is_not_found());
    assert!(!Error::Raw(-7).is_not_found());
    assert!(!Error::Null.is_not_found());
}
