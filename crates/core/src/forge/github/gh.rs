//! Running `gh`.

use std::io::{ErrorKind, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::error::{Error, Result};

/// How long an answer may take.
const PATIENCE: Duration = Duration::from_secs(20);

/// Sends a GraphQL request to GitHub.
pub(super) fn graphql(request: &Value) -> Result<Value> {
    let mut gh = Command::new("gh");
    gh.args(["api", "graphql", "--hostname", "github.com", "--input", "-"])
        // Never ask the user anything, and say nothing but the answer.
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1");
    let (stdout, stderr) = run(gh, request.to_string(), PATIENCE)?;

    // `gh` fails when any part of the answer is an error, so its output decides, not its status.
    serde_json::from_str(&stdout).map_err(|_| {
        let reason = stderr.lines().next().unwrap_or_default().trim();
        Error::Forge(match reason {
            "" => "`gh` gave no answer".to_owned(),
            reason => format!("`gh` failed: {reason}"),
        })
    })
}

/// Runs a program with some input, and gives what it wrote to stdout and stderr.
fn run(mut command: Command, input: String, patience: Duration) -> Result<(String, String)> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            ErrorKind::NotFound => {
                Error::Forge("`gh` was not found on PATH (see https://cli.github.com)".to_owned())
            }
            _ => Error::Io(error),
        })?;

    // Each pipe has its own worker, so that none of them can fill up and block the program.
    let (sender, finished) = channel();
    let stdin = child.stdin.take();
    thread::spawn(move || stdin.map(|mut pipe| pipe.write_all(input.as_bytes())));
    let stdout = child.stdout.take();
    let first = sender.clone();
    thread::spawn(move || first.send((true, stdout.map(read_all).unwrap_or_default())));
    let stderr = child.stderr.take();
    thread::spawn(move || sender.send((false, stderr.map(read_all).unwrap_or_default())));

    let (mut out, mut err) = (String::new(), String::new());
    let deadline = Instant::now() + patience;
    for _ in 0..2 {
        match finished.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok((true, text)) => out = text,
            Ok((false, text)) => err = text,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Forge("GitHub took too long to answer".to_owned()));
            }
        }
    }
    // It has said everything it had to say, so there is nothing left to wait for.
    let _ = child.kill();
    let _ = child.wait();
    Ok((out, err))
}

fn read_all(mut pipe: impl Read) -> String {
    let mut bytes = Vec::new();
    let _ = pipe.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::Duration;

    use super::run;

    #[test]
    fn input_goes_in_and_output_comes_out() {
        let mut git = Command::new("git");
        git.args(["hash-object", "--stdin"]);
        let (out, _) = run(git, "hello".to_owned(), Duration::from_secs(20)).unwrap();
        assert_eq!(out.trim().len(), 40);
    }

    #[test]
    fn a_program_that_is_missing_is_explained() {
        let missing = Command::new("why-no-such-program");
        let error = run(missing, String::new(), Duration::from_secs(1)).unwrap_err();
        assert!(error.to_string().contains("not found"));
    }

    #[test]
    fn a_program_that_takes_too_long_is_stopped() {
        // Plenty of input for a wait this short.
        let mut git = Command::new("git");
        git.args(["hash-object", "--stdin"]);
        let error = run(git, "x".repeat(1 << 20), Duration::ZERO).unwrap_err();
        assert!(error.to_string().contains("too long"));
    }
}
