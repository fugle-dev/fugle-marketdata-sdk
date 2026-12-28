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
//! - [`Held`] around a Python object that such code may drop;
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
//!
//! # Letting go of Python objects
//!
//! pyo3 puts an object dropped without the GIL on a list, behind a lock that it
//! also takes whenever a thread attaches. A process forked while a thread adds
//! to that list inherits the lock locked, and waits for it as soon as it
//! enters our code, which is in `os.fork()` itself (#583). A thread that has the
//! GIL does not fork meanwhile, so nothing here drops a Python object without
//! it: that is what [`Held`] is for, and why the awaitables are resolved here
//! and not by pyo3-async-runtimes, which drops three objects per call.

use pyo3::exceptions::PyRuntimeError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyDict, PyString};
use pyo3::IntoPyObjectExt;
use pyo3_async_runtimes::err::RustPanic;
use pyo3_async_runtimes::tokio::get_runtime;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::future::{poll_fn, Future};
use std::ops::Deref;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::task::Poll;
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

/// Python objects that may be dropped on any thread, attached or not: they are
/// let go of with the GIL (#583), and not at all once the program is exiting and
/// this thread is to stay out of Python.
///
/// Dropping it may wait for the GIL, so:
///
/// - not while holding a lock that a thread with the GIL may wait for;
/// - work on a client's own runtime is not to hold one. A thread with the GIL
///   may free that runtime, which waits for its workers to end
///   ([`ClientRuntime`](crate::client_runtime::ClientRuntime)): one that waits
///   for the GIL would never. Hold it on the runtime shared by the awaitables,
///   or on a thread of its own.
pub(crate) struct Held<T>(Option<T>);

impl<T> Held<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(Some(value))
    }

    /// The value, for a caller that is attached or hands it on at once.
    pub(crate) fn into_inner(mut self) -> T {
        self.0.take().expect("only taken here and on drop")
    }
}

impl<T> Deref for Held<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.0.as_ref().expect("only taken here and on drop")
    }
}

impl<T> Drop for Held<T> {
    fn drop(&mut self) {
        let mut value = self.0.take();
        if value.is_none() {
            return;
        }
        let _ = while_inside(|| attach(|_py| drop(value.take())));
        // Still there only if refused.
        std::mem::forget(value);
    }
}

/// The result of a future given to [`future_into_py`] that has none: `None` in
/// Python, where `()` would be an empty tuple.
pub(crate) const NONE: Option<()> = None;

