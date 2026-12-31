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

/// Set these fields on the file's tag (an empty value as an empty frame, as EasyID3 does).
pub fn set(path: &Path, fields: &[(Field, &str)]) -> Result<()> {
    let mut tag = read(path)?;
    for (field, value) in fields {
        tag.set_text(field.frame(), *value);
    }
    tag.write_to_path(path, Version::Id3v24)?;
    Ok(())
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
