//! Running the helper programs (yt-dlp, ffmpeg, fpcalc): each killed if it outlives its time.

use std::process::Output;
use std::time::Duration;

use tokio::process::Command;

/// `program`, at low priority where `nice` is there: background work must never make
/// playback stutter on the Pi.
pub fn gently(program: &str) -> Command {
    static NICE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let nice = *NICE.get_or_init(|| {
        std::process::Command::new("nice")
            .arg("true")
            .output()
            .is_ok_and(|o| o.status.success())
    });
    let mut cmd = Command::new(if nice { "nice" } else { program });
    if nice {
        cmd.args(["-n", "15", program]);
    }
    cmd
}

/// What `cmd` printed, or None if it couldn't start or took longer than `timeout`.
pub async fn output(cmd: &mut Command, timeout: Duration) -> Option<Output> {
    let run = cmd.kill_on_drop(true).output();
    tokio::time::timeout(timeout, run).await.ok()?.ok()
}

/// Run `cmd`, handing each line it prints (out or err) to `on_line`. Its exit status, or
/// None when it went quiet for `stall` and was stopped: one stuck download mustn't hold up
/// the queue.
pub async fn follow(
    cmd: &mut Command,
    stall: Duration,
    mut on_line: impl FnMut(&str),
) -> std::io::Result<Option<std::process::ExitStatus>> {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut out = BufReader::new(child.stdout.take().expect("piped")).lines();
    let mut err = BufReader::new(child.stderr.take().expect("piped")).lines();
    let (mut out_open, mut err_open) = (true, true);
    while out_open || err_open {
        let next = tokio::time::timeout(stall, async {
            tokio::select! {
                line = out.next_line(), if out_open => (true, line),
                line = err.next_line(), if err_open => (false, line),
            }
        });
        match next.await {
            Err(_) => {
                let _ = child.kill().await;
                return Ok(None);
            }
            Ok((_, Ok(Some(line)))) => on_line(&line),
            Ok((from_out, _)) => {
                if from_out {
                    out_open = false;
                } else {
                    err_open = false;
                }
            }
        }
    }
    Ok(Some(child.wait().await?))
}
