//! Internal persistent scoped work-stealing pool for parallel core passes.
//!
//! Avoids per-keystroke OS thread creation and `nucleo_matcher::MatrixSlab`
//! allocation churn while keeping single-chunk callers inline so the daemon
//! and CLI never spawn pool threads.

use std::any::Any;
use std::cell::UnsafeCell;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

#[derive(Clone, Copy)]
struct Job {
    call: unsafe fn(*const (), usize),
    data: *const (),
    num_chunks: usize,
    next: *const AtomicUsize,
}

// SAFETY: A `Job` is only published while the caller holds `busy` and waits
// inside `FinishGuard` until every active worker exits `run_work`. `data`
// points to a `Sync` closure and `next` points to an `AtomicUsize`, both live
// for the entire duration of the dispatch.
unsafe impl Send for Job {}

struct State {
    generation: u64,
    to_wake: usize,
    active: usize,
    job: Option<Job>,
    panic: Option<Box<dyn Any + Send>>,
}

struct Pool {
    n_workers: AtomicUsize,
    busy: AtomicBool,
    state: Mutex<State>,
    work_cv: Condvar,
    done_cv: Condvar,
}

fn lock_state(pool: &Pool) -> std::sync::MutexGuard<'_, State> {
    pool.state.lock().unwrap_or_else(|e| e.into_inner())
}

fn worker_loop(pool: &Pool) {
    let mut last_gen = 0u64;
    loop {
        let job = {
            let mut st = lock_state(pool);
            while st.generation == last_gen || st.to_wake == 0 || st.job.is_none() {
                st = pool.work_cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            last_gen = st.generation;
            st.to_wake -= 1;
            st.active += 1;
            st.job.unwrap()
        };
        let res = catch_unwind(AssertUnwindSafe(|| run_work(job)));
        let mut st = lock_state(pool);
        if let Err(err) = res
            && st.panic.is_none()
        {
            st.panic = Some(err);
        }
        st.active -= 1;
        if st.active == 0 && st.job.is_none() {
            pool.done_cv.notify_one();
        }
    }
}

fn run_work(job: Job) {
    // SAFETY: `job.next` stays alive until `FinishGuard` observes `active == 0`
    // and `job.is_none()`.
    let next = unsafe { &*job.next };
    loop {
        let idx = next.fetch_add(1, Ordering::Relaxed);
        if idx >= job.num_chunks {
            break;
        }
        // SAFETY: `job.data` stays alive for the dispatch and points to a `Sync`
        // closure matching `job.call`.
        unsafe { (job.call)(job.data, idx) };
    }
}

unsafe fn call_closure<F: Fn(usize) + Sync>(data: *const (), idx: usize) {
    // SAFETY: Caller constructs `Job` with `data = &work as *const F as *const ()`.
    let f = unsafe { &*(data as *const F) };
    f(idx);
}

fn get_pool() -> Option<&'static Pool> {
    static POOL: OnceLock<Option<&'static Pool>> = OnceLock::new();
    *POOL.get_or_init(|| {
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        if cpus <= 1 {
            return None;
        }
        let target = cpus.saturating_sub(1).clamp(1, 5);
        let pool: &'static Pool = Box::leak(Box::new(Pool {
            n_workers: AtomicUsize::new(0),
            busy: AtomicBool::new(false),
            state: Mutex::new(State {
                generation: 0,
                to_wake: 0,
                active: 0,
                job: None,
                panic: None,
            }),
            work_cv: Condvar::new(),
            done_cv: Condvar::new(),
        }));
        let mut spawned = 0usize;
        for _ in 0..target {
            if std::thread::Builder::new()
                .name("cc-pool".into())
                .spawn(move || worker_loop(pool))
                .is_ok()
            {
                spawned += 1;
            }
        }
        if spawned == 0 {
            return None;
        }
        pool.n_workers.store(spawned, Ordering::Release);
        Some(pool)
    })
}

struct FinishGuard {
    pool: &'static Pool,
    finished: bool,
}

impl FinishGuard {
    fn finish(mut self) -> Option<Box<dyn Any + Send>> {
        self.finished = true;
        self.wait_and_release()
    }

    fn wait_and_release(&self) -> Option<Box<dyn Any + Send>> {
        let panic = {
            let mut st = lock_state(self.pool);
            st.to_wake = 0;
            st.job = None;
            while st.active > 0 {
                st = self
                    .pool
                    .done_cv
                    .wait(st)
                    .unwrap_or_else(|e| e.into_inner());
            }
            st.panic.take()
        };
        self.pool.busy.store(false, Ordering::Release);
        panic
    }
}

impl Drop for FinishGuard {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.wait_and_release();
        }
    }
}

