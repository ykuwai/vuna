//! Mending a WAV file left half written: a recorder that stopped (a crash) leaves the sizes in
//! the header at 0 (or "unknown"); the samples are all there. The sizes are set from the file's
//! length, a last partial sample frame is cut off.

use std::fs::OpenOptions;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

fn u16le(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

fn u32le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_string())
}

/// Makes the WAV file at `path` whole (see the module). Returns its length in seconds. A file
/// that is not a PCM WAV this can read is an error and is left as it was.
pub fn mend(path: &Path) -> io::Result<f64> {
    let mut f = OpenOptions::new().read(true).write(true).open(path)?;
    let len = f.metadata()?.len();
    let mut head = vec![0u8; len.min(4096) as usize];
    f.read_exact(&mut head)?;
    if head.len() < 12 || &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return Err(bad("not a WAV file"));
    }
    let (mut pos, mut block, mut rate, mut data) = (12usize, 0u16, 0u32, None);
    while pos + 8 <= head.len() {
        let id = &head[pos..pos + 4];
        let size = u32le(&head[pos + 4..pos + 8]) as usize;
        if id == b"fmt " && pos + 8 + 16 <= head.len() {
            let fmt = &head[pos + 8..];
            rate = u32le(&fmt[4..8]);
            block = u16le(&fmt[12..14]);
        }
        if id == b"data" {
            data = Some(pos);
            break;
        }
        pos += 8 + size + (size & 1);
    }
    let data = data.ok_or_else(|| bad("no data chunk"))?;
    if block == 0 || rate == 0 {
        return Err(bad("no sample format"));
    }
    let start = data as u64 + 8;
    let bytes = len.saturating_sub(start);
    let bytes = (bytes - bytes % u64::from(block)).min(u64::from(u32::MAX - 64) - start);
    f.set_len(start + bytes)?;
    f.seek(SeekFrom::Start(4))?;
    f.write_all(&((start + bytes - 8) as u32).to_le_bytes())?;
    f.seek(SeekFrom::Start(data as u64 + 4))?;
    f.write_all(&(bytes as u32).to_le_bytes())?;
    f.sync_all()?;
    Ok(bytes as f64 / f64::from(block) / f64::from(rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 16-bit mono 8 kHz header with sizes 0 and `frames` samples after it, plus `odd` bytes.
    fn torn(frames: usize, odd: usize) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend(b"RIFF");
        v.extend(0u32.to_le_bytes());
        v.extend(b"WAVEfmt ");
        v.extend(16u32.to_le_bytes());
        v.extend(1u16.to_le_bytes());
        v.extend(1u16.to_le_bytes());
        v.extend(8000u32.to_le_bytes());
        v.extend(16000u32.to_le_bytes());
        v.extend(2u16.to_le_bytes());
        v.extend(16u16.to_le_bytes());
        v.extend(b"data");
        v.extend(0u32.to_le_bytes());
        v.extend(std::iter::repeat_n(7u8, frames * 2 + odd));
        v
    }

    #[test]
    fn a_torn_wav_gets_its_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.wav");
        std::fs::write(&p, torn(8000, 1)).unwrap();
        let secs = mend(&p).unwrap();
        assert!((secs - 1.0).abs() < 1e-9);
        let b = std::fs::read(&p).unwrap();
        assert_eq!(b.len(), 44 + 16000);
        assert_eq!(u32le(&b[4..8]) as usize, b.len() - 8);
        assert_eq!(u32le(&b[40..44]), 16000);
        std::fs::write(&p, b"not a wav at all").unwrap();
        assert!(mend(&p).is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"not a wav at all");
    }
}
