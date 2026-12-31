//! A song's own tags, written as the Python app writes them with mutagen: only the ID3
//! tag, whatever the audio after it. The database is what counts; a tag that can't be
//! written is reported, not fatal.

use std::path::Path;

use anyhow::Result;
use id3::frame::{Picture, PictureType};
use id3::{Tag, TagLike, Version};

/// The fields EasyID3 names, as the routes change them.
#[derive(Clone, Copy)]
pub enum Field {
    Title,
    Artist,
    Album,
    TrackNumber,
    Date,
    Genre,
    Disc,
}

impl Field {
    /// The tracks column it mirrors.
    pub fn column(&self) -> &'static str {
        match self {
            Field::Title => "title",
            Field::Artist => "artist",
            Field::Album => "album",
            Field::TrackNumber => "track_no",
            Field::Date => "year",
            Field::Genre => "genre",
            Field::Disc => "disc_no",
        }
    }

    fn frame(&self) -> &'static str {
        match self {
            Field::Title => "TIT2",
            Field::Artist => "TPE1",
            Field::Album => "TALB",
            Field::TrackNumber => "TRCK",
            Field::Date => "TDRC",
            Field::Genre => "TCON",
            Field::Disc => "TPOS",
        }
    }
}

fn read(path: &Path) -> Result<Tag> {
    match Tag::read_from_path(path) {
        Ok(tag) => Ok(tag),
        Err(e) if matches!(e.kind, id3::ErrorKind::NoTag) => Ok(Tag::new()),
        Err(e) => Err(e.into()),
    }
}

/// What a file's tag says, read as the Python scan reads it: each frame's first value.
#[derive(Default)]
pub struct Tags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub track_no: Option<i64>,
    pub year: Option<i64>,
    pub disc_no: Option<i64>,
    pub genre: Option<String>,
    pub cover: Option<Vec<u8>>,
}

/// The leading number of "3" or "3/12".
fn number(text: &str) -> Option<i64> {
    text.split('/').next()?.trim().parse().ok()
}

impl Tags {
    /// The tag of the file at `path`; empty when it has none or can't be read.
    pub fn read(path: &Path) -> Tags {
        let Ok(tag) = Tag::read_from_path(path) else {
            return Tags::default();
        };
        let first = |id: &str| {
            let text = tag.get(id)?.content().text()?;
            Some(text.split('\0').next().unwrap_or("").to_string())
        };
        let year = ["TDRC", "TYER"].iter().find_map(|id| {
            let y = first(id)?;
            let digits = y.get(..4).filter(|d| d.chars().all(|c| c.is_ascii_digit()))?;
            digits.parse().ok()
        });
        Tags {
            title: first("TIT2"),
            artist: first("TPE1"),
            album: first("TALB"),
            track_no: first("TRCK").as_deref().and_then(number),
            year,
            disc_no: first("TPOS").as_deref().and_then(number),
            genre: first("TCON"),
            cover: tag.pictures().next().map(|p| p.data.clone()),
        }
    }
}

/// Set these fields on the file's tag (an empty value as an empty frame, as EasyID3 does).
pub fn set(path: &Path, fields: &[(Field, &str)]) -> Result<()> {
    let mut tag = read(path)?;
    for (field, value) in fields {
        tag.set_text(field.frame(), *value);
    }
    tag.write_to_path(path, Version::Id3v24)?;
    Ok(())
}

/// ReplayGain 2.0's reference level, which the gains are written against.
pub const RG_REFERENCE_LUFS: f64 = -18.0;

/// Standard ReplayGain 2.0 tags (TXXX frames, as foobar2000 and rsgain write them) for a
/// song's (lufs, peak dB) and its album's. Tags only: the audio is untouched.
pub fn replaygain(path: &Path, song: (f64, f64), album: Option<(f64, f64)>) -> Result<()> {
    let mut tag = read(path)?;
    let mut put = |key: &str, value: String| {
        tag.add_frame(id3::frame::ExtendedText {
            description: key.into(),
            value,
        });
    };
    let gain = |lufs: f64| format!("{:+.2} dB", RG_REFERENCE_LUFS - lufs);
    let peak = |db: f64| format!("{:.6}", 10f64.powf(db / 20.0));
    put("REPLAYGAIN_TRACK_GAIN", gain(song.0));
    put("REPLAYGAIN_TRACK_PEAK", peak(song.1));
    if let Some((lufs, db)) = album {
        put("REPLAYGAIN_ALBUM_GAIN", gain(lufs));
        put("REPLAYGAIN_ALBUM_PEAK", peak(db));
    }
    tag.write_to_path(path, Version::Id3v24)?;
    Ok(())
}

/// Set each non-empty value that differs from the file's own (with `keep_filled`, only
/// where the file has none), writing the tag only when something changed. Whether it did.
pub fn update(path: &Path, fields: &[(Field, String)], keep_filled: bool) -> Result<bool> {
    let mut tag = read(path)?;
    let mut changed = false;
    for (field, value) in fields.iter().filter(|(_, v)| !v.is_empty()) {
        let current = tag
            .get(field.frame())
            .and_then(|f| f.content().text())
            .map(|t| t.split('\0').next().unwrap_or(""));
        let current = current.unwrap_or("");
        if current == value || (keep_filled && !current.is_empty()) {
            continue;
        }
        tag.set_text(field.frame(), value.as_str());
        changed = true;
    }
    if changed {
        tag.write_to_path(path, Version::Id3v24)?;
    }
    Ok(changed)
}

/// Replace the file's front cover with this JPEG.
pub fn embed_cover(path: &Path, jpeg: &[u8]) -> Result<()> {
    let mut tag = read(path)?;
    tag.remove_all_pictures();
    tag.add_frame(Picture {
        mime_type: "image/jpeg".into(),
        picture_type: PictureType::CoverFront,
        description: "Cover".into(),
        data: jpeg.to_vec(),
    });
    tag.write_to_path(path, Version::Id3v24)?;
    Ok(())
}

/// A file's identity as the Python app keys it (`partial_hash`): its size, then its first
/// and (past 128 KB) last 64 KB, SHA-1. With the size.
pub fn file_hash(path: &Path) -> std::io::Result<(String, u64)> {
    use sha1::{Digest, Sha1};
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut h = Sha1::new();
    h.update(size.to_string());
    let mut chunk = Vec::with_capacity(65536);
    (&mut file).take(65536).read_to_end(&mut chunk)?;
    h.update(&chunk);
    if size > 131072 {
        file.seek(SeekFrom::End(-65536))?;
        chunk.clear();
        file.take(65536).read_to_end(&mut chunk)?;
        h.update(&chunk);
    }
    Ok((hex::encode(h.finalize()), size))
}
