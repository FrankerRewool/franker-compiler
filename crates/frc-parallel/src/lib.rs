//! Deterministic parallel execution of independent compilation jobs.
//!
//! [`run_ordered`] runs `count` jobs on up to `jobs` worker threads and
//! returns the results **in job order**, whatever order the jobs finished
//! in. A job that panics does not take the other jobs down: its slot holds
//! a [`JobPanic`] and every other job still runs to completion.
//!
//! Workers print nothing themselves. Anything a job wants to say has to be
//! part of its result, so that the caller can print it in job order; this
//! is what keeps the output of a parallel build identical to a serial one.
//! For the same reason the panic message of a job is captured instead of
//! being written to stderr by the default panic hook.
//!
//! All compilation runs on threads with [`COMPILER_STACK_SIZE`] bytes of
//! stack (the recursive-descent frontend recurses once per nesting level
//! of the source), so the accepted nesting depth does not depend on
//! `ulimit -s` or on whether a file is compiled by a worker or by the
//! thread that parsed the command line.
//!
//! # Two levels, one budget
//!
//! A build is parallel on two levels: translation units
//! ([`Threads::run_workers`]) and, inside one unit, the functions a backend
//! generates code for ([`Threads::run_here`]). Both draw from one
//! [`Threads`] budget, so the number of running threads never exceeds the
//! limit the user asked for (`-j N`), however the two levels are combined.
//! How many threads a level gets may depend on timing; what it computes
//! does not, because results are always returned in job order.

use std::cell::{Cell, RefCell};
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError};

/// Stack size of every thread that runs the compiler pipeline.
///
/// The memory is reserved, not committed: a thread only touches what it
/// uses. The size is chosen so that the nesting limit of the parser
/// (`frc_parser::MAX_NESTING_DEPTH`) is reached long before the stack is
/// exhausted: the deepest accepted input (2048 nested blocks) was measured
/// to need less than 16 MiB in a test-profile build, so there is a factor
/// of four in reserve.
pub const COMPILER_STACK_SIZE: usize = 64 * 1024 * 1024;

/// A job that panicked (an internal compiler error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobPanic {
    /// The panic message.
    pub message: String,
    /// `file:line:column` of the panic, when known.
    pub location: Option<String>,
}

impl JobPanic {
    /// The same panic, with `context` in front of the message (for
    /// example the function whose code generation panicked).
    #[must_use]
    pub fn context(mut self, context: impl std::fmt::Display) -> Self {
        self.message = format!("{context}: {}", self.message);
        self
    }

    /// Continue the panic on the current thread, as if the job had run
    /// here: a surrounding [`catch`] gets this very `JobPanic` (message and
    /// original location intact, nothing printed); without one, the panic
    /// goes to the regular panic hook with the message and the original
    /// location in its text.
    pub fn resume(self) -> ! {
        if CAPTURING.try_with(Cell::get).unwrap_or(false) {
            panic::resume_unwind(Box::new(self))
        }
        panic!("{self}")
    }
}

impl std::fmt::Display for JobPanic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.location {
            Some(l) => write!(f, "{} (at {l})", self.message),
            None => f.write_str(&self.message),
        }
    }
}

thread_local! {
    /// Set while the current thread runs a job whose panic is captured.
    static CAPTURING: Cell<bool> = const { Cell::new(false) };
    /// Location of the last captured panic on this thread.
    static LOCATION: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Install (once per process) a panic hook that stays silent for threads
/// that capture their panics and defers to the previous hook otherwise.
fn install_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if CAPTURING.try_with(Cell::get).unwrap_or(false) {
                let location = info.location().map(ToString::to_string);
                let _ = LOCATION.try_with(|l| *l.borrow_mut() = location);
            } else {
                previous(info);
            }
        }));
    });
}

