use vuna_image::{DecodedImage, apply_orientation};

/// Tightly packed, non premultiplied RGBA8 pixels, always at least 1x1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RgbaImage {
    /// A picture whose pixel (x, y) is [x, y, 7, 255], so every position is identifiable.
    #[cfg(test)]
    pub(crate) fn coords(w: u32, h: u32) -> RgbaImage {
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[x as u8, y as u8, 7, 255]);
            }
        }
        RgbaImage::new(w, h, rgba).unwrap()
    }

    /// `None` when the buffer does not match the size or the size is zero.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let ok = width > 0
            && height > 0
            && rgba.len() as u64 == u64::from(width) * u64::from(height) * 4;
        ok.then_some(Self {
            width,
            height,
            rgba,
        })
    }

    /// The pixels of a decoded picture, upright. A picture decoded with
    /// `apply_orientation: false` is turned here so that every edit works on what is shown.
    pub fn from_decoded(decoded: &DecodedImage) -> Self {
        if decoded.orientation_applied {
            return Self {
                width: decoded.width,
                height: decoded.height,
                rgba: decoded.rgba.clone(),
            };
        }
        let (rgba, width, height) = apply_orientation(
            decoded.rgba.clone(),
            decoded.width,
            decoded.height,
            decoded.orientation,
        );
        Self {
            width,
            height,
            rgba,
        }
    }

    /// [`RgbaImage::from_decoded`] taking the pixels instead of copying them (a 24 MP picture is
    /// 96 MB).
    pub fn from_decoded_owned(decoded: DecodedImage) -> Self {
        let (rgba, width, height) = if decoded.orientation_applied {
            (decoded.rgba, decoded.width, decoded.height)
        } else {
            apply_orientation(
                decoded.rgba,
                decoded.width,
                decoded.height,
                decoded.orientation,
            )
        };
        Self {
            width,
            height,
            rgba,
        }
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        [
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ]
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}
