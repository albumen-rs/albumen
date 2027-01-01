//! Being told how far a long operation has got, and stopping it cleanly.
//!
//! An operation reports through an [`Observe`] before it takes each unit
//! of work: a file to ingest, an entry to render, a pack to read. The
//! observer answers whether to go on. `false` means stop, and stopping is
//! always clean: the unit in hand is finished and committed, nothing is
//! left half written, and the report says the run was cut short. A stop is
//! never cut inside a commit, so a cancelled import is a shorter import,
//! not a damaged pack (ADR 0011).

use std::fmt;

/// Where a long operation is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// Units finished so far.
    pub done: usize,
    /// Units there are, when known before the work starts.
    pub total: Option<usize>,
    /// What is being worked on now: a stored name, or a pack's path.
    pub current: String,
}

impl fmt::Display for Progress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.total {
            Some(total) => write!(f, "{} of {}: {}", self.done, total, self.current),
            None => write!(f, "{}: {}", self.done, self.current),
        }
    }
}

/// Who is told, and who says whether to go on.
pub trait Observe {
    /// Called before each unit of work. Return `false` to stop after the
    /// unit that just finished.
    fn tick(&mut self, progress: Progress) -> bool;
}

impl<F: FnMut(Progress) -> bool> Observe for F {
    fn tick(&mut self, progress: Progress) -> bool {
        self(progress)
    }
}

/// Asks the observer, once, in the shape every operation uses.
pub(crate) fn keep_going(observer: &mut dyn Observe, progress: Progress) -> bool {
    observer.tick(progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closure_is_an_observer_and_progress_reads_well() {
        let mut seen = Vec::new();
        let mut calls = 0;
        let mut observer = |progress: Progress| {
            seen.push(progress.to_string());
            calls += 1;
            calls == 1
        };
        assert!(keep_going(
            &mut observer,
            Progress {
                done: 2,
                total: Some(5),
                current: "a.jpg".into()
            }
        ));
        assert!(!keep_going(
            &mut observer,
            Progress {
                done: 3,
                total: None,
                current: "p.mva".into()
            }
        ));
        assert_eq!(seen, ["2 of 5: a.jpg", "3: p.mva"]);
    }
}
