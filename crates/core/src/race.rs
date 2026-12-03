//! Running git in the background, and taking the first useful answer.

use std::io::Read;
use std::process::Child;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use crate::git::Git;

/// Git processes that could each answer the same question.
///
/// Meant for work worth starting before it is known to be needed. It reports no errors, so whoever
/// needs the answer has to be able to ask again. Dropping it stops whatever is still running.
pub(crate) struct Race {
    runners: Vec<Child>,
    /// Which runner's output ended, and the output if all of it could be read.
    finished: Receiver<(usize, Option<String>)>,
    /// Let go of before waiting, so that a reader that died cannot be waited for.
    sender: Option<Sender<(usize, Option<String>)>>,
}

impl Race {
    pub(crate) fn new() -> Self {
        let (sender, finished) = channel();
        Self { runners: Vec::new(), finished, sender: Some(sender) }
    }

    /// Adds a process. One that cannot be started simply does not take part.
    pub(crate) fn add(&mut self, git: &Git, args: &[&str]) {
        if let Ok(child) = git.spawn(args) {
            self.watch(child);
        }
    }

    fn watch(&mut self, mut child: Child) {
        let (index, pipe, sender) = (self.runners.len(), child.stdout.take(), self.sender.clone());
        self.runners.push(child);

        // Read from a worker so git never stalls on a full pipe. Without one the process is never
        // heard from, and is stopped with the rest.
        let _ = thread::Builder::new().spawn(move || {
            let mut text = String::new();
            let complete = pipe.is_some_and(|mut pipe| pipe.read_to_string(&mut text).is_ok());
            if let Some(sender) = sender {
                // Nobody is listening once the race has been won.
                let _ = sender.send((index, complete.then_some(text)));
            }
        });
    }

    /// Waits for the first process to succeed, or returns `None` when none did.
    pub(crate) fn winner(mut self) -> Option<String> {
        self.sender = None;
        while let Ok((index, text)) = self.finished.recv() {
            let Some(text) = text else { continue };
            if self.runners[index].wait().is_ok_and(|status| status.success()) {
                return Some(text);
            }
        }
        None
    }
}

impl Drop for Race {
    fn drop(&mut self) {
        for child in &mut self.runners {
            // Failing means it already exited; either way it has to be reaped.
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::{ChildStdin, Command, Stdio};
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::Race;
    use crate::git::Git;

    const QUICK: &[&str] = &["--version"];
    const FAILING: &[&str] = &["rev-parse", "--show-toplevel"];

    /// Races commands in a directory that is not a repository.
    fn race(commands: &[&[&str]]) -> Option<String> {
        let dir = tempfile::tempdir().unwrap();
        let git = Git::new(dir.path());
        let mut race = Race::new();
        for command in commands {
            race.add(&git, command);
        }
        race.winner()
    }

    #[test]
    fn the_output_is_returned() {
        assert!(race(&[QUICK]).unwrap().contains("git version"));
    }

    #[test]
    fn a_process_that_fails_does_not_win() {
        assert!(race(&[FAILING, QUICK]).is_some());
        assert!(race(&[QUICK, FAILING]).is_some());
    }

    #[test]
    fn there_may_be_no_winner() {
        assert_eq!(race(&[FAILING, FAILING]), None);
        assert_eq!(race(&[]), None);
    }

    /// Adds a process that runs for as long as the returned pipe stays open.
    fn add_endless(race: &mut Race) -> ChildStdin {
        let mut child = Command::new("git")
            .args(["hash-object", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let open = child.stdin.take().unwrap();
        race.watch(child);
        open
    }

    /// Fails, rather than hanging the suite, when `work` does not finish.
    fn promptly<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        let (sender, done) = channel();
        std::thread::spawn(move || sender.send(work()));
        done.recv_timeout(Duration::from_secs(20)).expect("should not wait for the slow process")
    }

    #[test]
    fn the_loser_is_stopped() {
        let mut race = Race::new();
        let _open = add_endless(&mut race);
        race.add(&Git::new("."), QUICK);
        assert!(promptly(|| race.winner()).is_some());
    }

    #[test]
    fn an_abandoned_race_is_stopped() {
        let mut race = Race::new();
        let _open = add_endless(&mut race);
        promptly(|| drop(race));
    }
}
