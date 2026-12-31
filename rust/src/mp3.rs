//! What an MP3's first frame says about the whole file: its length and bitrate (worked out
//! as mutagen does, for the library scan) and its gapless figures (the encoder's delay and
//! padding from the LAME/Info tag, so the player can join songs without a gap), and where
//! in the file a moment starts, so the player can jump there.

use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gapless {
    pub sample_rate: i64,
    pub delay: i64,
    pub padding: i64,
    pub samples: i64,
}

#[derive(Clone, Copy, Debug)]
pub struct Info {
    pub length: f64,
    pub bitrate: i64,
    pub gapless: Option<Gapless>,
}

struct Frame {
    offset: usize,
    sample_rate: i64,
    bitrate: i64,
    samples: i64,
    length: usize,
    xing_at: usize,
}

const BITRATES_V1: [i64; 16] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0];
const BITRATES_V2: [i64; 16] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0];

/// A Layer III frame header at `at`, if there is one.
fn frame(head: &[u8], at: usize) -> Option<Frame> {
    let h = head.get(at..at + 4)?;
    if h[0] != 0xFF || h[1] & 0xE0 != 0xE0 || (h[1] >> 1) & 0x03 != 1 {
        return None;
    }
    let version = (h[1] >> 3) & 0x03;
    let (bitrate_idx, rate_idx) = ((h[2] >> 4) as usize, ((h[2] >> 2) & 0x03) as usize);
    let rates: [i64; 3] = match version {
        3 => [44100, 48000, 32000],
        2 => [22050, 24000, 16000],
        0 => [11025, 12000, 8000],
        _ => return None,
    };
    if rate_idx == 3 {
        return None;
    }
    let bitrate = if version == 3 { BITRATES_V1 } else { BITRATES_V2 }[bitrate_idx] * 1000;
    if bitrate == 0 {
        return None;
    }
    let sample_rate = rates[rate_idx];
    let samples = if version == 3 { 1152 } else { 576 };
    let mono = h[3] >> 6 == 3;
    let side = match (version == 3, mono) {
        (true, false) => 32,
        (true, true) | (false, false) => 17,
        (false, true) => 9,
    };
    let length = (samples / 8 * bitrate / sample_rate + i64::from((h[2] >> 1) & 1)) as usize;
    Some(Frame { offset: at, sample_rate, bitrate, samples, length, xing_at: at + 4 + side })
}

fn be32(b: &[u8], at: usize) -> Option<i64> {
    Some(i64::from(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?)))
}

/// The file's first MiB after its ID3 tags, and where that starts.
fn head(file: &mut std::fs::File) -> Option<(usize, Vec<u8>)> {
    let mut start = 0usize;
    let mut id3 = [0u8; 10];
    while file.read_exact(&mut id3).is_ok() && &id3[..3] == b"ID3" {
        let tag = id3[6..10].iter().fold(0usize, |n, b| (n << 7) | usize::from(b & 0x7F));
        if tag == 0 {
            break;
        }
        start += 10 + tag;
        file.seek(SeekFrom::Start(start as u64)).ok()?;
    }
    file.seek(SeekFrom::Start(start as u64)).ok()?;
    let mut head = Vec::with_capacity(1 << 20);
    file.take(1 << 20).read_to_end(&mut head).ok()?;
    Some((start, head))
}

/// The first frame: one followed by another, or the Xing/Info frame.
fn first_frame(head: &[u8]) -> Option<Frame> {
    (0..head.len()).find_map(|at| {
        let f = frame(head, at)?;
        (is_xing(head, &f) || frame(head, at + f.length).is_some()).then_some(f)
    })
}

fn is_xing(head: &[u8], f: &Frame) -> bool {
    head.get(f.xing_at..f.xing_at + 4).is_some_and(|t| t == b"Xing" || t == b"Info")
}

