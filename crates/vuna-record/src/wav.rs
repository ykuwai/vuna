//! A mono 16-bit PCM WAV writer: the canonical 44-byte header written first with zero sizes, the
//! samples streamed after it, the two sizes patched when the take ends. A file cut short by a
//! crash still has a valid header with zero sizes, which most tools read as "until the end".

use std::io::{self, Seek, SeekFrom, Write};

/// Bytes before the samples.
pub const HEADER_LEN: u64 = 44;

/// The most sample bytes a RIFF file can describe (4 GiB minus the header), about 12 hours of
/// mono 48 kHz.
pub const MAX_DATA_BYTES: u64 = u32::MAX as u64 - (HEADER_LEN - 8);

pub struct WavWriter<W: Write + Seek> {
    out: W,
    data_bytes: u64,
    sample_rate: u32,
    /// The most sample bytes written ([`MAX_DATA_BYTES`]; less in tests).
    limit: u64,
}

impl<W: Write + Seek> WavWriter<W> {
    pub fn new(mut out: W, sample_rate: u32) -> io::Result<WavWriter<W>> {
        out.write_all(&header(sample_rate, 0))?;
        Ok(WavWriter {
            out,
            data_bytes: 0,
            sample_rate,
            limit: MAX_DATA_BYTES,
        })
    }

    /// Stops at `bytes` of samples instead of [`MAX_DATA_BYTES`] (tests reach the limit so).
    #[cfg(test)]
    pub fn set_limit(&mut self, bytes: u64) {
        self.limit = bytes.min(MAX_DATA_BYTES);
    }

    /// Samples written so far.
    pub fn frames(&self) -> u64 {
        self.data_bytes / 2
    }

    /// Appends samples (full scale 1.0, clamped, rounded to 16 bits).
    pub fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        let bytes = samples.len() as u64 * 2;
        if self.data_bytes + bytes > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "the recording reached the 4 GiB limit of a WAV file",
            ));
        }
        let mut buf = [0u8; 2048];
        for chunk in samples.chunks(buf.len() / 2) {
            for (dst, s) in buf.as_chunks_mut::<2>().0.iter_mut().zip(chunk) {
                *dst = to_i16(*s).to_le_bytes();
            }
            self.out.write_all(&buf[..chunk.len() * 2])?;
        }
        self.data_bytes += bytes;
        Ok(())
    }

    /// Patches the sizes and returns the output, flushed.
    pub fn finish(mut self) -> io::Result<W> {
        let h = header(self.sample_rate, self.data_bytes as u32);
        self.out.seek(SeekFrom::Start(4))?;
        self.out.write_all(&h[4..8])?;
        self.out.seek(SeekFrom::Start(40))?;
        self.out.write_all(&h[40..44])?;
        self.out.seek(SeekFrom::End(0))?;
        self.out.flush()?;
        Ok(self.out)
    }
}

/// One sample to 16 bits: clamped to full scale, rounded to nearest. No dither: a voice recorded
/// at a sensible level sits far above the 16-bit floor.
pub fn to_i16(s: f32) -> i16 {
    if s.is_nan() {
        return 0;
    }
    (s.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

fn header(rate: u32, data_bytes: u32) -> [u8; 44] {
    let mut h = [0u8; 44];
    let channels: u16 = 1;
    let bits: u16 = 16;
    let block_align = channels * bits / 8;
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data_bytes).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&channels.to_le_bytes());
    h[24..28].copy_from_slice(&rate.to_le_bytes());
    h[28..32].copy_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
    h[32..34].copy_from_slice(&block_align.to_le_bytes());
    h[34..36].copy_from_slice(&bits.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    h
}

/// Mends a file [`WavWriter`] was writing when it stopped short (a write error, a crash): the
/// sizes in its header are set from the samples on disk (a last half sample is cut off, and
/// nothing past [`MAX_DATA_BYTES`] is counted). Returns the samples it holds. A file that does
/// not start with this writer's header is an error and is left as it was.
pub fn repair(path: &std::path::Path) -> io::Result<u64> {
    use std::io::Read;
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?;
    let mut h = [0u8; 44];
    f.read_exact(&mut h)?;
    if &h[0..4] != b"RIFF" || &h[8..16] != b"WAVEfmt " || &h[36..40] != b"data" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a recording of this writer",
        ));
    }
    let len = f.metadata()?.len();
    let data = (len.saturating_sub(HEADER_LEN) & !1).min(MAX_DATA_BYTES & !1);
    f.set_len(HEADER_LEN + data)?;
    f.seek(SeekFrom::Start(4))?;
    f.write_all(&((36 + data) as u32).to_le_bytes())?;
    f.seek(SeekFrom::Start(40))?;
    f.write_all(&(data as u32).to_le_bytes())?;
    f.sync_all()?;
    Ok(data / 2)
}

