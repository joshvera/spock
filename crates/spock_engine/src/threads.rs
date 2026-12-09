//! Threads, where there are any: wasm has none (RFD0011), so there a search has one worker,
//! and a check runs on the thread that asks for it.
//!
//! A search with one worker runs it on the coordinator's thread, which does the worker's part
//! of each task itself, in the order a worker thread would: the same path on every target, so
//! the native tests at one worker run the code wasm runs.

/// Whether this build can start threads.
pub(crate) const THREADS: bool = !cfg!(target_family = "wasm");

/// How many of `workers` workers a search runs: all of them, or one without threads.
pub(crate) fn workers(workers: usize) -> usize {
    if THREADS { workers.clamp(1, 255) } else { 1 }
}

/// Whether a search with `workers` workers runs its one worker on the coordinator's thread.
pub(crate) fn inline(workers: usize) -> bool {
    workers == 1
}

/// How many meet at the workers' barriers: every worker and the coordinator, or only the
/// coordinator, when it runs the one worker itself.
pub(crate) fn parties(workers: usize) -> usize {
    if inline(workers) { 1 } else { workers + 1 }
}

/// The stack a spec's deep recursion runs on: a check's, a trace's and a trace session's.
const BIG_STACK: usize = 256 << 20;

/// Runs `f` on a big stack, for a spec's deep recursion, and catches its panic, a bug in the
/// engine, for the check to report. Without threads it runs on this thread's stack, and a
/// panic aborts.
pub(crate) fn on_big_stack<R: Send>(f: impl FnOnce() -> R + Send) -> std::thread::Result<R> {
    if !THREADS {
        return Ok(f());
    }
    // A test's injected failure goes with the search to its thread.
    #[cfg(test)]
    let fail_grow = tests::FAIL_GROW.get();
    let f = move || {
        #[cfg(test)]
        tests::FAIL_GROW.set(fail_grow);
        f()
    };
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .stack_size(BIG_STACK)
            .spawn_scoped(s, f)
            .expect("a thread")
            .join()
    })
}

/// A trace session's call found no big stack to run on, and couldn't map one: the operating
/// system's error.
#[derive(Debug)]
// In wasm, where calls run on the caller's stack, there is always one.
#[cfg_attr(target_family = "wasm", allow(dead_code))]
pub(crate) struct NoStack(std::io::Error);

impl std::fmt::Display for NoStack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mib = BIG_STACK >> 20;
        write!(f, "can't map the {mib} MiB stack a trace session's calls run on: {}", self.0)
    }
}

/// The big stack kept for the next call of [`on_session_stack`].
#[cfg(not(target_family = "wasm"))]
static KEPT: std::sync::Mutex<Option<corosensei::stack::DefaultStack>> =
    std::sync::Mutex::new(None);

/// Runs `f` on a big stack, on the caller's thread, and resumes its panic there: a trace
/// session's calls, one for each event pushed. One stack is kept for the next call, of any
/// session, where [`on_big_stack`] starts a thread for each call, which took 25 µs (P3). A
/// call while another runs maps a stack of its own, which takes about as long, and unmaps it
/// after. So a session holds no stack between its calls, and the stacks' memory grows with
/// the calls running at once, as the threads' did, not with the sessions open. `Err` if none
/// is kept and none can be mapped. Without threads (wasm), `f` runs on the caller's stack.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn on_session_stack<R>(f: impl FnOnce() -> R) -> Result<R, NoStack> {
    use std::sync::PoisonError;
    #[cfg(test)]
    if tests::NO_STACK.get() {
        return Err(NoStack(std::io::ErrorKind::OutOfMemory.into()));
    }
    let kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner).take();
    let mut stack = match kept {
        Some(stack) => stack,
        None => {
            #[cfg(test)]
            tests::MAPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            corosensei::stack::DefaultStack::new(BIG_STACK).map_err(NoStack)?
        }
    };
    // A panic unwinds past here, and unmaps the stack it ran on.
    let result = corosensei::on_stack(&mut stack, f);
    // Kept, unless another call's stack is: then unmapped.
    KEPT.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert(stack);
    Ok(result)
}

