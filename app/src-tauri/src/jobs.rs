//! Long jobs, and stopping them.
//!
//! A job runs off the main thread and holds a flag. The window sets the
//! flag through [`Jobs::cancel`]; the job's observer reads it between
//! units of work and tells `albumen-core` to stop. The stop itself is
//! clean, because that is what the core guarantees (ADR 0011): the unit
//! in hand is finished and committed.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Every job that is running, by id.
#[derive(Debug, Default)]
pub struct Jobs {
    next: AtomicU64,
    running: Mutex<HashMap<u64, Arc<AtomicBool>>>,
}

impl Jobs {
    /// Registers a job and returns its id and the flag that stops it.
    pub fn start(&self) -> (u64, Arc<AtomicBool>) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let flag = Arc::new(AtomicBool::new(false));
        self.running
            .lock()
            .expect("the jobs lock is not poisoned")
            .insert(id, flag.clone());
        (id, flag)
    }

    /// Asks a job to stop at its next unit of work. Whether the job exists.
    pub fn cancel(&self, id: u64) -> bool {
        self.running
            .lock()
            .expect("the jobs lock is not poisoned")
            .get(&id)
            .map(|flag| {
                flag.store(true, Ordering::SeqCst);
                true
            })
            .unwrap_or(false)
    }

    /// Asks every running job to stop. Whether there was one. There is
    /// only ever one refresh, so the window need not track its id.
    pub fn cancel_all(&self) -> bool {
        let running = self.running.lock().expect("the jobs lock is not poisoned");
        if running.is_empty() {
            return false;
        }
        for flag in running.values() {
            flag.store(true, Ordering::SeqCst);
        }
        true
    }

    /// Forgets a job that has ended.
    pub fn finish(&self, id: u64) {
        self.running
            .lock()
            .expect("the jobs lock is not poisoned")
            .remove(&id);
    }

    /// How many jobs are running.
    pub fn running(&self) -> usize {
        self.running
            .lock()
            .expect("the jobs lock is not poisoned")
            .len()
    }
}

/// An observer for one job: stops when the job's flag is set.
pub struct StopFlag(pub Arc<AtomicBool>);

impl albumen_core::Observe for StopFlag {
    fn tick(&mut self, _: albumen_core::Progress) -> bool {
        !self.0.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_can_be_stopped_once_and_is_forgotten_when_it_ends() {
        let jobs = Jobs::default();
        let (id, flag) = jobs.start();
        assert_eq!(jobs.running(), 1);
        let mut observer = StopFlag(flag);
        assert!(albumen_core::Observe::tick(
            &mut observer,
            albumen_core::Progress {
                done: 0,
                total: None,
                current: String::new()
            }
        ));
        assert!(jobs.cancel(id));
        assert!(!jobs.cancel(id + 1), "no such job");
        assert!(!albumen_core::Observe::tick(
            &mut observer,
            albumen_core::Progress {
                done: 1,
                total: None,
                current: String::new()
            }
        ));
        jobs.finish(id);
        assert_eq!(jobs.running(), 0);
        assert!(!jobs.cancel(id), "it has ended");
    }
}