/// Run `f`, turning a panic into a [`JobPanic`] without printing anything.
pub fn catch<T>(f: impl FnOnce() -> T) -> Result<T, JobPanic> {
    install_hook();
    let was = CAPTURING.with(|c| c.replace(true));
    let r = panic::catch_unwind(AssertUnwindSafe(f));
    CAPTURING.with(|c| c.set(was));
    r.map_err(|payload| {
        let location = LOCATION.with(|l| l.borrow_mut().take());
        // A panic of a nested job that was resumed on this thread.
        let payload = match payload.downcast::<JobPanic>() {
            Ok(inner) => return *inner,
            Err(other) => other,
        };
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic with a non-string payload".to_string());
        JobPanic { message, location }
    })
}

/// Number of jobs used when the user does not pass `--jobs`.
pub fn default_jobs() -> usize {
    std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)
}

/// Run jobs `0..count` on up to `jobs` threads; `result[i]` belongs to job
/// `i`. `jobs` is clamped to `1..=count`.
///
/// Every job runs exactly once, also after another job has failed or
/// panicked, so the result does not depend on `jobs` or on scheduling.
///
/// This is [`Threads::run_workers`] with a budget of its own; use a shared
/// [`Threads`] when the jobs are parallel inside as well.
///
/// # Errors
/// Fails only when not a single worker thread could be started. When some
/// workers start and a later one does not, the started ones do all the
/// work (fewer threads, same result).
pub fn run_ordered<T, F>(count: usize, jobs: usize, f: F) -> std::io::Result<Vec<Result<T, JobPanic>>>
where
    T: Send,
    F: Fn(usize) -> T + Sync,
{
    Threads::new(jobs).run_workers(count, f)
}

/// A budget of threads shared by everything that runs in parallel during
/// one build. Clones share the budget.
///
/// Every thread that works holds one token of the budget: the thread that
/// created it, each worker of [`run_workers`](Self::run_workers) and each
/// helper of [`run_here`](Self::run_here). Workers are started even when
/// the budget is exhausted elsewhere (a unit has to be compiled by
/// someone); helpers only from tokens that are free at that moment. A
/// thread that waits for its workers lends them its own token.
#[derive(Debug, Clone)]
pub struct Threads {
    shared: Arc<Shared>,
}

#[derive(Debug)]
struct Shared {
    limit: usize,
    /// Tokens nobody holds. Negative while a worker that had to start
    /// runs on a token another level is still holding.
    free: AtomicIsize,
}

/// One token of the budget, returned when dropped.
struct Token<'a>(&'a Threads);

impl Drop for Token<'_> {
    fn drop(&mut self) {
        self.0.give(1);
    }
}

/// The token of a thread that waits: lent while this exists, taken back
/// when dropped.
struct Lent<'a>(&'a Threads);

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        self.0.shared.free.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Default for Threads {
    /// One thread: everything runs on the calling thread.
    fn default() -> Self {
        Self::new(1)
    }
}

impl Threads {
    /// A budget of `limit` threads (at least one). The calling thread is
    /// the first of them.
    pub fn new(limit: usize) -> Self {
        let limit = limit.max(1);
        Self { shared: Arc::new(Shared { limit, free: AtomicIsize::new(limit as isize - 1) }) }
    }

    /// The largest number of threads that work at the same time.
    pub fn limit(&self) -> usize {
        self.shared.limit
    }

    /// Tokens that are free right now (for tests and statistics; another
    /// thread may take them at any moment).
    pub fn free(&self) -> usize {
        usize::try_from(self.shared.free.load(Ordering::SeqCst)).unwrap_or(0)
    }

