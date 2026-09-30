//! The drag image: a PNG thumbnail decoded and scaled down to drag image size.

use std::path::Path;

use super::ICON_WIDTH;

/// A decoded thumbnail, scaled to drag image size, as 32 bit pixels in the server's order.
pub struct Icon {
    pub width: u16,
    pub height: u16,
    pub data: Vec<u8>,
}

/// Decodes the PNG at `path` and scales it down (a box filter) to at most [`ICON_WIDTH`] wide
/// and 96 high. `lsb_first` is the server's image byte order.
pub fn decode(path: &Path, lsb_first: bool) -> Option<Icon> {
    let file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let mut decoder = png::Decoder::new(file);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let channels = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Indexed => return None,
    };
    let (sw, sh) = (info.width as usize, info.height as usize);
    if sw == 0 || sh == 0 {
        return None;
    }
    let dw = (ICON_WIDTH as usize).min(sw);
    let dh = (sh * dw / sw).clamp(1, 96);
    let mut data = vec![0u8; dw * dh * 4];
    for dy in 0..dh {
        let (y0, y1) = (dy * sh / dh, ((dy + 1) * sh / dh).max(dy * sh / dh + 1));
        for dx in 0..dw {
            let (x0, x1) = (dx * sw / dw, ((dx + 1) * sw / dw).max(dx * sw / dw + 1));
            let mut sum = [0u32; 3];
            let mut n = 0u32;
            for y in y0..y1.min(sh) {
                for x in x0..x1.min(sw) {
                    let px = &buf[(y * sw + x) * channels..][..channels];
                    let rgb = if channels < 3 {
                        [px[0]; 3]
                    } else {
                        [px[0], px[1], px[2]]
                    };
                    for (s, v) in sum.iter_mut().zip(rgb) {
                        *s += u32::from(v);
                    }
                    n += 1;
                }
            }
            let n = n.max(1);
            let (r, g, b) = ((sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8);
            let out = &mut data[(dy * dw + dx) * 4..][..4];
            if lsb_first {
                out.copy_from_slice(&[b, g, r, 0]);
            } else {
                out.copy_from_slice(&[0, r, g, b]);
            }
        }
    }
    Some(Icon {
        width: u16::try_from(dw).ok()?,
        height: u16::try_from(dh).ok()?,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_png(path: &Path, width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) {
        let mut rgb = Vec::new();
        for y in 0..height {
            for x in 0..width {
                rgb.extend(pixel(x, y));
            }
        }
        let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&rgb)
            .unwrap();
    }

    #[test]
    fn a_small_picture_keeps_its_size_and_the_servers_byte_order() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("small.png");
        write_png(&path, 4, 2, |_, _| [10, 20, 30]);
        let icon = decode(&path, true).unwrap();
        assert_eq!((icon.width, icon.height), (4, 2));
        assert_eq!(&icon.data[..4], &[30, 20, 10, 0]);
        let icon = decode(&path, false).unwrap();
        assert_eq!(&icon.data[..4], &[0, 10, 20, 30]);
    }

    #[test]
    fn a_wide_picture_is_averaged_down_to_the_icon_width() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("wide.png");
        // Two columns of black and white pixels alternate: every icon pixel is their mean.
        write_png(
            &path,
            256,
            128,
            |x, _| if x % 2 == 0 { [0; 3] } else { [200; 3] },
        );
        let icon = decode(&path, true).unwrap();
        assert_eq!((icon.width, icon.height), (128, 64));
        assert!(icon.data.chunks(4).all(|p| p[..3] == [100, 100, 100]));
    }

    #[test]
    fn a_file_that_is_not_a_picture_gives_none() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("nope.png");
        std::fs::write(&path, b"not a png").unwrap();
        assert!(decode(&path, true).is_none());
        assert!(decode(&tmp.path().join("missing.png"), true).is_none());
    }
}
