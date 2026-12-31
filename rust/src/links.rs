//! Links to files in the music folder that nginx sends straight from disk (the stack's
//! signed files, the dashboard's docs/APPS.md): no sign-in round trip, and kept by the
//! browser for good, since each link names its file's version. Tapes answers the same
//! links itself when it runs without nginx.

use std::sync::OnceLock;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use md5::{Digest, Md5};

use crate::config::Config;

struct Signer {
    root: String,
    secret: String,
    music_dir: std::path::PathBuf,
}

static SIGNER: OnceLock<Signer> = OnceLock::new();

/// Sign with this server's settings from now on.
pub fn init(config: &Config) {
    let _ = SIGNER.set(Signer {
        root: config.application_root.clone(),
        secret: config.internal_secret.clone().unwrap_or_default(),
        music_dir: config.music_dir.clone(),
    });
}

/// Where the stack serves the app ("/music"), or "" on its own.
pub fn root() -> &'static str {
    &signer().root
}

fn signer() -> &'static Signer {
    SIGNER.get_or_init(|| Signer { root: String::new(), secret: String::new(), music_dir: Default::default() })
}

/// What the link to `rel` is under, before the app's root: nginx's route for the folder.
const PREFIX: &str = "/files/music/";

fn signature(path: &str, version: &str) -> String {
    URL_SAFE_NO_PAD.encode(Md5::digest(format!("{path} {version} {}", signer().secret)))
}

/// Percent-encoded as a URL path, "/" kept.
fn quote(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The signature of a file of the music folder (`rel` under it) at this version, over the
/// path as nginx decodes it.
fn signed(rel: &str, version: &str) -> String {
    signature(&format!("{}{PREFIX}{rel}", signer().root), version)
}

/// The link to a file of the music folder (`rel` under it) at this version.
pub fn music(rel: &str, version: &str) -> String {
    format!("{}{PREFIX}{}?v={version}&s={}", signer().root, quote(rel), signed(rel, version))
}

/// The link to a file of the music folder at its version on disk now, for files the
/// database keeps no modification time for (episodes).
pub fn music_on_disk(rel: &str) -> String {
    let modified = std::fs::metadata(signer().music_dir.join(rel)).and_then(|m| m.modified()).ok();
    let secs = modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64());
    music(rel, &version(secs))
}

/// A file's version from its modification time: it changes whenever the file is written.
pub fn version(mtime: Option<f64>) -> String {
    format!("{:x}", (mtime.unwrap_or(0.0) * 1000.0) as i64)
}

/// Whether `signature` is this server's for `rel` at `version`.
pub fn valid(rel: &str, version: &str, signature_given: &str) -> bool {
    signed(rel, version) == signature_given
}

#[cfg(test)]
mod tests {
    #[test]
    fn links_sign_the_path_nginx_sees() {
        let link = super::music("Bon Iver/22, A Million/01 22 (OVER S∞∞N).mp3", "1a");
        let (path, query) = link.split_once('?').unwrap();
        assert_eq!(path, "/files/music/Bon%20Iver/22%2C%20A%20Million/01%2022%20%28OVER%20S%E2%88%9E%E2%88%9EN%29.mp3");
        let s = query.strip_prefix("v=1a&s=").unwrap();
        assert!(super::valid("Bon Iver/22, A Million/01 22 (OVER S∞∞N).mp3", "1a", s));
        assert!(!super::valid("Bon Iver/other.mp3", "1a", s));
    }
}
