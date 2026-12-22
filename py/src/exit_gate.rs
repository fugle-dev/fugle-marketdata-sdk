//! Keeps the SDK's own threads out of Python once the program is exiting
//! (#395).
//!
//! A thread CPython did not create crashes the process if it attaches to the
//! interpreter while that is being finalized: SIGSEGV on 3.14, `Fatal Python
//! error` on earlier versions. pyo3's own check is compiled out of an
//! abi3-py38 build, and could not close the gap between checking and
//! attaching anyway.
//!
//! So an `atexit` handler, which runs before finalization starts, closes a
//! gate that those threads pass on their way into Python, and waits for the
//! ones already inside. Code that can run on such a thread goes through:
//!
//! - [`attach`] instead of `Python::attach` / `Python::try_attach`;
//! - [`future_into_py`] instead of `pyo3_async_runtimes::tokio::future_into_py`,
//!   which attaches on a runtime thread to resolve its awaitable;
//! - [`spawn_wait`] for a blocking-pool task that attaches now and then.

use pyo3::prelude::*;
use pyo3_async_runtimes::generic::{self, ContextExt, Runtime};
use pyo3_async_runtimes::tokio::get_runtime;
use pyo3_async_runtimes::TaskLocals;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// How long exiting waits for threads that are running Python code, such as
/// a callback. Capped because a callback may be waiting for something that
/// never comes, the main thread included.
const EXIT_WAIT: Duration = Duration::from_secs(1);

static GATE: Gate = Gate::new();

tokio::task_local! {
    /// Set in work started after the gate closed: an `atexit` handler that
    /// runs after ours may be waiting for it, and finalization cannot start
    /// before that handler returns.
    static LATE: bool;
    static TASK_LOCALS: TaskLocals;
}

struct Gate {
    closed: AtomicBool,
    inside: AtomicUsize,
}

/// A thread that passed the gate, until dropped.
struct Inside<'a>(&'a Gate);

