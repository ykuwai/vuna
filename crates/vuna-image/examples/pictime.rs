//! Times the main calls on one picture: `cargo run --release -p vuna-image --example pictime --
//! photo.heic`. Run it under `/usr/bin/time -v` for the peak memory and under `taskset -c 0` to
//! see the cost on one core (the HEIC decoder uses every core for the tiles of a grid).

use std::path::Path;
use std::time::Instant;

use vuna_image::{DecodeOptions, ThumbSpec, decode, embedded_placeholder, read_info, thumbnail};

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: pictime <picture>");
        return;
    };
    let path = Path::new(&path);

    let start = Instant::now();
    let info = read_info(path).expect("read_info");
    println!(
        "read_info   {:>8.1?}  {}x{} {:?} taken {:?}",
        start.elapsed(),
        info.width,
        info.height,
        info.orientation,
        info.taken.map(|t| (t.year, t.month, t.day))
    );

    if std::env::args().nth(2).as_deref() != Some("thumb-only") {
        let start = Instant::now();
        let image = decode(path, &DecodeOptions::default()).expect("decode");
        println!(
            "decode      {:>8.1?}  {}x{}",
            start.elapsed(),
            image.width,
            image.height
        );
    }

    let start = Instant::now();
    let small = embedded_placeholder(path, &ThumbSpec::default()).expect("placeholder");
    println!(
        "placeholder {:>8.1?}  {:?}",
        start.elapsed(),
        small.map(|t| (t.width, t.height))
    );

    let start = Instant::now();
    let thumb = thumbnail(path, &ThumbSpec::default()).expect("thumbnail");
    println!(
        "thumbnail   {:>8.1?}  {}x{} from_embedded {}",
        start.elapsed(),
        thumb.width,
        thumb.height,
        thumb.from_embedded
    );
}
