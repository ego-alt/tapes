//! Tapes: a music and podcast player for the home stack, in Rust (docs/rust-port.md).
//!
//!   tapes serve [--port N]   the web server
//!   tapes healthcheck        exit 0 when the server's /healthz answers 200 (the container's check)

mod albums;
mod cleaning;
mod clock;
mod config;
mod db;
mod feeds;
mod images;
mod json;
mod library;
mod net;
mod podcasts;
mod radio;
mod search;
mod server;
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
        _ => bail!("usage: tapes serve [--port N] | tapes healthcheck"),
    }
}

/// The value after `name` on the command line.
fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1))
}