    /// Take up to `want` free tokens; returns how many.
    fn take(&self, want: usize) -> usize {
        let mut got = 0;
        let _ = self.shared.free.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |free| {
            got = want.min(usize::try_from(free).unwrap_or(0));
            Some(free - got as isize)
        });
        got
    }

    fn give(&self, n: usize) {
        self.shared.free.fetch_add(n as isize, Ordering::SeqCst);
    }

    /// Run jobs `0..count` on worker threads while the calling thread
    /// waits; `result[i]` belongs to job `i`. Up to `limit` workers, fewer
    /// when there are fewer jobs or when other threads hold tokens (never
    /// fewer than one). A worker returns its token when it runs out of
    /// jobs, so the jobs still running can use it for their helpers.
    ///
    /// Every job runs exactly once, also after another job has failed or
    /// panicked, so the result does not depend on the number of workers or
    /// on scheduling.
    ///
    /// # Errors
    /// Fails only when not a single worker thread could be started. When
    /// some workers start and a later one does not, the started ones do
    /// all the work (fewer threads, same result).
    pub fn run_workers<T, F>(&self, count: usize, f: F) -> std::io::Result<Vec<Result<T, JobPanic>>>
    where
        T: Send,
        F: Fn(usize) -> T + Sync,
    {
        if count == 0 {
            return Ok(Vec::new());
        }
        // The calling thread only waits: its token goes to the workers.
        self.give(1);
        let lent = Lent(self);
        let mut workers = self.take(count);
        if workers == 0 {
            // Someone took the lent token in between; one worker has to
            // run anyway.
            self.shared.free.fetch_sub(1, Ordering::SeqCst);
            workers = 1;
        }
        let slots: Mutex<Vec<Option<Result<T, JobPanic>>>> = Mutex::new((0..count).map(|_| None).collect());
        let next = AtomicUsize::new(0);
        let mut spawn_error = None;
        std::thread::scope(|s| {
            for w in 0..workers {
                let spawned = std::thread::Builder::new().name(format!("frcc-worker-{w}")).stack_size(COMPILER_STACK_SIZE).spawn_scoped(s, || {
                    let _token = Token(self);
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= count {
                            break;
                        }
                        let r = catch(|| f(i));
                        slots.lock().unwrap_or_else(PoisonError::into_inner)[i] = Some(r);
                    }
                });
                if let Err(e) = spawned {
                    // The tokens of the workers that never started.
                    self.give(workers - w);
                    if w == 0 {
                        spawn_error = Some(e);
                    }
                    break;
                }
            }
        });
        drop(lent);
        if let Some(e) = spawn_error {
            return Err(e);
        }
        let slots = slots.into_inner().unwrap_or_else(PoisonError::into_inner);
        Ok(slots.into_iter().map(|r| r.expect("a started worker runs every job")).collect())
    }

    /// Run jobs `0..count` on the calling thread and, when the budget has
    /// free tokens, on helper threads next to it: at most `max_threads`
    /// threads in total, the caller included. Returns the results in job
    /// order and the number of threads that were used.
    ///
    /// With no free token (a budget of one thread, or all tokens held by
    /// other units) no thread is started and the jobs run in order on the
    /// calling thread, exactly like a plain loop.
    ///
    /// Each thread owns one `S` made by `init`, passed to every job it
    /// runs (scratch buffers, a compilation context). After a job panics,
    /// the thread drops its state and makes a new one for its next job.
    ///
    /// Every job runs exactly once, also after another job has panicked,
    /// so the result does not depend on the number of threads or on
    /// scheduling. A helper that cannot be started is simply missing.
    pub fn run_here<S, T, I, F>(&self, count: usize, max_threads: usize, init: I, f: F) -> (Vec<Result<T, JobPanic>>, usize)
    where
        T: Send,
        I: Fn() -> S + Sync,
        F: Fn(&mut S, usize) -> T + Sync,
    {
        let slots: Mutex<Vec<Option<Result<T, JobPanic>>>> = Mutex::new((0..count).map(|_| None).collect());
        let next = AtomicUsize::new(0);
        let work = || {
            let mut state: Option<S> = None;
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= count {
                    break;
                }
                let r = catch(|| f(state.get_or_insert_with(&init), i));
                if r.is_err() {
                    state = None;
                }
                slots.lock().unwrap_or_else(PoisonError::into_inner)[i] = Some(r);
            }
        };
        let helpers = self.take(max_threads.min(count).saturating_sub(1));
        let mut started = 0;
        if helpers == 0 {
            work();
        } else {
            std::thread::scope(|s| {
                for h in 0..helpers {
                    let spawned = std::thread::Builder::new().name(format!("frcc-helper-{h}")).stack_size(COMPILER_STACK_SIZE).spawn_scoped(s, || {
                        let _token = Token(self);
                        work();
                    });
                    if spawned.is_err() {
                        self.give(helpers - h);
                        break;
                    }
                    started += 1;
                }
                work();
            });
        }
        let slots = slots.into_inner().unwrap_or_else(PoisonError::into_inner);
        (slots.into_iter().map(|r| r.expect("the calling thread runs every job")).collect(), started + 1)
    }

    /// [`run_here`](Self::run_here) for jobs of known size: job `i` has
    /// `weights[i]` units of work (for example the instructions of a
    /// function). One thread is used per `per_thread` units of work in
    /// total (at least one, never more than there are jobs or free
    /// tokens), and when there may be helpers the threads take the largest
    /// jobs first, so that one big job runs next to the small ones instead
    /// of alone at the end. With a budget of one thread the jobs run in
    /// index order on the calling thread.
    ///
    /// The results are in index order whatever order the jobs ran in.
    pub fn run_weighted<S, T, I, F>(&self, weights: &[usize], per_thread: usize, init: I, f: F) -> (Vec<Result<T, JobPanic>>, usize)
    where
        T: Send,
        I: Fn() -> S + Sync,
        F: Fn(&mut S, usize) -> T + Sync,
    {
        let work: usize = weights.iter().sum();
        let max_threads = (work / per_thread.max(1)).max(1);
        let mut order: Vec<usize> = (0..weights.len()).collect();
        if self.limit() > 1 && max_threads > 1 {
            order.sort_by_key(|&i| (std::cmp::Reverse(weights[i]), i));
        }
        let (results, threads) = self.run_here(weights.len(), max_threads, init, |state, job| f(state, order[job]));
        let mut by_index: Vec<Option<Result<T, JobPanic>>> = (0..weights.len()).map(|_| None).collect();
        for (job, r) in results.into_iter().enumerate() {
            by_index[order[job]] = Some(r);
        }
        (by_index.into_iter().map(|r| r.expect("every index was a job")).collect(), threads)
    }
}