/// Reads back what [`WavWriter`] wrote: (sample rate, samples), only this writer's exact layout.
#[cfg(test)]
pub fn read_mono16(bytes: &[u8]) -> Option<(u32, Vec<i16>)> {
    let le32 = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    };
    let le16 = |at: usize| -> Option<u16> {
        Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
    };
    if bytes.len() < 44
        || &bytes[0..4] != b"RIFF"
        || &bytes[8..16] != b"WAVEfmt "
        || &bytes[36..40] != b"data"
    {
        return None;
    }
    let (riff, data) = (le32(4)?, le32(40)?);
    if le16(20)? != 1 || le16(22)? != 1 || le16(34)? != 16 || riff != 36 + data {
        return None;
    }
    let rate = le32(24)?;
    let samples = bytes.get(44..44 + data as usize)?;
    Some((
        rate,
        samples
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes(*c))
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn header_and_samples_read_back() {
        let mut w = WavWriter::new(Cursor::new(Vec::new()), 48_000).unwrap();
        w.write(&[0.0, 0.5, -0.5, 1.0, -1.0]).unwrap();
        w.write(&[2.0, -3.0, f32::NAN]).unwrap();
        assert_eq!(w.frames(), 8);
        let bytes = w.finish().unwrap().into_inner();
        assert_eq!(bytes.len(), 44 + 16);
        // The fixed fields, byte for byte.
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 36 + 16);
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            48_000
        );
        assert_eq!(
            u32::from_le_bytes(bytes[28..32].try_into().unwrap()),
            96_000
        );
        let (rate, s) = read_mono16(&bytes).unwrap();
        assert_eq!(rate, 48_000);
        assert_eq!(s, [0, 16384, -16384, 32767, -32767, 32767, -32767, 0]);
    }

    #[test]
    fn an_unfinished_file_has_zero_sizes() {
        let mut out = Cursor::new(Vec::new());
        {
            let mut w = WavWriter::new(&mut out, 44_100).unwrap();
            w.write(&[0.1; 10]).unwrap();
            // Dropped without finish, as after a crash.
        }
        let bytes = out.into_inner();
        assert_eq!(&bytes[40..44], &[0, 0, 0, 0]);
        assert_eq!(&bytes[4..8], &36u32.to_le_bytes());
    }

    #[test]
    fn rounding_to_16_bits() {
        assert_eq!(to_i16(1.0 / 32767.0 * 0.49), 0);
        assert_eq!(to_i16(1.0 / 32767.0 * 0.51), 1);
        assert_eq!(to_i16(-1.0 / 32767.0 * 0.51), -1);
    }

    #[test]
    fn a_file_cut_short_is_mended() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.wav");
        {
            let f = std::fs::File::create(&p).unwrap();
            let mut w = WavWriter::new(f, 48_000).unwrap();
            w.write(&[0.25; 100]).unwrap();
            // Not finished: sizes 0, as after a crash.
        }
        // And half a sample more.
        use std::io::Write as _;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&p)
            .unwrap()
            .write_all(&[1])
            .unwrap();
        assert_eq!(repair(&p).unwrap(), 100);
        let (rate, s) = read_mono16(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!((rate, s.len()), (48_000, 100));
        std::fs::write(&p, b"something else").unwrap();
        assert!(repair(&p).is_err());
    }
}
