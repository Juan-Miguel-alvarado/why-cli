//! Thin wrapper around the `git` executable.
//!
//! `why` shells out to git rather than linking libgit2. See the design notes in the README: the
//! short version is that libgit2's blame does not implement move or copy detection at all, which
//! is precisely what refactor tracking needs.

use std::ffi::OsStr;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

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

    /// Starts git without waiting for it. Its errors are not kept.
    pub(crate) fn spawn(&self, args: &[&str]) -> std::io::Result<Child> {
        let args: Vec<&OsStr> = args.iter().map(AsRef::as_ref).collect();
        self.command(&args).stderr(Stdio::null()).spawn()
    }

    /// Runs git and returns stdout as text, failing on a non-zero exit.
    pub(crate) fn run_text(&self, args: &[&str]) -> Result<String> {
        let out = self.try_run(args)?;
        if out.success { Ok(out.text().into_owned()) } else { Err(command_error(args, &out)) }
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
    use super::Git;

    #[test]
    fn reports_a_useful_error_outside_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        let out = Git::new(dir.path()).try_run(&["rev-parse", "--show-toplevel"]).unwrap();
        assert!(!out.success);
        assert!(out.stderr.to_lowercase().contains("not a git repository"));
    }

    #[test]
    fn stdin_is_delivered() {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::new(dir.path());
        let out = git.try_run_with_stdin(&["hash-object", "--stdin"], Some(b"hello".to_vec()));
        assert!(out.unwrap().success);
    }
}