/// Run `f` on a new thread with [`COMPILER_STACK_SIZE`] bytes of stack and
/// wait for it. A panic in `f` is reported by the regular panic hook and
/// returned as `Ok(Err(_))`.
///
/// # Errors
/// Fails when the thread cannot be started.
pub fn run_on_compiler_stack<T, F>(f: F) -> std::io::Result<std::thread::Result<T>>
where
    T: Send,
    F: FnOnce() -> T + Send,
{
    std::thread::scope(|s| Ok(std::thread::Builder::new().name("frcc".to_string()).stack_size(COMPILER_STACK_SIZE).spawn_scoped(s, f)?.join()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    #[test]
    fn results_are_in_job_order_for_every_job_count() {
        for jobs in [1, 2, 3, 8, 64] {
            // Later jobs finish first.
            let r = run_ordered(24, jobs, |i| {
                std::thread::sleep(Duration::from_millis(((24 - i) % 5) as u64));
                i * i
            })
            .unwrap();
            let values: Vec<usize> = r.into_iter().map(Result::unwrap).collect();
            assert_eq!(values, (0..24).map(|i| i * i).collect::<Vec<_>>(), "jobs = {jobs}");
        }
    }

    #[test]
    fn every_job_runs_exactly_once() {
        let calls: Vec<AtomicUsize> = (0..100).map(|_| AtomicUsize::new(0)).collect();
        let r = run_ordered(100, 7, |i| calls[i].fetch_add(1, Ordering::SeqCst)).unwrap();
        assert_eq!(r.len(), 100);
        assert!(calls.iter().all(|c| c.load(Ordering::SeqCst) == 1));
    }

    #[test]
    fn no_jobs_is_not_an_error() {
        let r = run_ordered(0, 4, |i| i).unwrap();
        assert!(r.is_empty());
    }

    #[test]
    fn a_panicking_job_does_not_stop_the_others() {
        for jobs in [1, 4] {
            let r = run_ordered(10, jobs, |i| {
                assert!(i % 3 != 1, "job {i} failed");
                i
            })
            .unwrap();
            for (i, r) in r.iter().enumerate() {
                if i % 3 == 1 {
                    let p = r.as_ref().unwrap_err();
                    assert_eq!(p.message, format!("job {i} failed"));
                    let loc = p.location.as_deref().expect("location captured");
                    // (`file!()` uses the host's separators.)
                    assert!(loc.replace('\\', "/").contains("frc-parallel/src/lib.rs"), "{loc}");
                } else {
                    assert_eq!(r.as_ref().unwrap(), &i);
                }
            }
        }
    }

    #[test]
    fn the_worker_survives_a_panic_and_takes_the_next_job() {
        // One worker: jobs after the panicking one must still run.
        let r = run_ordered(3, 1, |i| {
            if i == 0 {
                panic!("first");
            }
            std::thread::current().name().map(str::to_string)
        })
        .unwrap();
        assert!(r[0].is_err());
        assert_eq!(r[1].as_ref().unwrap().as_deref(), Some("frcc-worker-0"));
        assert_eq!(r[2].as_ref().unwrap().as_deref(), Some("frcc-worker-0"));
    }

    #[test]
    fn panic_payload_kinds_are_reported() {
        let s = catch(|| panic!("static str")).map(|()| ()).unwrap_err();
        assert_eq!(s.message, "static str");
        let f = catch(|| panic!("formatted {}", 7)).map(|()| ()).unwrap_err();
        assert_eq!(f.message, "formatted 7");
        let o = catch(|| std::panic::panic_any(42_u8)).map(|()| ()).unwrap_err();
        assert_eq!(o.message, "panic with a non-string payload");
        assert!(format!("{s}").starts_with("static str (at "));
        // Nothing is left behind for the next job on this thread.
        assert_eq!(catch(|| 5), Ok(5));
    }

    #[test]
    fn workers_have_the_compiler_stack() {
        // 16 MiB of live stack: more than a default thread (2 MiB) or the
        // usual main thread (8 MiB) can hold.
        fn deep(n: usize) -> usize {
            let pad = [n as u8; 4096];
            if n == 0 {
                usize::from(pad[0])
            } else {
                deep(n - 1) + usize::from(std::hint::black_box(pad)[17] == 255)
            }
        }
        let r = run_ordered(2, 2, |_| deep(4096)).unwrap();
        assert!(r.iter().all(Result::is_ok));
        let on_main = run_on_compiler_stack(|| deep(4096)).unwrap();
        assert!(on_main.is_ok());
    }

    /// Counts threads that are inside a job at the same time.
    struct Gauge {
        now: AtomicUsize,
        peak: AtomicUsize,
    }

    impl Gauge {
        fn new() -> Self {
            Self { now: AtomicUsize::new(0), peak: AtomicUsize::new(0) }
        }

        fn work(&self, ms: u64) {
            let n = self.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(n, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(ms));
            self.now.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn run_here_returns_results_in_job_order_for_every_budget() {
        for limit in [1, 2, 3, 8, 64] {
            let threads = Threads::new(limit);
            let (r, used) = threads.run_here(
                40,
                usize::MAX,
                || (),
                |(), i| {
                    std::thread::sleep(Duration::from_millis(((40 - i) % 4) as u64));
                    i * 3
                },
            );
            let values: Vec<usize> = r.into_iter().map(Result::unwrap).collect();
            assert_eq!(values, (0..40).map(|i| i * 3).collect::<Vec<_>>(), "limit = {limit}");
            assert_eq!(used, limit.min(40), "limit = {limit}");
            assert_eq!(threads.free(), limit - 1, "all tokens are back, limit = {limit}");
        }
    }

    #[test]
    fn a_budget_of_one_runs_everything_on_the_calling_thread_in_order() {
        let me = std::thread::current().id();
        let order = Mutex::new(Vec::new());
        let (r, used) = Threads::default().run_here(
            20,
            usize::MAX,
            || (),
            |(), i| {
                order.lock().unwrap().push(i);
                std::thread::current().id()
            },
        );
        assert_eq!(used, 1);
        assert!(r.iter().all(|t| *t.as_ref().unwrap() == me));
        assert_eq!(*order.lock().unwrap(), (0..20).collect::<Vec<_>>());
    }

    #[test]
    fn run_here_respects_max_threads_and_the_job_count() {
        let threads = Threads::new(8);
        let gauge = Gauge::new();
        let (_, used) = threads.run_here(30, 3, || (), |(), _| gauge.work(2));
        assert_eq!(used, 3);
        assert!(gauge.peak.load(Ordering::SeqCst) <= 3);
        let (_, used) = threads.run_here(2, usize::MAX, || (), |(), _| ());
        assert_eq!(used, 2);
        let (r, used) = threads.run_here(0, usize::MAX, || (), |(), i| i);
        assert!(r.is_empty());
        assert_eq!(used, 1);
        let (_, used) = threads.run_here(1, usize::MAX, || (), |(), _| std::thread::current().name().map(str::to_string));
        assert_eq!(used, 1);
        assert_eq!(threads.free(), 7);
    }

    #[test]
    fn each_thread_has_its_own_state_and_gets_a_new_one_after_a_panic() {
        let made = AtomicUsize::new(0);
        for limit in [1, 4] {
            made.store(0, Ordering::SeqCst);
            let threads = Threads::new(limit);
            let (r, used) = threads.run_here(
                12,
                usize::MAX,
                || {
                    made.fetch_add(1, Ordering::SeqCst);
                    Vec::<usize>::new()
                },
                |seen, i| {
                    seen.push(i);
                    assert!(i != 5, "job five");
                    // A state never holds a job that panicked before it.
                    assert!(!seen[..seen.len() - 1].contains(&5), "state survived a panic");
                    seen.len()
                },
            );
            for (i, r) in r.iter().enumerate() {
                if i == 5 {
                    assert_eq!(r.as_ref().unwrap_err().message, "job five");
                } else {
                    assert!(r.is_ok(), "job {i}: {r:?}");
                }
            }
            // One state per thread that ran a job, plus the one replaced
            // after the panic (unless job five was that thread's last).
            let made = made.load(Ordering::SeqCst);
            assert!(made >= 1 && made <= used + 1, "{made} states for {used} threads");
            if limit == 1 {
                assert_eq!(made, 2);
                // Jobs 0..=4 share a state, 6.. the next one.
                assert_eq!(*r[4].as_ref().unwrap(), 5);
                assert_eq!(*r[6].as_ref().unwrap(), 1);
            }
        }
    }

    #[test]
    fn nested_levels_never_run_more_threads_than_the_budget() {
        for (limit, units) in [(1, 3), (2, 5), (4, 2), (4, 4), (6, 9), (3, 1)] {
            let threads = Threads::new(limit);
            let gauge = Gauge::new();
            let r = threads
                .run_workers(units, |u| {
                    gauge.work(1);
                    // Units of different length: the later ones find the
                    // tokens of workers that are done.
                    let (inner, used) = threads.run_here(6 + 10 * u, usize::MAX, || (), |(), _| gauge.work(1));
                    assert!(inner.iter().all(Result::is_ok));
                    used
                })
                .unwrap();
            let peak = gauge.peak.load(Ordering::SeqCst);
            assert!(peak <= limit, "limit {limit}, units {units}: {peak} threads at once");
            assert!(r.iter().all(|used| *used.as_ref().unwrap() <= limit));
            assert_eq!(threads.free(), limit - 1, "limit {limit}, units {units}");
        }
    }

    #[test]
    fn a_single_unit_gets_the_whole_budget_for_its_helpers() {
        let threads = Threads::new(5);
        let r = threads.run_workers(1, |_| threads.run_here(50, usize::MAX, || (), |(), _| std::thread::sleep(Duration::from_millis(1))).1).unwrap();
        assert_eq!(*r[0].as_ref().unwrap(), 5);
        // As many units as threads: nothing is left for helpers while all
        // units are running.
        let gate = std::sync::Barrier::new(3);
        let threads = Threads::new(3);
        let r = threads
            .run_workers(3, |_| {
                gate.wait();
                let used = threads.run_here(8, usize::MAX, || (), |(), _| ()).1;
                // Keep this worker's token until the others have asked.
                std::thread::sleep(Duration::from_millis(30));
                used
            })
            .unwrap();
        assert!(r.iter().all(|used| *used.as_ref().unwrap() == 1), "{r:?}");
    }

    #[test]
    fn a_resumed_job_panic_keeps_its_message_and_location() {
        // Inside a capturing job: the outer `catch` gets the inner panic.
        let outer = catch(|| {
            let (r, _) = Threads::new(3).run_here(4, usize::MAX, || (), |(), i| assert!(i != 2, "inner {i}"));
            let first = r.into_iter().find_map(Result::err).unwrap();
            first.context("in function 'f'").resume()
        })
        .map(|()| ())
        .unwrap_err();
        assert_eq!(outer.message, "in function 'f': inner 2");
        assert!(outer.location.as_deref().is_some_and(|l| l.contains("lib.rs")), "{outer:?}");
        // Outside: an ordinary panic whose text has both.
        let inner = JobPanic { message: "boom".into(), location: Some("a.rs:1:2".into()) };
        let payload = std::thread::spawn(move || inner.resume()).join().unwrap_err();
        assert_eq!(payload.downcast_ref::<String>().map(String::as_str), Some("boom (at a.rs:1:2)"));
    }

    #[test]
    fn weighted_jobs_come_back_in_index_order_and_start_with_the_largest() {
        let weights = [10, 2000, 3000, 4000, 5, 9000, 7000];
        let started = |threads: &Threads| {
            let order = Mutex::new(Vec::new());
            let (r, used) = threads.run_weighted(&weights, 1000, || (), |(), i| {
                order.lock().unwrap().push(i);
                i * 2
            });
            assert_eq!(r.into_iter().map(Result::unwrap).collect::<Vec<_>>(), (0..7).map(|i| i * 2).collect::<Vec<_>>());
            (order.into_inner().unwrap(), used)
        };
        // One thread: index order.
        assert_eq!(started(&Threads::new(1)), ((0..7).collect(), 1));
        // More threads: every job once, in some order, on up to
        // min(budget, jobs, work / per_thread) threads.
        let (mut order, used) = started(&Threads::new(4));
        assert_eq!(used, 4);
        order.sort_unstable();
        assert_eq!(order, (0..7).collect::<Vec<_>>());
        assert_eq!(Threads::new(64).run_weighted(&weights, 1000, || (), |(), _| ()).1, 7);
        assert_eq!(Threads::new(64).run_weighted(&weights, 10_000, || (), |(), _| ()).1, 2);
        assert_eq!(Threads::new(64).run_weighted(&weights, 1_000_000, || (), |(), _| ()).1, 1);
        // A budget with helpers that are all busy: this thread alone,
        // largest first.
        let budget = Threads::new(3);
        let done = std::sync::atomic::AtomicBool::new(false);
        let (r, _) = budget.run_here(3, 3, || (), |(), job| {
            if job == 0 {
                let order = started(&budget).0;
                done.store(true, Ordering::SeqCst);
                return Some(order);
            }
            while !done.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            None
        });
        assert_eq!(r[0].as_ref().unwrap().as_deref(), Some(&[5, 6, 3, 2, 1, 0, 4][..]));
        // No jobs.
        let (r, used) = Threads::new(4).run_weighted(&[], 1, || (), |(), i| i);
        assert!(r.is_empty());
        assert_eq!(used, 1);
    }
}
