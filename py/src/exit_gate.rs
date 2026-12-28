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
//! - [`attach`] instead of `Python::attach` / `Python::try_attach`, or
//!   [`attach_or_err`] inside a future given to [`future_into_py`];
//! - [`future_into_py`] instead of `pyo3_async_runtimes::tokio::future_into_py`,
//!   which attaches on a runtime thread to resolve its awaitable, or
//!   [`coroutine`] / [`coroutine_from`], which are built on it;
//! - [`spawn_wait`] for a blocking-pool task that attaches now and then;
//! - [`pass_or_park`] before a Python thread takes the GIL back in Rust code.
//!
//! The same goes for a daemon thread that is in our code when finalization
//! starts, if that code called Python. Before 3.14 CPython ends such a thread
//! as it asks for the GIL, by unwinding its stack: our frames then release
//! Python objects without the GIL, in an interpreter half torn down. So code
//! that Python calls, and that calls Python functions in turn, does so through
//! [`while_inside`], which the coroutines do on their own. Refused there, it
//! runs no Python code either, but returns to Python, which does what is left
//! to do with none of our frames on the stack (#563).

use pyo3::exceptions::PyRuntimeError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyDict, PyString, PyTuple};
use pyo3::{PyTraverseError, PyVisit};
use pyo3_async_runtimes::generic::{self, ContextExt, Runtime};
use pyo3_async_runtimes::tokio::get_runtime;
use pyo3_async_runtimes::TaskLocals;
use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

/// How long exiting waits for threads that are running Python code, such as
/// a callback. Capped because a callback may be waiting for something that
/// never comes, the main thread included.
const EXIT_WAIT: Duration = Duration::from_secs(1);

static GATE: Gate = Gate::new();

/// The thread that closed the gate, which runs the `atexit` handlers.
static EXIT_THREAD: OnceLock<ThreadId> = OnceLock::new();

tokio::task_local! {
    /// Who started the work a task or blocking-pool closure does; inherited
    /// by the tasks it starts in turn.
    static ORIGIN: Origin;
    static TASK_LOCALS: TaskLocals;
}

thread_local! {
    /// While one of our threads runs Python code through [`attach`].
    static CALLBACK: RefCell<Option<Callback>> = const { RefCell::new(None) };
    /// While this thread is counted inside [`GATE`] by [`while_inside`].
    static WHILE_INSIDE: Cell<bool> = const { Cell::new(false) };
}

/// One run of Python code on one of our threads, a callback usually.
struct Callback {
    /// Whether it is still running; made only if it starts work.
    running: Option<Arc<AtomicBool>>,
}

/// Who started some work, which decides whether it may still enter Python
/// once the gate is closed: only if finalization is sure to wait for it.
#[derive(Clone)]
enum Origin {
    /// Anyone else, a daemon thread with its own event loop included.
    Other,
    /// An `atexit` handler that runs after ours, and may be waiting for it:
    /// finalization cannot start before that handler returns. That holds only
    /// if the handler waits until the awaitable is done or cancels it, which
    /// the README asks for. The gate is that awaitable's own, closed once it
    /// is done; see [`ExitWorkDone`].
    ExitHandler(Arc<Gate>),
    /// A callback, which may be waiting for it, `asyncio.run(...)` say. The
    /// callback is inside the gate, so exiting waits for it, but only while
    /// it runs.
    Callback(Arc<AtomicBool>),
}

impl Origin {
    /// The origin of work started here.
    fn current() -> Self {
        if let Ok(origin) = ORIGIN.try_with(Self::clone) {
            return origin;
        }
        let running = CALLBACK.try_with(|callback| {
            callback.borrow_mut().as_mut().map(|callback| {
                Arc::clone(callback.running.get_or_insert_with(|| Arc::new(AtomicBool::new(true))))
            })
        });
        match running.ok().flatten() {
            Some(running) => Self::Callback(running),
            None if EXIT_THREAD.get() == Some(&std::thread::current().id()) => {
                Self::ExitHandler(Arc::new(Gate::new()))
            }
            None => Self::Other,
        }
    }