/// Length, bitrate and gapless figures of the MP3 at `path`, or None when it has no frame.
pub fn read(path: &Path) -> Option<Info> {
    let mut file = std::fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len() as usize;
    let (start, head) = head(&mut file)?;
    let first = first_frame(&head)?;
    let x = first.xing_at;
    let xing = is_xing(&head, &first);
    let audio = (size - start - first.offset) as f64;
    let estimate = Info { length: 8.0 * audio / first.bitrate as f64, bitrate: first.bitrate, gapless: None };
    if !xing {
        return Some(estimate);
    }
    let flags = be32(&head, x + 4)?;
    let mut p = x + 8;
    let mut take = |bit: i64, width: usize| {
        let v = (flags & bit != 0).then(|| be32(&head, p)).flatten();
        if flags & bit != 0 {
            p += width;
        }
        v
    };
    let (frames, bytes) = (take(1, 4), take(2, 4));
    take(4, 100);
    take(8, 4);
    let Some(frames) = frames else { return Some(estimate) };
    let lame = head.get(p..p + 36).filter(|l| l[..4].iter().all(u8::is_ascii_alphabetic));
    let (delay, padding) = lame.map_or((0, 0), |l| {
        (i64::from(l[21]) << 4 | i64::from(l[22]) >> 4, (i64::from(l[22]) & 0x0F) << 8 | i64::from(l[23]))
    });
    let all = first.samples * frames;
    let bitrate = match bytes {
        Some(b) if all > 0 => {
            (((b - first.length as i64).max(0) * 8 * first.sample_rate) as f64 / all as f64).round_ties_even() as i64
        }
        _ => first.bitrate,
    };
    let samples = all - delay - padding;
    let named_lame = lame.is_some_and(|l| l.starts_with(b"LAME") || l.starts_with(b"L3.99"));
    let counted = if named_lame { samples } else { all };
    Some(Info {
        length: counted.max(0) as f64 / first.sample_rate as f64,
        bitrate,
        gapless: (lame.is_some() && samples > 0).then_some(Gapless {
            sample_rate: first.sample_rate,
            delay,
            padding,
            samples,
        }),
    })
}

/// How many frames before the one asked for a jump starts: a frame's audio can begin in
/// the bytes of those before it (the bit reservoir), so those come first.
const LEAD_FRAMES: i64 = 2;

/// Where to start reading the MP3 at `path` to play from `seconds`: the byte a frame starts
/// at, and the time that frame starts, counted from the first audio frame (the Xing/Info
/// frame holds none). Frame headers are read, not the audio between them.
pub fn frame_at(path: &Path, seconds: f64) -> Option<(u64, f64)> {
    let mut file = std::fs::File::open(path).ok()?;
    let (start, head) = head(&mut file)?;
    let first = first_frame(&head)?;
    let per_second = first.sample_rate as f64 / first.samples as f64;
    let wanted = ((seconds.max(0.0) * per_second) as i64 - LEAD_FRAMES).max(0);
    let mut at = (start + first.offset) as u64;
    if is_xing(&head, &first) {
        at += first.length as u64;
    }
    let mut reader = BufReader::new(file);
    reader.seek(SeekFrom::Start(at)).ok()?;
    let mut header = [0u8; 4];
    for _ in 0..wanted {
        reader.read_exact(&mut header).ok()?;
        let f = frame(&header, 0)?;
        reader.seek_relative(f.length as i64 - 4).ok()?;
        at += f.length as u64;
    }
    Some((at, wanted as f64 / per_second))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Info {
        read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap()
    }

    #[test]
    fn reads_what_mutagen_and_the_gapless_reader_do() {
        let tone = fixture("tone-1s.mp3");
        assert!((tone.length - 1.0448979591836736).abs() < 1e-9);
        assert_eq!(tone.bitrate, 37852);
        assert_eq!(tone.gapless, Some(Gapless { sample_rate: 44100, delay: 576, padding: 1404, samples: 44100 }));
        let plain = fixture("tone-1s-noxing.mp3");
        assert!((plain.length - 1.044875).abs() < 1e-9);
        assert_eq!((plain.bitrate, plain.gapless), (64000, None));
    }

    #[test]
    fn a_jump_starts_on_a_frame_a_little_before_the_moment() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tone-1s.mp3");
        let bytes = std::fs::read(&path).unwrap();
        let (top, _) = frame_at(&path, 0.0).unwrap();
        let info = frame(&bytes, top as usize - frame(&bytes, first_frame(&bytes).unwrap().offset).unwrap().length);
        assert!(info.is_some(), "the first audio frame comes straight after the Info frame");
        let (byte, at) = frame_at(&path, 0.5).unwrap();
        let frame_s = 1152.0 / 44100.0;
        assert_eq!(at, (19 - LEAD_FRAMES) as f64 * frame_s);
        assert!(frame(&bytes, byte as usize).is_some(), "it lands on a frame header");
        assert!(at <= 0.5 && 0.5 - at < (LEAD_FRAMES + 1) as f64 * frame_s);
        assert!(frame_at(&path, 60.0).is_none(), "past the end there's nowhere to start");
    }
}
