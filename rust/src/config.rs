//! Where things are and how the app runs, from the environment, as the Python app reads it.

use std::collections::HashSet;
use std::path::PathBuf;

pub struct Config {
    /// The repo: templates/ and static/ are under it.
    pub root: PathBuf,
    /// The data folder kept across deploys: music.db and covers/.
    pub instance: PathBuf,
    pub music_dir: PathBuf,
    pub podcast_dir: PathBuf,
    pub media_marker: Option<String>,
    pub use_x_accel: bool,
    pub auth_proxy_header: Option<String>,
    pub internal_secret: Option<String>,
    pub local_user: String,
    pub admins: Option<HashSet<String>>,
    pub port: u16,
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn on(name: &str, default: bool) -> bool {
    var(name).map_or(default, |v| matches!(v.to_lowercase().as_str(), "1" | "true" | "yes"))
}

impl Config {
    pub fn from_env() -> Config {
        let root = var("TAPES_ROOT").map_or_else(|| std::env::current_dir().unwrap_or_default(), PathBuf::from);
        let instance = var("INSTANCE_DIR").map_or_else(|| root.join("instance"), PathBuf::from);
        let music_dir = var("MUSIC_DIR").map_or_else(|| root.join("music"), PathBuf::from);
        let podcast_dir = var("PODCAST_DIR").map_or_else(|| music_dir.join("_podcasts"), PathBuf::from);
        let admins: HashSet<String> = var("TAPES_ADMINS")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(String::from)
            .collect();
        Config {
            root,
            instance,
            music_dir,
            podcast_dir,
            media_marker: var("MEDIA_MARKER"),
            use_x_accel: on("USE_X_ACCEL", false),
            auth_proxy_header: var("AUTH_PROXY_HEADER"),
            internal_secret: var("INTERNAL_AUTH_SECRET"),
            local_user: var("MUSIC_LOCAL_USER").unwrap_or_else(|| "local".into()),
            admins: (!admins.is_empty()).then_some(admins),
            port: var("PORT").and_then(|p| p.parse().ok()).unwrap_or(5003),
        }
    }

    pub fn db_path(&self) -> PathBuf {
        self.instance.join("music.db")
    }

    pub fn cover_dir(&self) -> PathBuf {
        self.instance.join("covers")
    }
}