    /// The origin of work started here to resolve an awaitable. For an `atexit`
    /// handler it has a gate of its own, even if started by other such work:
    /// neither is to close the other's.
    fn for_new_awaitable() -> Self {
        match Self::current() {
            Self::ExitHandler(_) => Self::ExitHandler(Arc::new(Gate::new())),
            origin => origin,
        }
    }

    /// Close an `atexit` handler's gate once `awaitable`, which this work
    /// resolves, is done.
    ///
    /// Call before anyone waits for `awaitable`, or on its event loop's thread
    /// (as `Deliver` does, to wait again): asyncio runs all callbacks of a done
    /// awaitable in one pass of the loop, and the handler goes on after that.
    fn end_when_done(&self, awaitable: &Bound<'_, PyAny>) -> PyResult<()> {
        if let Self::ExitHandler(gate) = self {
            awaitable.call_method1("add_done_callback", (ExitWorkDone(Arc::clone(gate)),))?;
        }
        Ok(())
    }
}

/// Done callback of an awaitable that an `atexit` handler created. The handler
/// goes on, and may return and let finalization start, as soon as our thread
/// has handed over the result, which is before that thread has left Python; and
/// after a cancellation it has yet to come in. So this runs first, on the
/// handler's thread: no more entering, and wait for those inside to leave. Only
/// for this awaitable's own, which do not run the user's code: a callback that
/// is stuck does not hold the handler up.
#[pyclass(frozen)]
struct ExitWorkDone(Arc<Gate>);

#[pymethods]
impl ExitWorkDone {
    fn __call__(&self, py: Python<'_>, _awaitable: &Bound<'_, PyAny>) {
        let _ = py.detach(|| self.0.close(EXIT_WAIT));
    }
}

/// Marks this thread as running a [`Callback`], until dropped. Does nothing
/// on a thread already destroying its thread-locals: [`attach`] can be reached
/// from a `Drop`, where a panic would abort.
struct RunningCallback;

impl RunningCallback {
    fn start() -> Self {
        let _ = CALLBACK.try_with(|callback| callback.replace(Some(Callback { running: None })));
        Self
    }
}

impl Drop for RunningCallback {
    fn drop(&mut self) {
        if let Ok(Some(Callback { running: Some(running) })) = CALLBACK.try_with(RefCell::take) {
            running.store(false, Ordering::SeqCst);
        }
    }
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

    /// `None` once the gate is closed, unless a callback that is still running
    /// waits for it. Work of an `atexit` handler, which starts after this gate
    /// has closed, passes its own instead.
    ///
    /// Counted before looking, while `close` closes before counting: one of
    /// the two sees the other. Likewise a callback seen running is itself
    /// still counted, so `close` cannot return in between.
    fn enter<'a>(&'a self, origin: &'a Origin) -> Option<Inside<'a>> {
        let gate = match origin {
            Origin::ExitHandler(own) => own,
            _ => self,
        };
        gate.inside.fetch_add(1, Ordering::SeqCst);
        let inside = Inside(gate);
        let awaited = || match origin {
            Origin::Callback(running) => running.load(Ordering::SeqCst),
            _ => false,
        };
        (!gate.closed.load(Ordering::SeqCst) || awaited()).then_some(inside)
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
    // Not `Origin::current()`: this thread is not inside a callback.
    let origin = ORIGIN.try_with(Origin::clone).unwrap_or(Origin::Other);
    let _inside = GATE.enter(&origin)?;
    // Dropped before `_inside`: no longer running, then no longer counted.
    let _callback = RunningCallback::start();
    Python::try_attach(f)
}

/// [`attach`] for the result of a future given to [`future_into_py`]. The error
/// that stands in for `None` is never seen: that awaitable is not resolved
/// either.
pub(crate) fn attach_or_err<R>(
    f: impl for<'py> FnOnce(Python<'py>) -> PyResult<R>,
) -> PyResult<R> {
    attach(f).unwrap_or_else(|| Err(PyRuntimeError::new_err("the program is exiting")))
}

