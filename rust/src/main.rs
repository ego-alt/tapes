//! Tapes: a music and podcast player for the home stack, in Rust (docs/rust-port.md).
//!
//!   tapes serve [--port N]   the web server
//!   tapes healthcheck        exit 0 when the server's /healthz answers 200 (the container's check)

mod albums;
mod art;
mod audio;
mod cleaning;
mod clock;
mod config;
mod correct;
mod db;
mod feeds;
mod fingerprint;
mod images;
mod jobs;
mod json;
mod library;
mod llm;
mod metadata;
mod mp3;
mod net;
mod podcasts;
mod radio;
mod run;
mod scan;
mod search;
mod server;
mod spotify;
mod tags;
mod text;
mod trash;
mod youtube;

use anyhow::{Result, bail};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let config = config::Config::from_env();
    match args.get(1).map(String::as_str) {
        Some("serve") => {
            let port = flag(&args, "--port")
                .map(|p| p.parse())
                .transpose()?
                .unwrap_or(config.port);
            tokio::runtime::Runtime::new()?.block_on(server::serve(config, port))
        }
        Some("healthcheck") => server::healthcheck(config.port),
        Some("scan") => {
            let db = db::Pool::new(config.db_path()).get()?;
            let has = |name: &str| args.iter().any(|a| a == name);
            let r = scan::scan_library(
                &db,
                &config.music_dir,
                &config.cover_dir(),
                has("--full"),
                has("--prune"),
            )?;
            let pruned = if has("--prune") {
                format!(", -{} pruned", r.pruned)
            } else {
                String::new()
            };
            println!(
                "scan: +{} added, ~{} updated, {} unchanged{pruned}",
                r.added, r.updated, r.skipped
            );
            Ok(())
        }
        Some("purge-trash") => {
            let days = flag(&args, "--days")
                .map(|d| d.parse())
                .transpose()?
                .unwrap_or(trash::TRASH_DAYS);
            let db = db::Pool::new(config.db_path()).get()?;
            let n = trash::purge(&db, &config, days)?;
            println!("Purged {n} song(s) from the trash (and any tapes deleted as long ago).");
            Ok(())
        }
        _ => bail!("usage: tapes serve [--port N] | healthcheck | scan [--full] [--prune] | purge-trash [--days N]"),
    }
}

/// The value after `name` on the command line.
fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1))
}