#[cfg(target_family = "wasm")]
pub(crate) fn on_session_stack<R>(f: impl FnOnce() -> R) -> Result<R, NoStack> {
    Ok(f())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::on_session_stack;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use std::sync::{Barrier, Mutex, PoisonError};

    thread_local! {
        /// Whether this thread's session calls find no stack kept and can't map one.
        pub(crate) static NO_STACK: Cell<bool> = const { Cell::new(false) };
        /// Whether the searches this thread starts fail to grow their tables, as when memory
        /// runs out.
        pub(crate) static FAIL_GROW: Cell<bool> = const { Cell::new(false) };
    }

    /// Held by the tests that use the kept stack, so that no other takes it meanwhile.
    pub(crate) static KEPT_STACK: Mutex<()> = Mutex::new(());

    /// How many stacks the calls have mapped.
    pub(crate) static MAPPED: AtomicUsize = AtomicUsize::new(0);

    /// Where a call's frame is on the stack it runs on.
    #[inline(never)]
    fn frame() -> usize {
        let local = 0u8;
        std::hint::black_box(&local) as *const u8 as usize
    }

    /// Whether two frames are on one stack: frames near a stack's top are a few bytes apart,
    /// and those on two stacks of 256 MiB at least that far.
    fn one_stack(a: usize, b: usize) -> bool {
        a.abs_diff(b) < 1 << 20
    }

    #[test]
    fn a_call_runs_on_the_stack_the_one_before_it_ran_on() {
        let _kept = KEPT_STACK.lock().unwrap_or_else(PoisonError::into_inner);
        let first = on_session_stack(frame).expect("a stack");
        assert!(!one_stack(first, frame()), "the call ran on the caller's stack");
        let mapped = MAPPED.load(Relaxed);
        for _ in 0..100 {
            assert!(one_stack(on_session_stack(frame).expect("a stack"), first));
        }
        assert_eq!(MAPPED.load(Relaxed), mapped, "a call mapped a stack, with one kept");
    }

    #[test]
    fn calls_at_once_run_on_stacks_of_their_own() {
        let _kept = KEPT_STACK.lock().unwrap_or_else(PoisonError::into_inner);
        let all_in = Barrier::new(3);
        let frames: Vec<usize> = std::thread::scope(|s| {
            let calls: Vec<_> = (0..3)
                .map(|_| s.spawn(|| on_session_stack(|| (all_in.wait(), frame()).1)))
                .collect();
            calls.into_iter().map(|call| call.join().expect("a call").expect("a stack")).collect()
        });
        for (i, a) in frames.iter().enumerate() {
            for b in &frames[i + 1..] {
                assert!(!one_stack(*a, *b), "two calls at once on one stack");
            }
        }
        // One of their stacks is kept for the next call.
        let mapped = MAPPED.load(Relaxed);
        let next = on_session_stack(frame).expect("a stack");
        assert!(frames.iter().any(|f| one_stack(*f, next)));
        assert_eq!(MAPPED.load(Relaxed), mapped, "the next call mapped a stack");
    }

    #[test]
    fn a_panic_on_the_stack_is_resumed_on_the_caller() {
        let _kept = KEPT_STACK.lock().unwrap_or_else(PoisonError::into_inner);
        let panic = std::panic::catch_unwind(|| on_session_stack(|| -> u8 { panic!("a bug") }));
        let payload = panic.expect_err("the panic came back");
        assert_eq!(payload.downcast_ref::<&str>(), Some(&"a bug"));
        assert_eq!(on_session_stack(|| 7).expect("a stack"), 7);
    }

    #[test]
    fn no_stack_is_an_error_that_names_it() {
        NO_STACK.set(true);
        let error = on_session_stack(|| ()).expect_err("no stack");
        NO_STACK.set(false);
        let message = error.to_string();
        assert!(
            message.starts_with("can't map the 256 MiB stack a trace session's calls run on: ")
        );
    }
}