/// For a Python thread that waited detached in Rust code, before it takes the
/// GIL back: hold what this returns until it has. Never returns once the
/// program is exiting: the thread is not to touch the interpreter from then on.
///
/// Taking the GIL back while the interpreter is finalized would not return
/// either: CPython 3.14 hangs the thread, and earlier versions end it, which
/// pyo3-ffi turns into a hang (`HangThread`) before our frames unwind. Parking
/// here does not depend on that, nor on finalization having started.
pub(crate) fn pass_or_park() -> impl Send {
    match GATE.enter(&Origin::Other) {
        Some(inside) => inside,
        None => loop {
            std::thread::park();
        },
    }
}

/// Run `f`, which calls Python code, on a thread that Python called us on, and
/// have the exit wait for it. `None`, without running it, if the program is
/// exiting and would not wait: a daemon thread. The caller then is to run no
/// Python code, nor to drop what `f` holds if that may run some.
pub(crate) fn while_inside<R>(f: impl FnOnce() -> R) -> Option<R> {
    if WHILE_INSIDE.try_with(Cell::get).unwrap_or(false) {
        // The exit waits for us already.
        return Some(f());
    }
    let origin = Origin::current();
    let _inside = GATE.enter(&origin)?;
    // An `atexit` handler's work is counted in a gate of its own.
    let _marked = (!matches!(origin, Origin::ExitHandler(_))).then(MarkedInside::start);
    Some(f())
}

/// Sets [`WHILE_INSIDE`] until dropped.
struct MarkedInside;

impl MarkedInside {
    fn start() -> Self {
        let _ = WHILE_INSIDE.try_with(|inside| inside.set(true));
        Self
    }
}

impl Drop for MarkedInside {
    fn drop(&mut self) {
        let _ = WHILE_INSIDE.try_with(|inside| inside.set(false));
    }
}

/// The event loop as pyo3-async-runtimes gets to see it: what it has the loop
/// call goes through [`while_inside`].
#[pyclass(frozen)]
struct GatedLoop(Py<PyAny>);

#[pymethods]
impl GatedLoop {
    fn create_future<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        self.0.bind(py).call_method0(intern!(py, "create_future"))
    }

    #[pyo3(signature = (callback, *args, **kwargs))]
    fn call_soon_threadsafe<'py>(
        &self,
        py: Python<'py>,
        callback: Py<PyAny>,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let callback = GatedCallback { callback, args: args.clone().unbind() };
        self.0.bind(py).call_method(intern!(py, "call_soon_threadsafe"), (callback,), kwargs)
    }
}

/// A callback that a [`GatedLoop`] was given, for the event loop to call.
#[pyclass(frozen)]
struct GatedCallback {
    callback: Py<PyAny>,
    args: Py<PyTuple>,
}

#[pymethods]
impl GatedCallback {
    fn __call__(&self, py: Python<'_>) -> PyResult<()> {
        while_inside(|| self.callback.bind(py).call1(self.args.bind(py)).map(drop)).unwrap_or(Ok(()))
    }

    /// The loop holds this until it calls it, and the future in `args` holds
    /// the loop.
    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        visit.call(&self.callback)?;
        visit.call(&self.args)
    }
}

/// The result of a future given to [`future_into_py`] that has none: `None` in
/// Python, where `()` would be an empty tuple.
pub(crate) const NONE: Option<()> = None;

/// `pyo3_async_runtimes::tokio::future_into_py`, on the same runtime, except
/// that an awaitable still pending when the program exits is not resolved,
/// unless a running callback created it, or an `atexit` handler after ours.
///
/// Call through [`while_inside`], as [`coroutine_from`] does.
pub(crate) fn future_into_py<F, T>(py: Python<'_>, fut: F) -> PyResult<Bound<'_, PyAny>>
where
    F: Future<Output = PyResult<T>> + Send + 'static,
    T: for<'py> IntoPyObject<'py> + Send + 'static,
{
    let origin = Origin::for_new_awaitable();
    let running = generic::get_current_locals::<GatedRuntime>(py)?;
    let event_loop = Bound::new(py, GatedLoop(running.event_loop(py).unbind()))?.into_any();
    let locals = TaskLocals::new(event_loop).with_context(running.context(py));
    let awaitable = ORIGIN.sync_scope(origin.clone(), || {
        generic::future_into_py_with_locals::<GatedRuntime, F, T>(py, locals, fut)
    })?;
    origin.end_when_done(&awaitable)?;
    Ok(awaitable)
}

type StartFn = Box<dyn for<'py> FnOnce(Python<'py>) -> PyResult<Bound<'py, PyAny>> + Send>;

