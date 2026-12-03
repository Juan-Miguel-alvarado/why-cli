//! Reading the default branch's history ahead of time.

use crate::error::Result;
use crate::oid::Oid;
use crate::race::Race;
use crate::repo::Repo;

/// The default branch's history, read while blame runs so that waiting for both costs little more
/// than waiting for one.
pub(crate) struct History {
    /// A failure here only matters once somebody asks, so it is kept until then.
    tip: Result<Option<Oid>>,
    reading: Race,
}

impl History {
    /// Starts reading. Does nothing in a shallow clone, whose history is incomplete.
    pub(crate) fn start(repo: &Repo) -> Self {
        let tip = if repo.is_shallow() { Ok(None) } else { repo.default_branch_tip() };
        let mut reading = Race::new();
        if let Ok(Some(tip)) = &tip {
            reading.add(repo.git(), &["rev-list", "--parents", &tip.to_string(), "--"]);
        }
        Self { tip, reading }
    }

    /// Where the history ends, and the part of it that can say who carried `commits`, as printed
    /// by `git rev-list --parents`.
    pub(super) fn read(mut self, repo: &Repo, commits: &[Oid]) -> Result<Option<(Oid, String)>> {
        let Some(tip) = self.tip? else {
            return Ok(None);
        };
        if let [only] = commits {
            // Whatever came before a lone commit cannot have carried it, so a shorter history will
            // do. Which is quicker to read depends on its age. Several commits would need their
            // common ancestor, and finding it costs as much as reading everything.
            let before = format!("^{only}^@");
            let shorter = ["rev-list", "--parents", &tip.to_string(), &before, "--"];
            self.reading.add(repo.git(), &shorter);
        }
        let text = match self.reading.winner() {
            Some(text) => text,
            // Asking again, in the foreground, also yields the reason if it fails again.
            None => repo.git().run_text(&["rev-list", "--parents", &tip.to_string(), "--"])?,
        };
        Ok(Some((tip, text)))
    }
}