/// Runs `work(0..num_chunks)` across the shared persistent worker pool when
/// available and idle, otherwise inline on the calling thread.
pub(crate) fn for_each_chunk<F: Fn(usize) + Sync>(num_chunks: usize, max_workers: usize, work: F) {
    if num_chunks == 0 {
        return;
    }
    if num_chunks == 1 || max_workers == 0 {
        for idx in 0..num_chunks {
            work(idx);
        }
        return;
    }
    let Some(pool) = get_pool() else {
        for idx in 0..num_chunks {
            work(idx);
        }
        return;
    };
    if pool
        .busy
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        for idx in 0..num_chunks {
            work(idx);
        }
        return;
    }

    let next = AtomicUsize::new(0);
    let job = Job {
        call: call_closure::<F>,
        data: std::ptr::from_ref(&work).cast(),
        num_chunks,
        next: std::ptr::from_ref(&next),
    };
    let guard = FinishGuard {
        pool,
        finished: false,
    };
    {
        let mut st = lock_state(pool);
        st.generation = st.generation.wrapping_add(1);
        st.to_wake = max_workers
            .min(pool.n_workers.load(Ordering::Acquire))
            .min(num_chunks - 1);
        st.active = 0;
        st.panic = None;
        st.job = Some(job);
        pool.work_cv.notify_all();
    }
    let caller_res = catch_unwind(AssertUnwindSafe(|| run_work(job)));
    let worker_panic = guard.finish();
    if let Err(err) = caller_res {
        resume_unwind(err);
    }
    if let Some(err) = worker_panic {
        resume_unwind(err);
    }
}

struct SyncSlots<T>(Vec<UnsafeCell<Option<T>>>);

impl<T> SyncSlots<T> {
    /// # Safety
    ///
    /// Caller must ensure each `idx` is written by at most one thread and never
    /// read concurrently.
    unsafe fn write(&self, idx: usize, val: T) {
        // SAFETY: Disjoint index access is upheld by the caller.
        unsafe { *self.0[idx].get() = Some(val) };
    }
}

// SAFETY: Each index in `0..num_chunks` is claimed by at most one thread via
// `AtomicUsize::fetch_add`, so distinct threads write disjoint `UnsafeCell` slots.
unsafe impl<T: Send> Sync for SyncSlots<T> {}

/// Maps `0..num_chunks` through `work` in chunk-index order.
pub(crate) fn map_chunks<T: Send, F: Fn(usize) -> T + Sync>(
    num_chunks: usize,
    max_workers: usize,
    work: F,
) -> Vec<T> {
    if num_chunks == 0 {
        return Vec::new();
    }
    if num_chunks == 1 || max_workers == 0 {
        return (0..num_chunks).map(work).collect();
    }
    let slots = SyncSlots((0..num_chunks).map(|_| UnsafeCell::new(None)).collect());
    for_each_chunk(num_chunks, max_workers, |idx| {
        let val = work(idx);
        // SAFETY: `for_each_chunk` hands each `idx` to a single thread exactly once.
        unsafe { slots.write(idx, val) };
    });
    slots
        .0
        .into_iter()
        .map(|cell| cell.into_inner().expect("pool chunk produced a result"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_deterministically_and_handles_reentrancy() {
        let out = map_chunks(500, 5, |i| i * 3 + 1);
        let expected: Vec<usize> = (0..500).map(|i| i * 3 + 1).collect();
        assert_eq!(out, expected);

        let nested = map_chunks(16, 4, |i| map_chunks(8, 4, |j| i * 10 + j));
        for (i, row) in nested.iter().enumerate() {
            let exp: Vec<usize> = (0..8).map(|j| i * 10 + j).collect();
            assert_eq!(row, &exp);
        }
    }

    #[test]
    fn handles_concurrent_callers_without_blocking() {
        let handles: Vec<_> = (0..4)
            .map(|t| {
                std::thread::spawn(move || {
                    for round in 0..20 {
                        let out = map_chunks(64, 5, |i| t * 10_000 + round * 100 + i);
                        assert_eq!(out.len(), 64);
                        assert_eq!(out[0], t * 10_000 + round * 100);
                        assert_eq!(out[63], t * 10_000 + round * 100 + 63);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
    }

    #[test]
    fn propagates_panic_and_recovers() {
        let res = catch_unwind(AssertUnwindSafe(|| {
            map_chunks(64, 5, |i| {
                assert!(i != 17, "boom");
                i
            })
        }));
        assert!(res.is_err());

        let after = map_chunks(64, 5, |i| i + 1);
        assert_eq!(after, (1..=64).collect::<Vec<_>>());
    }
}
