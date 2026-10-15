//! The GE's worker pool: threads created once, which run one job at a time alongside the
//! calling thread. `Pool::run` returns only when every thread has finished the job, so a draw
//! is over (and its VRAM written) before the GE moves on: frame order and everything the CPU can
//! read back are unchanged. Jobs split their work themselves (the rasteriser hands out disjoint
//! row bands from a shared queue), so the result never depends on which thread did what.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

type Job = dyn Fn() + Sync;

/// The current job, with its lifetime erased (see `Pool::run`).
#[derive(Clone, Copy)]
struct JobPtr(*const Job);
// SAFETY: the pointee is Sync, and `run` keeps it alive until every worker is done with it.
unsafe impl Send for JobPtr {}

struct State {
    job: Option<JobPtr>,
    /// Bumped for each job; a worker runs each generation once.
    generation: u64,
    /// Workers still running the current job.
    running: usize,
    panicked: bool,
    quit: bool,
}

struct Shared {
    state: Mutex<State>,
    work: Condvar,
    done: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub(crate) struct Pool {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
}

impl Pool {
    /// A pool of `workers` threads (the caller of `run` is one more).
    pub fn new(workers: usize) -> Pool {
        let shared = Arc::new(Shared {
            state: Mutex::new(State { job: None, generation: 0, running: 0, panicked: false, quit: false }),
            work: Condvar::new(),
            done: Condvar::new(),
        });
        let workers = (0..workers)
            .map(|i| {
                let shared = shared.clone();
                std::thread::Builder::new().name(format!("kumquat-ge-{i}")).spawn(move || worker(&shared)).expect("a GE worker thread")
            })
            .collect();
        Pool { shared, workers }
    }

    /// The threads that run a job: the workers and the caller.
    pub fn threads(&self) -> usize {
        self.workers.len() + 1
    }

    /// Runs `job` on every worker and on the calling thread at once, and returns when all of
    /// them have finished it (re-raising a worker's panic).
    pub fn run<'a>(&self, job: &'a (dyn Fn() + Sync + 'a)) {
        // SAFETY: only the lifetime is erased. The workers dereference the pointer only while
        // `running` counts them, and `Wait` (below) blocks until `running` is 0 before this
        // function returns or unwinds, so `job` outlives every use.
        let ptr = JobPtr(unsafe { std::mem::transmute::<*const (dyn Fn() + Sync + 'a), *const Job>(job) });
        {
            let mut s = self.shared.lock();
            s.job = Some(ptr);
            s.generation += 1;
            s.running = self.workers.len();
        }
        self.shared.work.notify_all();
        struct Wait<'a>(&'a Shared);
        impl Drop for Wait<'_> {
            fn drop(&mut self) {
                let mut s = self.0.lock();
                while s.running > 0 {
                    s = self.0.done.wait(s).unwrap_or_else(|e| e.into_inner());
                }
                s.job = None;
            }
        }
        let wait = Wait(&self.shared);
        job();
        drop(wait);
        if std::mem::take(&mut self.shared.lock().panicked) {
            panic!("a GE worker panicked");
        }
    }
}

fn worker(shared: &Shared) {
    let mut seen = 0;
    loop {
        let job = {
            let mut s = shared.lock();
            while s.generation == seen && !s.quit {
                s = shared.work.wait(s).unwrap_or_else(|e| e.into_inner());
            }
            if s.quit {
                return;
            }
            seen = s.generation;
            s.job.expect("a job with its generation")
        };
        // SAFETY: see `Pool::run`: the job is alive until `running` reaches 0 below.
        let ok = catch_unwind(AssertUnwindSafe(|| unsafe { (*job.0)() })).is_ok();
        let mut s = shared.lock();
        s.panicked |= !ok;
        s.running -= 1;
        if s.running == 0 {
            shared.done.notify_all();
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.shared.lock().quit = true;
        self.shared.work.notify_all();
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn every_thread_runs_each_job_and_run_waits() {
        let pool = Pool::new(3);
        for round in 1..=50 {
            let next = AtomicUsize::new(0);
            let mut out = vec![0usize; 64];
            {
                let slots = Mutex::new(out.chunks_mut(1).enumerate());
                pool.run(&|| {
                    loop {
                        let Some((i, s)) = slots.lock().unwrap().next() else { break };
                        s[0] = i * round;
                        next.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            assert_eq!(next.load(Ordering::Relaxed), 64);
            assert!(out.iter().enumerate().all(|(i, &v)| v == i * round));
        }
    }

    #[test]
    fn a_worker_panic_reaches_the_caller() {
        let pool = Pool::new(2);
        let hits = AtomicUsize::new(0);
        let r = catch_unwind(AssertUnwindSafe(|| {
            pool.run(&|| {
                if hits.fetch_add(1, Ordering::SeqCst) == 0 {
                    panic!("boom");
                }
            })
        }));
        assert!(r.is_err());
        // The pool still works afterwards.
        let after = AtomicUsize::new(0);
        pool.run(&|| {
            after.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(after.load(Ordering::SeqCst), 3);
    }
}