/// What a coroutine from [`coroutine_from`] does when it first runs.
#[pyclass(frozen)]
struct Start(Mutex<Option<StartFn>>);

#[pymethods]
impl Start {
    /// `None`, without starting, on a daemon thread once the program is exiting.
    fn __call__<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        // Taken out, so what it holds is let go of once started.
        let start = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        let start = start.ok_or_else(|| PyRuntimeError::new_err("already started"))?;
        let mut start = Some(start);
        let started = while_inside(|| start.take().map(|start| start(py)));
        // Still there only if refused, with the program exiting: dropping it may
        // free a client, and with it a callback that has a `__del__`.
        std::mem::forget(start);
        started.flatten().transpose()
    }
}

/// A native Python coroutine that runs `start` once it is first run, not
/// before, and then waits for the awaitable `start` returned. `name` is what
/// the "was never awaited" warning calls it.
///
/// Native, for that warning, and because `asyncio.create_task()` and the like
/// take no future (#446).
pub(crate) fn coroutine_from<'py>(
    py: Python<'py>,
    name: &'static str,
    start: impl for<'a> FnOnce(Python<'a>) -> PyResult<Bound<'a, PyAny>> + Send + 'static,
) -> PyResult<Bound<'py, PyAny>> {
    static RUN: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
    let start = Start(Mutex::new(Some(Box::new(start))));
    let coroutine = RUN.import(py, "fugle_marketdata._coroutine", "run")?.call1((start,))?;
    coroutine.setattr(intern!(py, "__qualname__"), PyString::intern(py, name))?;
    Ok(coroutine)
}

/// [`future_into_py`] as a coroutine: `fut` is spawned once it is first run.
pub(crate) fn coroutine<'py, F, T>(
    py: Python<'py>,
    name: &'static str,
    fut: F,
) -> PyResult<Bound<'py, PyAny>>
where
    F: Future<Output = PyResult<T>> + Send + 'static,
    T: for<'a> IntoPyObject<'a> + Send + 'static,
{
    coroutine_from(py, name, move |py| future_into_py(py, fut))
}

/// Run `fut`, which resolves `awaitable`, as a task of its own on the runtime
/// the awaitables run on. It goes on when `awaitable` is cancelled, but if an
/// `atexit` handler created that, no longer enters Python.
pub(crate) fn spawn(
    awaitable: &Bound<'_, PyAny>,
    fut: impl Future<Output = ()> + Send + 'static,
) -> PyResult<()> {
    let origin = Origin::for_new_awaitable();
    origin.end_when_done(awaitable)?;
    get_runtime().spawn(ORIGIN.scope(origin, fut));
    Ok(())
}