/// `pyo3_async_runtimes::tokio::future_into_py`, on the same runtime, except
/// that no Python object is dropped without the GIL (see [`Held`]), and that an
/// awaitable still pending when the program exits is not resolved, unless a
/// running callback created it, or an `atexit` handler after ours.
///
/// What `fut` holds is dropped on a runtime thread: Python objects in it are to
/// be in a [`Held`]. Its result may be or hold some.
///
/// Call through [`while_inside`], as [`coroutine_from`] does.
pub(crate) fn future_into_py<F, T>(py: Python<'_>, fut: F) -> PyResult<Bound<'_, PyAny>>
where
    F: Future<Output = PyResult<T>> + Send + 'static,
    T: for<'py> IntoPyObject<'py> + Send + 'static,
{
    let origin = Origin::for_new_awaitable();
    let event_loop = pyo3_async_runtimes::get_running_loop(py)?;
    let awaitable = event_loop.call_method0(intern!(py, "create_future"))?;
    let (cancel, cancelled) = tokio::sync::oneshot::channel();
    awaitable.call_method1(
        intern!(py, "add_done_callback"),
        (CancelTask(Mutex::new(Some(cancel))),),
    )?;
    let target = Held::new(Target {
        event_loop: event_loop.unbind(),
        awaitable: awaitable.clone().unbind(),
    });
    let resolver = origin.clone();
    get_runtime().spawn(ORIGIN.scope(origin.clone(), async move {
        let result = run_to_end(fut, cancelled).await;
        let resolution = Held::new((target.into_inner(), result));
        // Not here: waiting for the GIL would hold up the runtime's other tasks.
        get_runtime().spawn_blocking(move || {
            // `resolution` is leaked if refused.
            let Some(_inside) = GATE.enter(&resolver) else { return };
            Python::attach(|py| {
                let (target, result) = resolution.into_inner();
                target.resolve(py, result);
            });
        });
    }));
    origin.end_when_done(&awaitable)?;
    Ok(awaitable)
}

/// Run `fut` until it is done, or the awaitable was cancelled, and drop it. The
/// outer error is the message of a panic.
async fn run_to_end<T>(
    fut: impl Future<Output = PyResult<T>>,
    mut cancelled: tokio::sync::oneshot::Receiver<()>,
) -> Result<PyResult<T>, String> {
    let mut fut = Box::pin(fut);
    let mut may_be_cancelled = true;
    let result = poll_fn(|cx| {
        match catch_unwind(AssertUnwindSafe(|| fut.as_mut().poll(cx))) {
            Ok(Poll::Ready(result)) => return Poll::Ready(Ok(result)),
            Ok(Poll::Pending) => {}
            Err(panic) => return Poll::Ready(Err(panic_message(&*panic))),
        }
        if may_be_cancelled {
            match Pin::new(&mut cancelled).poll(cx) {
                // Never seen: the awaitable is done.
                Poll::Ready(Ok(())) => {
                    return Poll::Ready(Ok(Err(PyRuntimeError::new_err("cancelled"))));
                }
                Poll::Ready(Err(_)) => may_be_cancelled = false,
                Poll::Pending => {}
            }
        }
        Poll::Pending
    })
    .await;
    match catch_unwind(AssertUnwindSafe(|| drop(fut))) {
        Ok(()) => result,
        Err(panic) => {
            drop(Held::new(result));
            Err(panic_message(&*panic))
        }
    }
}

fn panic_message(panic: &(dyn Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown error".to_owned())
}

/// The awaitable that a task resolves, and its event loop.
struct Target {
    event_loop: Py<PyAny>,
    awaitable: Py<PyAny>,
}

impl Target {
    /// Have the event loop resolve the awaitable, unless it was cancelled. An
    /// error, as when the loop is closed, is printed: there is nobody to raise
    /// it to.
    fn resolve<T>(self, py: Python<'_>, result: Result<PyResult<T>, String>)
    where
        T: for<'py> IntoPyObject<'py>,
    {
        let awaitable = self.awaitable.bind(py);
        if is_cancelled_or_print(awaitable) {
            return;
        }
        let result = match result {
            Ok(result) => result.and_then(|value| value.into_py_any(py)),
            Err(panic) => Err(RustPanic::new_err(format!("rust future panicked: {panic}"))),
        };
        let resolved = || {
            let (complete, value) = match result {
                Ok(value) => (awaitable.getattr(intern!(py, "set_result"))?, value),
                Err(error) => {
                    (awaitable.getattr(intern!(py, "set_exception"))?, error.into_py_any(py)?)
                }
            };
            self.event_loop.bind(py).call_method1(
                intern!(py, "call_soon_threadsafe"),
                (Resolve, awaitable, complete, value),
            )
        };
        if let Err(error) = resolved() {
            error.print_and_set_sys_last_vars(py);
        }
    }
}

fn is_cancelled(awaitable: &Bound<'_, PyAny>) -> PyResult<bool> {
    awaitable.call_method0(intern!(awaitable.py(), "cancelled"))?.is_truthy()
}

fn is_cancelled_or_print(awaitable: &Bound<'_, PyAny>) -> bool {
    is_cancelled(awaitable).unwrap_or_else(|error| {
        error.print_and_set_sys_last_vars(awaitable.py());
        false
    })
}

/// Runs on the event loop: resolves a still-pending awaitable.
#[pyclass(frozen)]
struct Resolve;

#[pymethods]
impl Resolve {
    fn __call__(
        &self,
        awaitable: &Bound<'_, PyAny>,
        complete: &Bound<'_, PyAny>,
        value: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        while_inside(|| {
            if !is_cancelled(awaitable)? {
                complete.call1((value,))?;
            }
            Ok(())
        })
        .unwrap_or(Ok(()))
    }
}

/// Done callback of an awaitable: ends its task if it was cancelled.
#[pyclass(frozen)]
struct CancelTask(Mutex<Option<tokio::sync::oneshot::Sender<()>>>);

#[pymethods]
impl CancelTask {
    fn __call__(&self, awaitable: &Bound<'_, PyAny>) {
        if is_cancelled_or_print(awaitable) {
            let cancel = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(cancel) = cancel {
                let _ = cancel.send(());
            }
        }
    }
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

    /// Tells when it is freed, which without the GIL would be put off until a
    /// thread attaches the next time.
    #[pyclass(frozen)]
    struct Tracked(Arc<AtomicBool>);

    impl Drop for Tracked {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    fn tracked() -> (Held<Py<Tracked>>, Arc<AtomicBool>) {
        let freed = Arc::new(AtomicBool::new(false));
        let object = Python::attach(|py| Py::new(py, Tracked(Arc::clone(&freed))).unwrap());
        (Held::new(object), freed)
    }

    #[test]
    fn held_is_freed_at_once_on_a_thread_without_the_gil() {
        let (held, freed) = tracked();
        std::thread::spawn(move || {
            drop(held);
            assert!(freed.load(Ordering::SeqCst));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn held_is_freed_at_once_by_a_python_thread_that_released_the_gil() {
        let (held, freed) = tracked();
        Python::attach(|py| {
            py.detach(|| {
                drop(held);
                assert!(freed.load(Ordering::SeqCst));
            });
        });
    }

    #[test]
    fn held_is_freed_with_a_task_that_is_discarded() {
        let (held, freed) = tracked();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).build().unwrap();
        let (started, wait) = std::sync::mpsc::channel();
        runtime.spawn(async move {
            let _held = held;
            started.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        wait.recv().unwrap();
        drop(runtime);
        assert!(freed.load(Ordering::SeqCst));
    }

    #[test]
    fn a_task_runs_until_done_cancelled_or_panicking() {
        let run = |fut: Pin<Box<dyn Future<Output = PyResult<u8>>>>, cancel: Option<bool>| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let tx = match cancel {
                Some(true) => {
                    tx.send(()).unwrap();
                    None
                }
                Some(false) => None, // dropped: not a cancellation
                None => Some(tx),
            };
            let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
            let result = runtime.block_on(run_to_end(fut, rx));
            drop(tx);
            result
        };
        let yields = || {
            Box::pin(async {
                tokio::task::yield_now().await;
                Ok(7)
            })
        };
        assert_eq!(run(yields(), None).unwrap().unwrap(), 7);
        assert_eq!(run(yields(), Some(false)).unwrap().unwrap(), 7);
        assert!(run(Box::pin(std::future::pending()), Some(true)).unwrap().is_err());
        // Done and cancelled at once: done.
        assert_eq!(run(Box::pin(async { Ok(7) }), Some(true)).unwrap().unwrap(), 7);
        let message = run(Box::pin(async { panic!("in {}", "the task") }), None).unwrap_err();
        assert_eq!(message, "in the task");

        struct PanicsOnDrop;
        impl Drop for PanicsOnDrop {
            fn drop(&mut self) {
                panic!("on drop");
            }
        }
        let guard = PanicsOnDrop;
        let pending = Box::pin(async move {
            let _guard = guard;
            std::future::pending().await
        });
        assert_eq!(run(pending, Some(true)).unwrap_err(), "on drop");
    }
}
