//! Thin wrapper around the `git` executable.
//!
//! `why` shells out to git rather than linking libgit2. See the design notes in the README: the
//! short version is that libgit2's blame does not implement move or copy detection at all, which
//! is precisely what refactor tracking needs.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;

use crate::error::{Error, Result};

/// Raw result of a git invocation, including failures.
pub(crate) struct Output {
    pub(crate) success: bool,
    pub(crate) status: String,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: String,
}

impl Output {
    /// Git's stdout as text. Paths are forced to raw UTF-8 by `core.quotePath=false`; anything
    /// that still is not valid UTF-8 is replaced rather than failing the whole run.
    pub(crate) fn text(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.stdout)
    }
}

/// Runs git inside one working directory.
#[derive(Debug, Clone)]
pub(crate) struct Git {
    cwd: PathBuf,
}

impl Git {
    pub(crate) fn new(cwd: impl Into<PathBuf>) -> Self {
        Self { cwd: cwd.into() }
    }

    fn command(&self, args: &[&OsStr]) -> Command {
        let mut cmd = Command::new("git");
        cmd.current_dir(&self.cwd)
            // Emit raw UTF-8 paths instead of C-style quoted octal escapes.
            .args(["-c", "core.quotePath=false", "--no-pager"])
            .args(args)
            // Never block on a credential or SSH prompt, never take the index lock, and keep
            // git's own diagnostics in a language we can pattern match on.
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    /// Runs git and returns the outcome, whether or not it succeeded.
    pub(crate) fn try_run<S: AsRef<OsStr>>(&self, args: &[S]) -> Result<Output> {
        self.try_run_with_stdin(args, None)
    }

    /// Runs git, optionally feeding it stdin, and returns the outcome even on failure.
    pub(crate) fn try_run_with_stdin<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        stdin: Option<Vec<u8>>,
    ) -> Result<Output> {
        let args: Vec<&OsStr> = args.iter().map(AsRef::as_ref).collect();
        let mut cmd = self.command(&args);
        if stdin.is_some() {
            cmd.stdin(Stdio::piped());
        }

        let mut child = cmd.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::GitNotFound,
            _ => Error::Io(e),
        })?;

        // Write stdin from a worker so a large payload cannot deadlock against git's stdout.
        let writer = stdin.map(|bytes| {
            let mut pipe = child.stdin.take().expect("stdin was piped");
            std::thread::spawn(move || pipe.write_all(&bytes))
        });

        let output = child.wait_with_output()?;
        if let Some(writer) = writer {
            // A broken pipe here just means git stopped reading early; the exit status is what
            // actually decides whether the call worked.
            let _ = writer.join().map_err(|_| Error::Parse {
                what: "git stdin writer",
                detail: "worker thread panicked".to_owned(),
            })?;
        }

        Ok(Output {
            success: output.status.success(),
            status: match output.status.code() {
                Some(code) => format!("exit code {code}"),
                None => "terminated by signal".to_owned(),
            },
            stdout: output.stdout,
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }

    /// Starts git without waiting for it, or returns `None` when it cannot be started.
    ///
    /// Meant for work worth doing ahead of time: it reports no errors, so whoever needs the
    /// answer has to be able to ask again.
    pub(crate) fn start<S: AsRef<OsStr>>(&self, args: &[S]) -> Option<Background> {
        let args: Vec<&OsStr> = args.iter().map(AsRef::as_ref).collect();
        let mut child = self.command(&args).stderr(Stdio::null()).spawn().ok()?;
        let mut pipe = child.stdout.take()?;
        // Read from a worker so git never stalls on a full pipe.
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            pipe.read_to_string(&mut text).ok().map(|_| text)
        });
        Some(Background { child, reader: Some(reader) })
    }

    /// Runs git with stdin and returns stdout as text, failing on a non-zero exit.
    pub(crate) fn run_text_with_stdin<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        stdin: Vec<u8>,
    ) -> Result<String> {
        let out = self.try_run_with_stdin(args, Some(stdin))?;
        if out.success { Ok(out.text().into_owned()) } else { Err(command_error(args, &out)) }
    }

    /// Checks that git can actually be started, so the failure mode is one clear message rather
    /// than a confusing error from whichever subcommand happened to run first.
    pub(crate) fn ensure_available(dir: &Path) -> Result<()> {
        Self::new(dir).try_run(&["--version"]).map(|_| ())
    }
}

/// A git process running in the background, stopped when dropped.
pub(crate) struct Background {
    child: Child,
    reader: Option<JoinHandle<Option<String>>>,
}

impl Background {
    /// Waits for the quicker of two processes and stops the other, which is only waited for when
    /// the quicker one failed.
    pub(crate) fn first(a: Self, b: Self) -> Option<String> {
        loop {
            if a.is_ready() {
                return a.finish().or_else(|| b.finish());
            }
            if b.is_ready() {
                return b.finish().or_else(|| a.finish());
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// Whether all output has arrived.
    fn is_ready(&self) -> bool {
        self.reader.as_ref().is_some_and(JoinHandle::is_finished)
    }

    /// Waits for the output; `None` when git failed.
    pub(crate) fn finish(mut self) -> Option<String> {
        let text = self.reader.take()?.join().ok()??;
        self.child.wait().ok()?.success().then_some(text)
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        // Failing means it already exited; either way it has to be reaped.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn command_error<S: AsRef<OsStr>>(args: &[S], out: &Output) -> Error {
    Error::GitCommand {
        args: args
            .iter()
            .map(|a| a.as_ref().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" "),
        status: out.status.clone(),
        stderr: out.stderr.clone(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::{Background, Git};

    #[test]
    fn reports_a_useful_error_outside_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        let out = Git::new(dir.path()).try_run(&["rev-parse", "--show-toplevel"]).unwrap();
        assert!(!out.success);
        assert!(out.stderr.to_lowercase().contains("not a git repository"));
    }

    #[test]
    fn background_output_is_returned_only_on_success() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::new(dir.path());
        assert!(git.start(&["--version"]).unwrap().finish().unwrap().contains("git version"));
        assert_eq!(git.start(&["rev-parse", "--show-toplevel"]).unwrap().finish(), None);
    }

    #[test]
    fn the_quicker_process_wins_and_the_other_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::new(dir.path());
        // Waits for input for as long as the pipe stays open.
        let mut slow = git.command(&["hash-object".as_ref(), "--stdin".as_ref()]);
        let mut child = slow.stdin(std::process::Stdio::piped()).spawn().unwrap();
        let _open = child.stdin.take().unwrap();
        let mut pipe = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            pipe.read_to_string(&mut text).ok().map(|_| text)
        });
        let slow = Background { child, reader: Some(reader) };
        let quick = git.start(&["--version"]).unwrap();
        assert!(Background::first(slow, quick).unwrap().contains("git version"));
    }

    #[test]
    fn a_process_that_fails_does_not_win() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::new(dir.path());
        let start = |args: &[&str]| git.start(args).unwrap();
        let failing = ["rev-parse", "--show-toplevel"];
        assert!(Background::first(start(&failing), start(&["--version"])).is_some());
        assert!(Background::first(start(&["--version"]), start(&failing)).is_some());
        assert_eq!(Background::first(start(&failing), start(&failing)), None);
    }

    #[test]
    fn stdin_is_delivered() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::new(dir.path());
        let out = git.try_run_with_stdin(&["hash-object", "--stdin"], Some(b"hello".to_vec()));
        assert!(out.unwrap().success);
    }
}
