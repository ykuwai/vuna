//! Makes subtitles for a video from the command line, as the app would (for testing engines).
//!
//! ```text
//! cargo run -p vuna-speech --features whisper --example make_subtitles -- \
//!     <video> apple <locale> | whisper <model file> [language] | download <model id> <dir>
//! ```
//! The file is written next to the video (or to `$TMPDIR/vuna-speech-example/cache`) and printed.

use std::path::PathBuf;
use std::sync::Arc;
use vuna_speech::{Engine, Request, catalog, download};
use vuna_videoedit::Ffmpeg;
use vuna_videoedit::backend::CancelFlag;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("download") {
        let model = catalog::model(&args[1]).expect("a model id of the catalogue");
        let dir = PathBuf::from(&args[2]);
        let path = download::download(model, &dir, &CancelFlag::new(), &mut |have, of| {
            eprint!("\r{have} / {of}");
        })
        .expect("download");
        eprintln!();
        println!("{}", path.display());
        return;
    }
    let video = PathBuf::from(&args[0]);
    let (engine, language) = match args[1].as_str() {
        "apple" => (
            Engine::Apple {
                helper: vuna_speech::apple::find_helper().expect("the helper is built"),
                locale: args[2].clone(),
                legacy: args.get(3).is_some_and(|a| a == "legacy"),
            },
            None,
        ),
        "whisper" => (
            Engine::Whisper {
                model: PathBuf::from(&args[2]),
                japanese_only: args[2].contains("kotoba"),
            },
            args.get(3).cloned(),
        ),
        other => panic!("unknown engine {other}"),
    };
    let ff = Ffmpeg::locate(None).expect("ffmpeg");
    let base = std::env::temp_dir().join("vuna-speech-example");
    let request = Request {
        video,
        ffmpeg: ff.ffmpeg,
        ffprobe: ff.ffprobe,
        audio_track: 0,
        engine,
        language,
        cache: base.join("cache"),
        data: base.join("data"),
    };
    let started = std::time::Instant::now();
    let out = vuna_speech::run(
        &request,
        &CancelFlag::new(),
        Arc::new(|p| eprint!("\r{:?} {:3.0}%   ", p.stage, p.fraction * 100.0)),
    );
    eprintln!();
    match out {
        Ok(o) => {
            eprintln!(
                "{} cues, language {:?}, {:.1} s",
                o.cues,
                o.language,
                started.elapsed().as_secs_f64()
            );
            println!("{}", o.path.display());
            print!("{}", std::fs::read_to_string(&o.path).unwrap());
        }
        Err(e) => {
            eprintln!("failed: {e}");
            std::process::exit(1);
        }
    }
}
