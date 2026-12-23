//! Lets Ctrl+C end a blocking REST call (#439).

use marketdata_core::MarketDataError;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use crate::{errors, types};

/// How often a call waiting on the main thread handles signals.
const SIGNAL_INTERVAL: Duration = Duration::from_millis(100);

/// [`send_blocking`], with the response as a dict.
pub(crate) fn request(
    py: Python<'_>,
    send: impl FnOnce() -> Result<serde_json::Value, MarketDataError> + Send + 'static,
) -> PyResult<Py<PyDict>> {
    types::value_to_dict(py, &send_blocking(py, send)?)
}

/// Send a blocking REST request with the GIL released.
///
/// On the main thread, where Python handles signals, the request runs on a
/// thread of its own while this one waits, so that a handler runs within
/// [`SIGNAL_INTERVAL`] whatever the request is waiting for, on Windows too. If
/// the handler raises, as the one for Ctrl+C does, that exception is raised at
/// once, and the request goes on in the background with its result discarded.
/// That thread never enters Python, so the program may exit meanwhile (#397).
///
/// The thread is a new one each time: a forked child does not have the threads
/// of a pool (#414).
pub(crate) fn send_blocking<T: Send + 'static>(
    py: Python<'_>,
    send: impl FnOnce() -> Result<T, MarketDataError> + Send + 'static,
) -> PyResult<T> {
    let response = if on_main_thread(py)? {
        send_interruptibly(py, send)?
    } else {
        py.detach(send)
    };
    match response {
        Ok(data) => Ok(data),
        Err(e) => {
            // A signal that came since the last check goes before the error,
            // which it may have caused if no thread could be started.
            py.check_signals()?;
            Err(errors::to_py_err(e))
        }
    }
}

/// Whether Python handles signals on this thread. `false` once the interpreter
/// is being finalized, in a `__del__` say: `threading` may be gone by then, and
/// nothing can be imported.
///
/// An error may be one that a signal handler raised while this ran Python
/// code, so it is not to be dropped.
fn on_main_thread(py: Python<'_>) -> PyResult<bool> {
    // Asked first, and without running Python code, rather than telling an
    // `ImportError` of the import from one that a handler raised.
    // SAFETY: attached, and the borrowed reference is only compared.
    let finalizing = unsafe {
        let meta_path = pyo3::ffi::PySys_GetObject(c"meta_path".as_ptr());
        meta_path.is_null() || meta_path == pyo3::ffi::Py_None()
    };
    if finalizing {
        return Ok(false);
    }
    let threading = py.import("threading")?;
    let main = threading.call_method0("main_thread")?.getattr("ident")?;
    main.eq(threading.call_method0("get_ident")?)
}

/// `Err` if a signal handler raised, or forked and this is the child.
fn send_interruptibly<R: Send + 'static>(
    py: Python<'_>,
    send: impl FnOnce() -> R + Send + 'static,
) -> PyResult<R> {
    // Shared, so that it is still here if no thread can be started.
    let send = Arc::new(Mutex::new(Some(send)));
    let pid = std::process::id();
    let outcome = Arc::new(Outcome::new());
    let worker = std::thread::Builder::new().name("fugle-rest".into()).spawn({
        let (send, outcome) = (Arc::clone(&send), Arc::clone(&outcome));
        move || {
            // Before any I/O, which a signal handled here would interrupt.
            #[cfg(unix)]
            leave_signals_to_other_threads();
            let send = take(&send);
            outcome.set(catch_unwind(AssertUnwindSafe(send)));
        }
    });
    let Ok(worker) = worker else {
        let send = take(&send);
        return Ok(py.detach(send));
    };

    loop {
        if let Some(result) = py.detach(|| outcome.wait(SIGNAL_INTERVAL)) {
            // Gone by the time the call returns, so that a program with no
            // other threads can fork as one.
            let _ = py.detach(|| worker.join());
            return Ok(result.unwrap_or_else(|panic| resume_unwind(panic)));
        }
        let handled = py.check_signals();
        if std::process::id() != pid {
            // The handler forked, and the request's thread is not in this
            // child. Its handle is not to be used here, not even to drop it.
            std::mem::forget(worker);
            handled?;
            return Err(errors::to_py_err(MarketDataError::connection_error(
                "a signal handler forked during the request; this child process has to send its own",
            )));
        }
        handled?;
    }
}

/// Block signals on this thread, and on those it starts.
///
/// The kernel may give a signal sent to the process to any thread that does
/// not block it. Linux picks another than the main one while that has yet to
/// handle the last signal, and the read it interrupts fails the request.
#[cfg(unix)]
fn leave_signals_to_other_threads() {
    // Raised by what the thread itself does; crash handlers need them.
    const OWN: [libc::c_int; 7] = [
        libc::SIGSEGV,
        libc::SIGBUS,
        libc::SIGFPE,
        libc::SIGILL,
        libc::SIGABRT,
        libc::SIGTRAP,
        libc::SIGSYS,
    ];
    let mut signals = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
    // SAFETY: `sigfillset` initializes the set the other calls use, and only
    // this thread's mask changes. None of them can fail with these arguments.
    unsafe {
        libc::sigfillset(signals.as_mut_ptr());
        for signal in OWN {
            libc::sigdelset(signals.as_mut_ptr(), signal);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, signals.as_ptr(), std::ptr::null_mut());
    }
}

fn take<T>(once: &Mutex<Option<T>>) -> T {
    once.lock().unwrap_or_else(PoisonError::into_inner).take().expect("taken only once")
}

/// What the request's thread leaves for the one that waits.
///
/// Not a channel: waiting on one parks the thread, for which std on macOS
/// keeps a dispatch semaphore per thread. A forked child inherits that and
/// crashes at its next wait (SIGTRAP). Nothing here outlives the call.
struct Outcome<R> {
    result: Mutex<Option<std::thread::Result<R>>>,
    ready: Condvar,
}

impl<R> Outcome<R> {
    fn new() -> Self {
        Self { result: Mutex::new(None), ready: Condvar::new() }
    }

    fn set(&self, result: std::thread::Result<R>) {
        *self.result.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        self.ready.notify_one();
    }

    /// `None` if there is no result within `timeout`.
    fn wait(&self, timeout: Duration) -> Option<std::thread::Result<R>> {
        let result = self.result.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut result, _) = self
            .ready
            .wait_timeout_while(result, timeout, |result| result.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        result.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_reaches_the_caller() {
        Python::attach(|py| {
            let call = AssertUnwindSafe(|| send_interruptibly(py, || panic!("in the request")));
            let panic = catch_unwind(call).map(|_: PyResult<()>| ()).unwrap_err();
            assert_eq!(panic.downcast_ref(), Some(&"in the request"));
        });
    }

    #[test]
    fn waits_past_the_signal_interval() {
        Python::attach(|py| {
            let answer = send_interruptibly(py, || {
                std::thread::sleep(SIGNAL_INTERVAL * 2);
                42
            });
            assert_eq!(answer.unwrap(), 42);
        });
    }
}