/// Run `f`, which resolves `awaitable`, on the runtime's blocking pool. `f` is
/// not counted as running Python code: it uses [`attach`] for the parts that do.
pub(crate) fn spawn_wait(
    awaitable: &Bound<'_, PyAny>,
    f: impl FnOnce() + Send + 'static,
) -> PyResult<()> {
    let origin = Origin::for_new_awaitable();
    origin.end_when_done(awaitable)?;
    get_runtime().spawn_blocking(move || ORIGIN.sync_scope(origin, f));
    Ok(())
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
        get_runtime().spawn(ORIGIN.scope(Origin::current(), fut))
    }

    /// pyo3-async-runtimes calls this only to attach and resolve an
    /// awaitable, so all of `f` is behind the gate.
    fn spawn_blocking<F>(f: F) -> Self::JoinHandle
    where
        F: FnOnce() + Send + 'static,
    {
        let origin = Origin::current();
        get_runtime().spawn_blocking(move || {
            if let Some(_inside) = GATE.enter(&origin) {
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

/// The `os.register_at_fork` handler of a child: the threads counted inside
/// the gate are not in it, apart from the forking thread if that is one of
/// ours, in a callback (#424), or in [`while_inside`]. Left counted, they would
/// hold the child's exit up for [`EXIT_WAIT`].
#[pyfunction]
fn _reset_exit_gate_after_fork() {
    let callback = CALLBACK.try_with(|callback| callback.borrow().is_some()).unwrap_or(false);
    let inside = WHILE_INSIDE.try_with(Cell::get).unwrap_or(false);
    GATE.inside.store(usize::from(callback) + usize::from(inside), Ordering::SeqCst);
}

/// The `atexit` handler. The wait releases the GIL, which the threads it
/// waits for need.
#[pyfunction]
fn _close_exit_gate(py: Python<'_>) {
    let _ = EXIT_THREAD.set(std::thread::current().id());
    // Exiting goes on either way: a callback over the limit is a documented
    // risk, and there is nobody left to report it to.
    let _ = py.detach(|| GATE.close(EXIT_WAIT));
}

/// Register the `atexit` and fork handlers, and `MessageIterator.__anext__`,
/// when the module is imported.
///
/// `atexit` runs after `threading._shutdown()` has joined the non-daemon
/// threads, so a blocking `connect()` that keeps the program running (#383)
/// gets its callbacks until its connection ends. Handlers run last registered
/// first: those registered after the import still find the gate open.
pub(crate) fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    crate::iterator::install_anext(m.py())?;
    let handler = wrap_pyfunction!(_close_exit_gate, m)?;
    m.py().import("atexit")?.call_method1("register", (handler,))?;
    let os = m.py().import("os")?;
    // Not on Windows, which has no `fork`.
    if os.hasattr("register_at_fork")? {
        let kwargs = PyDict::new(m.py());
        kwargs.set_item("after_in_child", wrap_pyfunction!(_reset_exit_gate_after_fork, m)?)?;
        os.call_method("register_at_fork", (), Some(&kwargs))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_gate_lets_only_awaited_work_in() {
        let gate = Gate::new();
        let running = Arc::new(AtomicBool::new(true));
        let callback = Origin::Callback(Arc::clone(&running));
        let own = Arc::new(Gate::new());
        let exit_handler = Origin::ExitHandler(Arc::clone(&own));
        assert!(gate.enter(&Origin::Other).is_some());
        assert!(gate.close(Duration::ZERO));
        assert!(gate.enter(&Origin::Other).is_none());
        assert!(gate.enter(&exit_handler).is_some());
        assert!(gate.enter(&callback).is_some());
        running.store(false, Ordering::SeqCst);
        assert!(gate.enter(&callback).is_none());
        // Closing its own gate waits for neither a stuck callback nor others.
        let stuck = Origin::Callback(Arc::new(AtomicBool::new(true)));
        let inside = gate.enter(&stuck);
        assert!(inside.is_some());
        assert!(own.close(Duration::ZERO));
        assert!(gate.enter(&exit_handler).is_none());
        drop(inside);
        // Neither a refusal nor a finished entry stays counted.
        assert_eq!(gate.inside.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn work_started_by_a_callback_is_awaited_while_it_runs() {
        assert!(matches!(Origin::current(), Origin::Other));
        let running = RunningCallback::start();
        let origin = Origin::current();
        assert!(matches!(origin, Origin::Callback(_)));
        let gate = Gate::new();
        assert!(gate.close(Duration::ZERO));
        assert!(gate.enter(&origin).is_some());
        drop(running);
        assert!(gate.enter(&origin).is_none());
        assert!(matches!(Origin::current(), Origin::Other));
    }

    #[test]
    fn close_waits_for_a_thread_inside() {
        let gate = Gate::new();
        std::thread::scope(|s| {
            let inside = gate.enter(&Origin::Other).unwrap();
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
        let _inside = gate.enter(&Origin::Other).unwrap();
        assert!(!gate.close(Duration::from_millis(20)));
    }
}