impl Drop for Inside<'_> {
    fn drop(&mut self) {
        self.0.inside.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Gate {
    const fn new() -> Self {
        Self { closed: AtomicBool::new(false), inside: AtomicUsize::new(0) }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// `None` once the gate is closed, unless `late`. Counted before looking,
    /// while `close` closes before counting: one of the two sees the other.
    fn enter(&self, late: bool) -> Option<Inside<'_>> {
        self.inside.fetch_add(1, Ordering::SeqCst);
        let inside = Inside(self);
        (late || !self.is_closed()).then_some(inside)
    }

    /// Close the gate and wait up to `timeout` for the threads inside to
    /// leave. Whether they all did.
    fn close(&self, timeout: Duration) -> bool {
        self.closed.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + timeout;
        while self.inside.load(Ordering::SeqCst) > 0 {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }
}

/// Whether the program is exiting: Python's `atexit` handlers have started
/// and ours has run.
pub(crate) fn is_exiting() -> bool {
    GATE.is_closed()
}

/// Whether work started here is started after the gate closed; inherited by
/// the tasks it starts in turn.
fn is_late() -> bool {
    LATE.try_with(|late| *late).unwrap_or_else(|_| is_exiting())
}

/// Run `f` attached to the interpreter, from any thread. `None`, without
/// running it, if this is one of our threads and the program is exiting, or
/// if there is no interpreter.
///
/// A thread that Python knows — it created it, or is running a callback on it
/// — is not held back: CPython handles those itself, and the main thread is
/// the one finalizing.
pub(crate) fn attach<R>(f: impl for<'py> FnOnce(Python<'py>) -> R) -> Option<R> {
    // SAFETY: needs neither the GIL nor an initialized interpreter; the
    // pointer is only compared.
    let known_to_python = unsafe { !pyo3::ffi::PyGILState_GetThisThreadState().is_null() };
    if known_to_python {
        return Python::try_attach(f);
    }
    let late = LATE.try_with(|late| *late).unwrap_or(false);
    let _inside = GATE.enter(late)?;
    Python::try_attach(f)
}

/// `pyo3_async_runtimes::tokio::future_into_py`, on the same runtime, except
/// that an awaitable still pending when the program exits is never resolved.
/// One created after that, in an `atexit` handler, is.
pub(crate) fn future_into_py<F, T>(py: Python<'_>, fut: F) -> PyResult<Bound<'_, PyAny>>
where
    F: Future<Output = PyResult<T>> + Send + 'static,
    T: for<'py> IntoPyObject<'py> + Send + 'static,
{
    generic::future_into_py::<GatedRuntime, F, T>(py, fut)
}

/// Run `f` on the runtime's blocking pool. `f` is not counted as running
/// Python code: it uses [`attach`] for the parts that do.
pub(crate) fn spawn_wait(f: impl FnOnce() + Send + 'static) {
    let late = is_late();
    get_runtime().spawn_blocking(move || LATE.sync_scope(late, f));
}

/// pyo3-async-runtimes' tokio runtime behind the gate.
struct GatedRuntime;

impl Runtime for GatedRuntime {
    type JoinError = tokio::task::JoinError;
    type JoinHandle = tokio::task::JoinHandle<()>;

    fn spawn<F>(fut: F) -> Self::JoinHandle
    where
        F: Future<Output = ()> + Send + 'static,
    {
        get_runtime().spawn(LATE.scope(is_late(), fut))
    }

    /// pyo3-async-runtimes calls this only to attach and resolve an
    /// awaitable, so all of `f` is behind the gate.
    fn spawn_blocking<F>(f: F) -> Self::JoinHandle
    where
        F: FnOnce() + Send + 'static,
    {
        let late = is_late();
        get_runtime().spawn_blocking(move || {
            if let Some(_inside) = GATE.enter(late) {
                f();
            }
        })
    }
}

impl ContextExt for GatedRuntime {
    fn scope<F, R>(locals: TaskLocals, fut: F) -> Pin<Box<dyn Future<Output = R> + Send>>
    where
        F: Future<Output = R> + Send + 'static,
    {
        Box::pin(TASK_LOCALS.scope(locals, fut))
    }

    fn get_task_locals() -> Option<TaskLocals> {
        TASK_LOCALS.try_with(TaskLocals::clone).ok()
    }
}

/// The `atexit` handler. The wait releases the GIL, which the threads it
/// waits for need.
#[pyfunction]
fn _close_exit_gate(py: Python<'_>) {
    py.detach(|| GATE.close(EXIT_WAIT));
}

/// Register the `atexit` handler, when the module is imported.
///
/// `atexit` runs after `threading._shutdown()` has joined the non-daemon
/// threads, so a blocking `connect()` that keeps the program running (#383)
/// gets its callbacks until its connection ends. Handlers run last registered
/// first: those registered after the import still find the gate open.
pub(crate) fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    let handler = wrap_pyfunction!(_close_exit_gate, m)?;
    m.py().import("atexit")?.call_method1("register", (handler,))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_gate_lets_only_late_work_in() {
        let gate = Gate::new();
        assert!(gate.enter(false).is_some());
        assert!(gate.close(Duration::ZERO));
        assert!(gate.enter(false).is_none());
        assert!(gate.enter(true).is_some());
        // Neither a refusal nor a finished entry stays counted.
        assert_eq!(gate.inside.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn close_waits_for_a_thread_inside() {
        let gate = Gate::new();
        std::thread::scope(|s| {
            let inside = gate.enter(false).unwrap();
            s.spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                drop(inside);
            });
            assert!(gate.close(Duration::from_secs(10)));
        });
    }

    #[test]
    fn close_gives_up_after_the_timeout() {
        let gate = Gate::new();
        let _inside = gate.enter(false).unwrap();
        assert!(!gate.close(Duration::from_millis(20)));
    }
}
