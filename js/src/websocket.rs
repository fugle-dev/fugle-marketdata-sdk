//! WebSocket client wrapper for JavaScript
//!
//! This module provides JavaScript-facing WebSocket clients using ThreadsafeFunction
//! for cross-thread callback invocation without blocking the Node.js event loop.
//!
//! Architecture:
//! - WebSocket connection runs in a dedicated background thread with its own tokio runtime
//! - Commands (connect, subscribe, disconnect) are sent via crossbeam channel
//! - Core connection events are delivered to listeners through the connection's
//!   [`EventSink`], with the argument shapes of `@fugle/marketdata` 1.x (#23)

use napi::bindgen_prelude::{Function, FunctionRef, JsObjectValue, JsValuesTupleIntoVec, Object, PromiseRaw, This, ToNapiValue, Unknown};
use marketdata_core::{error_code, ErrorInfo, ErrorKind};
use napi::JsValue;
use napi::Env;
use crate::errors::Settled;
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi::{sys, Status};

/// An event listener, called on the JS thread with the event's own arguments
/// and no leading `err`, matching the legacy `@fugle/marketdata` 1.x
/// EventEmitter shape (#23):
/// ```js
/// stock.on('message', (data) => console.log(JSON.parse(data)));
/// stock.on('authenticated', (data) => console.log(data.message));
/// ```
///
/// A plain reference, not a threadsafe function: registering a listener does
/// not keep the Node event loop alive, matching an EventEmitter listener. An
/// open connection does, via the [`KeepAlive`] handle held for the
/// connection's lifetime (#30).
type Listener = FunctionRef<EventArgs, Unknown<'static>>;

/// Arguments an event listener is called with, built on the JS thread.
pub enum EventArgs {
    /// No arguments at all (`connect`), not a single `undefined`.
    None,
    /// A string (`message`: the frame verbatim).
    Text(String),
    /// A plain object; JSON `null` becomes `undefined`, as destructuring the
    /// frame's absent `data` did in 1.x.
    Json(serde_json::Value),
    /// An `Error` with the unified error fields (see `errors.rs`).
    Error(ErrorInfo),
}

impl JsValuesTupleIntoVec for EventArgs {
    // `env` comes from napi on the JS thread, as in napi-rs's own impls.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    fn into_vec(self, env: sys::napi_env) -> napi::Result<Vec<sys::napi_value>> {
        let value = match self {
            EventArgs::None => return Ok(Vec::new()),
            EventArgs::Text(text) => unsafe { String::to_napi_value(env, text)? },
            EventArgs::Json(value) => json_to_napi(env, value)?,
            EventArgs::Error(info) => crate::errors::error_value(env, &info)?,
        };
        Ok(vec![value])
    }
}

fn json_to_napi(env: sys::napi_env, value: serde_json::Value) -> napi::Result<sys::napi_value> {
    unsafe {
        match value {
            serde_json::Value::Null => <()>::to_napi_value(env, ()),
            value => serde_json::Value::to_napi_value(env, value),
        }
    }
}

use napi_derive::napi;
use std::cell::RefCell;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, atomic::{AtomicBool, AtomicU8, Ordering}};
use std::thread;
use std::time::{Duration, Instant};

/// Keeps the Node event loop alive while a connection is open (#30).
///
/// Wraps a strong (ref'd) threadsafe function that is never called; the loop
/// is released when the last clone drops. The worker thread and the event
/// thread each hold a clone (inside their [`EventSink`]), and so does every
/// event the sink queues — dropped on the JS thread only after that event's
/// listener has returned. The final event (`disconnect`, a connect `error`, …)
/// therefore always runs before the process is allowed to exit, whichever
/// event turns out to be last and whether or not any listener is registered.
///
/// Kept apart from [`DispatchTsfn`]: a queued event holding the last clone of
/// the very threadsafe function it is queued on would release that function
/// from its own finalizer when Node discards the queue at teardown.
type KeepAlive = Arc<EnvBound<ThreadsafeFunction<(), (), (), Status, false>>>;

/// The one queue a connection's events go through (#62): a weak threadsafe
/// function around a no-op, whose per-call completion runs the listener.
/// Node-API runs a single threadsafe function's calls in the order they were
/// queued, so listeners run in the order the events were emitted — which a
/// threadsafe function per listener did not guarantee.
type DispatchTsfn = EnvBound<ThreadsafeFunction<(), (), (), Status, false, true>>;

/// A threadsafe function, released when dropped on any thread unless the
/// environment has ended (#519). Node 18 frees it then, whoever still holds
/// it, and napi does not notice while its last handle is being dropped. The
/// lock is held for the release, and the cleanup hook needs it to give its
/// notice: Node frees nothing before every hook has run.
struct EnvBound<T> {
    tsfn: std::mem::ManuallyDrop<T>,
    env_ended: EnvEnded,
}

impl<T> EnvBound<T> {
    fn new(tsfn: T, env_ended: EnvEnded) -> Self {
        Self { tsfn: std::mem::ManuallyDrop::new(tsfn), env_ended }
    }
}

impl<T> std::ops::Deref for EnvBound<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.tsfn
    }
}

impl<T> Drop for EnvBound<T> {
    fn drop(&mut self) {
        let ended = self.env_ended.0.borrow();
        if !*ended {
            // Dropped once, here, and not used again.
            unsafe { std::mem::ManuallyDrop::drop(&mut self.tsfn) };
        }
    }
}

/// Where a connection emits its events (#62).
///
/// Every event, and the `connect()` settlement that follows one, is queued on
/// one [`DispatchTsfn`] and runs on the JS thread in emission order.
///
/// The listener is looked up when the event runs, not when it is queued (see
/// [`call_listener`]): a listener registered after the event was queued still
/// receives it, and one that `off()` removes while events are queued receives
/// none of them.
///
/// `message` is the exception: a frame is only queued if a `message` listener
/// is registered when it arrives (see [`Self::emit_message`]).
///
/// Independent of where events come from: one reader per connection emits
/// core's ordered stream of messages and events here (#68).
#[derive(Clone)]
struct EventSink {
    dispatch: Arc<DispatchTsfn>,
    listeners: Arc<Listeners>,
    keep_alive: KeepAlive,
    in_flight: Arc<InFlight>,
    env_ended: EnvEnded,
    /// Which of `authenticated` / `disconnect` / `unauthenticated` the JS
    /// thread delivered last (#230): the connection as the listeners have
    /// seen it so far, one of [`DELIVERED_NONE`], [`DELIVERED_AUTH`] and
    /// [`DELIVERED_LOST`]. Updated before the listener is called, so a
    /// `connect()` from a `disconnect` listener joins the reconnect.
    auth_delivered: Arc<AtomicU8>,
}

/// `message` frames queued for the JS thread whose listener has not run yet
/// (#46). The stream reader waits while `limit` of them are, so a slow
/// listener leaves the backlog in core's queue, where `messageOverflow`
/// applies, instead of growing without bound in the dispatch queue.
///
/// Events wait behind a held-up reader too. Core keeps up to `event_buffer`
/// (1024) of them apart from messages and drops the rest, except the ones the
/// reader keeps its state from (`Authenticated`, `Disconnected`, ...; #406),
/// so a listener that blocks for long enough loses events as well as messages.
struct InFlight {
    count: Mutex<usize>,
    room: std::sync::Condvar,
    /// `None`: no limit (`messageOverflow: 'unbounded'`).
    limit: Option<usize>,
}

impl InFlight {
    fn new(limit: Option<usize>) -> Self {
        Self {
            count: Mutex::new(0),
            room: std::sync::Condvar::new(),
            limit,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, usize> {
        self.count.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Count a message as in flight until the returned permit is dropped.
    fn acquire(self: &Arc<Self>) -> InFlightPermit {
        *self.lock() += 1;
        InFlightPermit(Arc::clone(self))
    }

    fn release(&self) {
        let mut count = self.lock();
        *count = count.saturating_sub(1);
        drop(count);
        self.room.notify_all();
    }

    /// Wait until fewer than `limit` messages are in flight, or `env_ended`:
    /// the calls still queued then neither run nor give back their slots
    /// (#519). Re-checks every 50 ms, so a missed wake-up only delays it.
    fn wait_for_room(&self, env_ended: &EnvEnded) {
        let Some(limit) = self.limit else { return };
        let mut count = self.lock();
        while *count >= limit && !env_ended.now() {
            count = self
                .room
                .wait_timeout(count, Duration::from_millis(50))
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }
}

/// One in-flight message. Dropping it releases the slot, so a call napi
/// discards without running (its closure is dropped with the permit) cannot
/// leave the reader waiting for room forever.
struct InFlightPermit(Arc<InFlight>);

impl Drop for InFlightPermit {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl EventSink {
    /// Create a connection's sink. Must run on the JS thread.
    fn new(env: &Env, listeners: Arc<Listeners>, in_flight_limit: Option<usize>) -> napi::Result<Self> {
        let dispatch = env
            .create_function_from_closure::<(), (), _>("fugleWsDispatch", |_| Ok(()))?
            .build_threadsafe_function::<()>()
            .callee_handled::<false>()
            .weak::<true>()
            .build()?;
        let env_ended = env_data(env)?.ended.clone();
        Ok(Self {
            dispatch: Arc::new(EnvBound::new(dispatch, env_ended.clone())),
            listeners,
            keep_alive: loop_keep_alive(env, env_ended.clone())?,
            in_flight: Arc::new(InFlight::new(in_flight_limit)),
            env_ended,
            auth_delivered: Arc::new(AtomicU8::new(DELIVERED_NONE)),
        })
    }

    /// Queue `event` for its listeners, if any are registered when it runs.
    fn emit(&self, event: &'static str, args: EventArgs) {
        self.emit_then(event, args, || {});
    }

    /// Queue a `message` frame, or skip it if no `message` listener is
    /// registered yet: under a flood, queuing frames nobody listens to costs a
    /// JS-thread call each (#62). A frame skipped this way is not replayed to a
    /// listener registered later, as an EventEmitter drops what it emits with
    /// no listener. Frames already queued still go to the current listeners.
    ///
    /// A queued frame counts as in flight until its listeners have run (see
    /// [`InFlight`]).
    fn emit_message(&self, frame: String) {
        if self.listeners.has_message.load(Ordering::SeqCst) {
            let permit = self.in_flight.acquire();
            self.emit_then("message", EventArgs::Text(frame), move || drop(permit));
        }
    }

    /// Run `then` on the JS thread after every event queued so far, calling
    /// no listener — or immediately, on this thread, if it cannot be queued.
    fn after_queued(&self, then: impl FnOnce() + Send + 'static) {
        // No listener is ever registered under this name.
        self.emit_then("", EventArgs::None, then);
    }

    /// Emit core's reconnect-conflict report (code 3006) as a process
    /// warning instead of an `error` event (#226). Core reports it once per
    /// client, from a `connect()` (#242). Queued like an event, so it comes
    /// before that connection's `connect`.
    fn warn_reconnect_conflict(&self, message: String) {
        self.emit(RECONNECT_CONFLICT_WARNING, EventArgs::Text(message));
    }

    /// Wait until another `message` frame may be queued (see [`InFlight`]).
    fn wait_for_room(&self) {
        self.in_flight.wait_for_room(&self.env_ended);
    }

    /// [`Self::emit`], running `then` on the JS thread once the listener has
    /// returned (or right away when there is none) — or immediately, on this
    /// thread, if the event cannot be queued.
    ///
    /// The call carries a `keep_alive` clone, dropped after `then` (see
    /// [`KeepAlive`]). An exception the listener throws does not escape: it is
    /// reported as described in [`call_listener`], and `then` still runs.
    fn emit_then(&self, event: &'static str, args: EventArgs, then: impl FnOnce() + Send + 'static) {
        fn run_then<F: FnOnce()>(then: &Mutex<Option<F>>) {
            if let Some(then) = then.lock().ok().and_then(|mut guard| guard.take()) {
                then();
            }
        }

        let then = Arc::new(Mutex::new(Some(then)));
        let then_after_call = Arc::clone(&then);
        let listeners = Arc::clone(&self.listeners);
        let keep_alive = Arc::clone(&self.keep_alive);
        let auth_delivered = Arc::clone(&self.auth_delivered);
        let status = self.dispatch.call_with_return_value(
            (),
            ThreadsafeFunctionCallMode::NonBlocking,
            move |_, env| {
                match event {
                    "authenticated" => auth_delivered.store(DELIVERED_AUTH, Ordering::SeqCst),
                    "disconnect" | "unauthenticated" => auth_delivered.store(DELIVERED_LOST, Ordering::SeqCst),
                    _ => {}
                }
                if event == RECONNECT_CONFLICT_WARNING {
                    if let EventArgs::Text(message) = args {
                        emit_process_warning(env.raw(), &message, "FugleReconnectWarning", "FUGLE_RECONNECT_CONFLICT");
                    }
                } else {
                    call_listener(&listeners, &env, event, args);
                }
                run_then(&then_after_call);
                drop(keep_alive);
                Ok(())
            },
        );
        if status != Status::Ok {
            run_then(&then);
        }
    }
}

/// The name [`EventSink::warn_reconnect_conflict`] queues its warning under;
/// never a listener's event name.
const RECONNECT_CONFLICT_WARNING: &str = "\0reconnect-conflict";

/// `process.emitWarning(message, { type, code })`. Failures are ignored, as
/// in [`print_error`].
fn emit_process_warning(env: sys::napi_env, message: &str, warning_type: &str, code: &str) {
    let emit = || -> Option<()> {
        let mut global = std::ptr::null_mut();
        if unsafe { sys::napi_get_global(env, &mut global) } != sys::Status::napi_ok {
            return None;
        }
        let process = named_property(env, global, c"process")?;
        let emit_warning = named_property(env, process, c"emitWarning")?;
        let message = unsafe { String::to_napi_value(env, message.to_string()) }.ok()?;
        let options = serde_json::json!({ "type": warning_type, "code": code });
        let options = json_to_napi(env, options).ok()?;
        let args = [message, options];
        let mut ignored = std::ptr::null_mut();
        let status =
            unsafe { sys::napi_call_function(env, process, emit_warning, args.len(), args.as_ptr(), &mut ignored) };
        (status == sys::Status::napi_ok).then_some(())
    };
    if emit().is_none() {
        clear_exception(env);
    }
}

/// Call `event`'s listeners, in registration order. On the JS thread.
///
/// A listener that throws, or returns a thenable that rejects, neither
/// crashes the process nor stops later events or the listeners after it
/// (#83): see [`report_listener_failure`].
fn call_listener(listeners: &Arc<Listeners>, env: &Env, event: &'static str, args: EventArgs) {
    // Looked up now, on delivery: a listener registered after this event was
    // queued gets it, one removed meanwhile does not. Released before the
    // calls, so listeners can add and remove listeners (#307).
    let registrations = listeners.take_for_emit(event);
    if registrations.is_empty() {
        return;
    }
    let raw = env.raw();
    // One set of arguments for every listener, as `emit` passes them.
    let values = match args.into_vec(raw) {
        Ok(values) => values,
        Err(_) => {
            clear_exception(raw);
            return;
        }
    };
    for registration in registrations {
        let Ok(listener) = registration.original.borrow_back(env) else { continue };
        let this = listener_this(listeners, env, &registration);
        match call_function(raw, this, listener.raw(), &values) {
            Ok(returned) => on_rejection(listeners, env, event, returned),
            Err(thrown) => report_listener_failure(listeners, env, event, "threw", thrown),
        }
    }
}

/// If `returned` is a thenable, report its rejection like a thrown exception
/// (#83). Nothing waits for it to settle.
fn on_rejection(listeners: &Arc<Listeners>, env: &Env, event: &'static str, returned: sys::napi_value) {
    let raw = env.raw();
    if !matches!(type_of(raw, returned), Some(sys::ValueType::napi_object | sys::ValueType::napi_function)) {
        return;
    }
    let Some(then) = named_property(raw, returned, c"then") else { return };
    if type_of(raw, then) != Some(sys::ValueType::napi_function) {
        return;
    }
    let reporter = Arc::clone(listeners);
    let on_rejected = env.create_function_from_closure::<(), (), _>("fugleListenerRejected", move |ctx| {
        let reason = ctx.get::<Unknown>(0).map(|reason| reason.raw());
        let reason = match reason {
            Ok(reason) => reason,
            Err(_) => undefined(ctx.env.raw()),
        };
        report_listener_failure(&reporter, ctx.env, event, "rejected", reason);
        Ok(())
    });
    let Ok(on_rejected) = on_rejected else { return };
    let args = [undefined(raw), on_rejected.raw()];
    let mut ignored = std::ptr::null_mut();
    let status = unsafe {
        sys::napi_call_function(raw, returned, then, args.len(), args.as_ptr(), &mut ignored)
    };
    if status != sys::Status::napi_ok {
        clear_exception(raw);
    }
}

/// Let the user know `event`'s listener failed (`how`: `threw` / `rejected`)
/// with `cause`, without crashing and without recursing (#83).
///
/// A failing `error` listener is only printed. Any other failure becomes an
/// `error` event (code [`error_code::CALLBACK_FAILED`], `cause`, `event`,
/// `count`) — throttled like `messagesDropped`: the first at once, later ones
/// at most once per second, counting the failures since the previous report.
/// With no `error` listener, or one that fails in turn, it is printed with
/// `console.error` instead.
fn report_listener_failure(
    listeners: &Arc<Listeners>,
    env: &Env,
    event: &'static str,
    how: &str,
    cause: sys::napi_value,
) {
    let raw = env.raw();
    if event == "error" {
        print_error(raw, &format!("'error' listener {how}:"), &[cause]);
        return;
    }
    let count = listeners
        .callback_failures
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .record(std::time::Instant::now());
    let Some(count) = count else { return };

    let message = format!("'{event}' listener {how}: {}", describe(raw, cause));
    let info = ErrorInfo::new(error_code::CALLBACK_FAILED, ErrorKind::Client, message);
    let Ok(error) = crate::errors::error_value(raw, &info) else { return };
    let _ = set_property(raw, error, c"cause", cause);
    if let Ok(name) = env.create_string(event) {
        let _ = set_property(raw, error, c"event", name.raw());
    }
    if let Ok(count) = env.create_double(count as f64) {
        let _ = set_property(raw, error, c"count", count.raw());
    }

    let registrations = listeners.take_for_emit("error");
    if registrations.is_empty() {
        print_error(raw, "unhandled listener failure (no 'error' listener):", &[error]);
        return;
    }
    for registration in registrations {
        let Ok(function) = registration.original.borrow_back(env) else { continue };
        let this = listener_this(listeners, env, &registration);
        match call_function(raw, this, function.raw(), &[error]) {
            // A rejection from an `error` listener is only printed.
            Ok(returned) => on_rejection(listeners, env, "error", returned),
            Err(thrown) => {
                print_error(raw, "'error' listener threw while handling a listener failure:", &[thrown, error]);
            }
        }
    }
}

/// Call `function` with `this` set to `recv`: its return value, or the value
/// it threw (cleared from the environment).
fn call_function(
    env: sys::napi_env,
    recv: sys::napi_value,
    function: sys::napi_value,
    args: &[sys::napi_value],
) -> Result<sys::napi_value, sys::napi_value> {
    let mut returned = std::ptr::null_mut();
    let status = unsafe {
        sys::napi_call_function(env, recv, function, args.len(), args.as_ptr(), &mut returned)
    };
    if status == sys::Status::napi_ok {
        return Ok(returned);
    }
    let mut thrown = undefined(env);
    let mut pending = false;
    if unsafe { sys::napi_is_exception_pending(env, &mut pending) } == sys::Status::napi_ok && pending {
        unsafe { sys::napi_get_and_clear_last_exception(env, &mut thrown) };
    }
    Err(thrown)
}

/// `value.message` if it is a string, otherwise `String(value)`.
fn describe(env: sys::napi_env, value: sys::napi_value) -> String {
    let message = match type_of(env, value) {
        Some(sys::ValueType::napi_object | sys::ValueType::napi_function) => named_property(env, value, c"message")
            .filter(|message| type_of(env, *message) == Some(sys::ValueType::napi_string)),
        _ => None,
    };
    let mut string = std::ptr::null_mut();
    let target = message.unwrap_or(value);
    if unsafe { sys::napi_coerce_to_string(env, target, &mut string) } != sys::Status::napi_ok {
        clear_exception(env);
        return "<unprintable value>".to_string();
    }
    unsafe { <String as napi::bindgen_prelude::FromNapiValue>::from_napi_value(env, string) }
        .unwrap_or_else(|_| "<unprintable value>".to_string())
}

/// `console.error('[@fugle/marketdata] <label>', ...values)`. Failures are
/// ignored: there is nowhere left to report them.
fn print_error(env: sys::napi_env, label: &str, values: &[sys::napi_value]) {
    let print = || -> Option<()> {
        let mut global = std::ptr::null_mut();
        if unsafe { sys::napi_get_global(env, &mut global) } != sys::Status::napi_ok {
            return None;
        }
        let console = named_property(env, global, c"console")?;
        let error = named_property(env, console, c"error")?;
        let label = unsafe { String::to_napi_value(env, format!("[@fugle/marketdata] {label}")) }.ok()?;
        let mut args = vec![label];
        args.extend_from_slice(values);
        let mut ignored = std::ptr::null_mut();
        let status = unsafe { sys::napi_call_function(env, console, error, args.len(), args.as_ptr(), &mut ignored) };
        (status == sys::Status::napi_ok).then_some(())
    };
    if print().is_none() {
        clear_exception(env);
    }
}

fn type_of(env: sys::napi_env, value: sys::napi_value) -> Option<sys::napi_valuetype> {
    let mut kind = 0;
    (unsafe { sys::napi_typeof(env, value, &mut kind) } == sys::Status::napi_ok).then_some(kind)
}

/// `object[name]`, or `None` (with any exception cleared) if reading it fails.
fn named_property(env: sys::napi_env, object: sys::napi_value, name: &std::ffi::CStr) -> Option<sys::napi_value> {
    let mut value = std::ptr::null_mut();
    if unsafe { sys::napi_get_named_property(env, object, name.as_ptr(), &mut value) } != sys::Status::napi_ok {
        clear_exception(env);
        return None;
    }
    Some(value)
}

fn set_property(env: sys::napi_env, object: sys::napi_value, name: &std::ffi::CStr, value: sys::napi_value) -> Option<()> {
    if unsafe { sys::napi_set_named_property(env, object, name.as_ptr(), value) } != sys::Status::napi_ok {
        clear_exception(env);
        return None;
    }
    Some(())
}

fn undefined(env: sys::napi_env) -> sys::napi_value {
    let mut value = std::ptr::null_mut();
    unsafe { sys::napi_get_undefined(env, &mut value) };
    value
}

/// Drop a pending exception a getter or callee left behind.
fn clear_exception(env: sys::napi_env) {
    let mut pending = false;
    if unsafe { sys::napi_is_exception_pending(env, &mut pending) } == sys::Status::napi_ok && pending {
        let mut ignored = std::ptr::null_mut();
        unsafe { sys::napi_get_and_clear_last_exception(env, &mut ignored) };
    }
}

/// How a `connect()` settles (#23).
#[derive(Clone)]
enum AuthOutcome {
    /// Authenticated: resolve with the server's `data`.
    Authenticated(serde_json::Value),
    /// Credentials rejected: reject with an `Error` (2002) whose message is
    /// the server's, and whose `data` is the server's `data` (#445).
    Rejected { message: String, data: serde_json::Value },
    /// Any other failure: reject with an `Error`.
    Failed(Failure),
}

/// Why `connect()` failed, other than rejected credentials.
#[derive(Clone)]
enum Failure {
    /// An SDK error: reject with the unified error fields.
    Coded(ErrorInfo),
    /// A failure with no error code: reject with `Error(message)`.
    Plain(String),
}

type AuthTx = tokio::sync::oneshot::Sender<AuthOutcome>;

/// Signal that authentication finished (or why it failed).
type AuthRx = tokio::sync::oneshot::Receiver<AuthOutcome>;

/// The `connect()` calls a connection has yet to settle (#230): the one that
/// started it, and those that joined it while it was reconnecting.
#[derive(Default)]
struct AuthWaiters {
    waiting: Vec<AuthTx>,
    /// The `data` of the authentication the stream reader last forwarded,
    /// until the next `Unauthenticated` or `Disconnected`: set means the
    /// connection is authenticated, whether or not the JS thread has run
    /// the `authenticated` listener yet.
    last_auth: Option<serde_json::Value>,
    /// How the connection ended, once the stream reader has settled it with
    /// anything but `Authenticated`: for a joined `connect()` that learns of
    /// the end only after it was handed the reconnect's authentication
    /// (#273).
    ended: Option<AuthOutcome>,
    /// Joined `connect()` calls waiting for [`Self::ended`]: settled only by
    /// an outcome other than `Authenticated`, so an `authenticated` still
    /// queued for the JS thread does not resolve them (#273).
    waiting_for_end: Vec<AuthTx>,
}

/// A connection's [`AuthWaiters`], shared by its worker, its stream reader
/// and `connect()`: whichever settles takes every waiter, so each Promise
/// settles once.
type AuthSlot = Arc<Mutex<AuthWaiters>>;

/// Lock `slot`. A poisoned lock still yields the waiters: nothing is left
/// half-updated under it.
fn lock_auth(slot: &AuthSlot) -> std::sync::MutexGuard<'_, AuthWaiters> {
    slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The core client a joining `connect()` waits on before it resolves (#230):
/// set by the worker once it has created the client. Weak, so it does not
/// keep the client, and so its stream, alive.
type ClientSlot = Arc<std::sync::OnceLock<std::sync::Weak<marketdata_core::aio::WebSocketClient>>>;

/// A `connect()` Promise's settlement, before it is turned into JS values.
struct PendingConnect {
    rx: AuthRx,
    /// Set when this `connect()` joined an automatic reconnect: on
    /// `Authenticated`, wait for the client's `wait_connected()` too.
    reconnect: Option<JoinedReconnect>,
}

/// The automatic reconnect a `connect()` joined (#230).
struct JoinedReconnect {
    client: std::sync::Weak<marketdata_core::aio::WebSocketClient>,
    /// The connection's waiters, for how it ended if the wait fails (#273).
    auth: AuthSlot,
}

/// Who decided how the initial authentication of a connection is reported
/// (#44): the forwarder on `Authenticated`, or the worker aborting because
/// disconnect() was called while authenticating. Whichever moves it off
/// `AUTH_PENDING` first wins, so `authenticated` never fires for a
/// connection whose `connect()` rejects as aborted.
type AuthDecision = Arc<AtomicU8>;
const AUTH_PENDING: u8 = 0;
const AUTH_REPORTED: u8 = 1;
const AUTH_ABORTED: u8 = 2;

/// [`EventSink::auth_delivered`]: nothing delivered yet, so the first
/// `connect()` has not resolved; `authenticated` last; `disconnect` or
/// `unauthenticated` last.
const DELIVERED_NONE: u8 = 0;
const DELIVERED_AUTH: u8 = 1;
const DELIVERED_LOST: u8 = 2;

/// Move `decision` from pending to `to`; false if the other side decided.
fn decide(decision: &AtomicU8, to: u8) -> bool {
    decision
        .compare_exchange(AUTH_PENDING, to, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
}

/// Test-only delay after the worker's `client.connect()` returns, before it
/// checks for an abort (#44): `FUGLE_MARKETDATA_TEST_DELAY_AFTER_CONNECT_MS`,
/// read on the JS thread when connecting. Debug builds only.
#[cfg(debug_assertions)]
fn test_delay_after_connect() -> Option<Duration> {
    test_delay("FUGLE_MARKETDATA_TEST_DELAY_AFTER_CONNECT_MS")
}

#[cfg(not(debug_assertions))]
fn test_delay_after_connect() -> Option<Duration> {
    None
}

/// Test-only delay on the stream reader after it handles `Authenticated`,
/// before it reads the `authenticated` frame that follows (#381):
/// `FUGLE_MARKETDATA_TEST_DELAY_AFTER_AUTH_MS`. Unlike the other test
/// settings it is read on the worker thread, when the reader starts, not on
/// the JS thread when connecting: set it in the environment the process
/// starts with (a test's child process). Debug builds only.
#[cfg(debug_assertions)]
fn test_delay_after_auth() -> Option<Duration> {
    test_delay("FUGLE_MARKETDATA_TEST_DELAY_AFTER_AUTH_MS")
}

#[cfg(not(debug_assertions))]
fn test_delay_after_auth() -> Option<Duration> {
    None
}

/// Test-only delay in a panic's report before it takes the authentication
/// decision (#386): `FUGLE_MARKETDATA_TEST_DELAY_BEFORE_PANIC_DECISION_MS`.
/// Unlike the other test settings it is read on the thread that panicked, not
/// on the JS thread when connecting: set it in the environment the process
/// starts with (a test's child process). Debug builds only.
#[cfg(debug_assertions)]
fn test_delay_before_panic_decision() -> Option<Duration> {
    test_delay("FUGLE_MARKETDATA_TEST_DELAY_BEFORE_PANIC_DECISION_MS")
}

#[cfg(not(debug_assertions))]
fn test_delay_before_panic_decision() -> Option<Duration> {
    None
}

#[cfg(debug_assertions)]
fn test_delay(var: &str) -> Option<Duration> {
    std::env::var(var)
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map(Duration::from_millis)
}

/// Settle every pending `connect()` with `outcome`. An outcome other than
/// `Authenticated` also settles the calls waiting for the connection's end,
/// and the first one is kept as that end (see [`AuthWaiters::ended`]), even
/// with no call pending.
fn settle(slot: &AuthSlot, outcome: AuthOutcome) {
    let waiting = {
        let mut waiters = lock_auth(slot);
        let mut waiting = std::mem::take(&mut waiters.waiting);
        if !matches!(outcome, AuthOutcome::Authenticated(_)) {
            waiters.ended.get_or_insert_with(|| outcome.clone());
            waiting.append(&mut waiters.waiting_for_end);
        }
        waiting
    };
    for tx in waiting {
        let _ = tx.send(outcome.clone());
    }
}

/// How the connection behind `slot` ended, as the stream reader settles it:
/// at once if it has, else once it does. The reader settles every
/// connection's end, at the latest when its stream closes, so this returns.
async fn connection_end(slot: &AuthSlot) -> AuthOutcome {
    let rx = {
        let mut waiters = lock_auth(slot);
        if let Some(ended) = &waiters.ended {
            return ended.clone();
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        waiters.waiting_for_end.push(tx);
        rx
    };
    rx.await.unwrap_or_else(|_| AuthOutcome::Failed(connect_aborted()))
}

/// Promise returned by `connect()`, settled by [`AuthOutcome`]. A failure to
/// start the worker rejects it too, so `connect()` never throws
/// synchronously.
///
/// A `connect()` that joined an automatic reconnect resolves only once core's
/// `wait_connected()` returns as well: core reports `Authenticated` before it
/// installs the new connection's writer and queues the subscription replay,
/// and a `subscribe()` made once the Promise resolves must follow the replay
/// (#230). The wait only delays the resolution, unless `disconnect()` stops
/// it (2010), or the reconnected connection ends before it is installed or
/// before the wait starts: then the Promise settles as the stream reader
/// settles that end (#273), as it would have without the authentication —
/// `ReconnectFailed` (3005), `AuthError` (2002) for rejected credentials,
/// or `ConnectionAborted` (2010) when no reconnect follows.
fn auth_promise<'env>(
    env: &'env Env,
    started: napi::Result<PendingConnect>,
) -> napi::Result<PromiseRaw<'env, Unknown<'env>>> {
    env.spawn_future_with_callback(
        async move {
            let PendingConnect { rx, reconnect } = started?;
            let outcome = rx.await.unwrap_or_else(|_| {
                AuthOutcome::Failed(Failure::Plain(
                    "Worker thread terminated before authentication signal".to_string(),
                ))
            });
            if let AuthOutcome::Authenticated(_) = outcome {
                if let Some(joined) = reconnect {
                    // The client is released before waiting on the reader:
                    // its stream ends once the client is closed for good, or
                    // dropped (#441).
                    let waited = match joined.client.upgrade() {
                        Some(client) => client.wait_connected().await,
                        None => Err(marketdata_core::MarketDataError::ClientClosed),
                    };
                    match waited {
                        Ok(()) => {}
                        Err(marketdata_core::MarketDataError::ConnectionAborted) => {
                            return Ok(AuthOutcome::Failed(connect_aborted()));
                        }
                        Err(_) => return Ok(connection_end(&joined.auth).await),
                    }
                }
            }
            Ok(outcome)
        },
        |env, outcome| match outcome {
            AuthOutcome::Authenticated(data) => {
                Ok(unsafe { Unknown::from_raw_unchecked(env.raw(), json_to_napi(env.raw(), data)?) })
            }
            AuthOutcome::Rejected { message, data } => Err(credentials_rejected(env, message, data)?),
            AuthOutcome::Failed(Failure::Coded(info)) => Err(crate::errors::js_error(env, &info)),
            AuthOutcome::Failed(Failure::Plain(message)) => Err(runtime_error(env, message)),
        },
    )
}

/// What `connect()` rejects with when the server rejects the credentials
/// (#445): an `Error` with the unified fields, code 2002, and the server's
/// `data` as `data` (`undefined` when it sent none, as the argument of
/// `unauthenticated`). The message is the server's as is, without core's
/// `Authentication error: ` prefix: 1.x code reads it as `e.message`. It is
/// `Unknown error` when the server sent none.
fn credentials_rejected(env: &Env, message: String, data: serde_json::Value) -> napi::Result<napi::Error> {
    let info = ErrorInfo::new(error_code::AUTH, ErrorKind::Auth, message);
    let raw = crate::errors::error_value(env.raw(), &info)?;
    let data = unsafe { Unknown::from_raw_unchecked(env.raw(), json_to_napi(env.raw(), data)?) };
    Object::from_raw(env.raw(), raw).set_named_property("data", data)?;
    Ok(napi::Error::from(unsafe { Unknown::from_raw_unchecked(env.raw(), raw) }))
}

fn loop_keep_alive(env: &Env, env_ended: EnvEnded) -> napi::Result<KeepAlive> {
    env.create_function_from_closure::<(), (), _>("fugleWsKeepAlive", |_| Ok(()))?
        .build_threadsafe_function::<()>()
        .callee_handled::<false>()
        .build()
        .map(|tsfn| Arc::new(EnvBound::new(tsfn, env_ended)))
}

/// Reconnection options for WebSocket clients
///
/// All fields are optional - defaults are applied when not specified:
/// - maxAttempts: 0 (unlimited)
/// - initialDelayMs: 1000
/// - maxDelayMs: 60000
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct ReconnectOptions {
    /// Whether auto-reconnect is enabled (default: true, also when the
    /// `reconnect` option is omitted; set `false` to turn it off)
    pub enabled: Option<bool>,
    /// Maximum reconnection attempts; 0 means unlimited (default: 0, so the
    /// client keeps retrying at most `maxDelayMs` apart)
    pub max_attempts: Option<u32>,
    /// Initial reconnection delay in milliseconds (default: 1000, min: 100)
    pub initial_delay_ms: Option<f64>,
    /// Maximum reconnection delay in milliseconds (default: 60000)
    pub max_delay_ms: Option<f64>,
}

/// Health check options for WebSocket connections
///
/// All fields are optional. Defaults: enabled=true, heartbeatTimeoutMs=35000,
/// probeEnabled=false, idleProbeAfterMs=30000, probeTimeoutMs=5000.
///
/// The 1.x fields `pingInterval` and `maxMissedPongs` do not exist: they are
/// ignored, and the first client given one emits a process warning
/// (`FugleHealthCheckWarning`, code `FUGLE_HEALTH_CHECK_LEGACY_OPTIONS`).
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct HealthCheckOptions {
    /// Whether liveness detection is active (default: true in 3.0)
    pub enabled: Option<bool>,
    /// Maximum allowed gap between inbound frames before declaring the
    /// connection dead, in milliseconds. Default 35000 (Fugle server's
    /// 30s heartbeat + 5s buffer); floor 5000.
    ///
    /// **Does not apply when `probeEnabled` is true**: detection is then
    /// `idleProbeAfterMs + probeTimeoutMs`.
    pub heartbeat_timeout_ms: Option<f64>,
    /// Confirm a silent connection with a ping before declaring it dead
    /// (default: false). After `idleProbeAfterMs` without any inbound frame
    /// one `{"event":"ping"}` is sent; if nothing arrives within
    /// `probeTimeoutMs` the connection is declared dead. Turning this on
    /// alone keeps detection at 35s and sends a ping only when the server's
    /// 30s heartbeat is late. Does not detect a connection whose writes no
    /// longer reach the server while the server still sends.
    pub probe_enabled: Option<bool>,
    /// Silence before the probe, in milliseconds (default: 30000, the
    /// server's heartbeat period; floor 5000). Probe mode only. Below 30000
    /// a ping is sent in every gap between heartbeats while no data flows.
    pub idle_probe_after_ms: Option<f64>,
    /// Wait for any inbound frame after the probe, in milliseconds
    /// (default: 5000; floor 1000). Probe mode only.
    pub probe_timeout_ms: Option<f64>,
}

impl HealthCheckOptions {
    /// Core's config; an omitted option takes the core default.
    fn to_core(&self) -> Result<marketdata_core::HealthCheckConfig, marketdata_core::MarketDataError> {
        let ms = |v: Option<f64>| v.map(|v| Duration::from_millis(crate::options::millis(v)));
        marketdata_core::HealthCheckConfig::from_parts(
            self.enabled.unwrap_or(marketdata_core::DEFAULT_HEALTH_CHECK_ENABLED),
            ms(self.heartbeat_timeout_ms),
            self.probe_enabled.unwrap_or(false),
            ms(self.idle_probe_after_ms),
            ms(self.probe_timeout_ms),
        )
    }
}

/// The `healthCheck` option as passed: [`HealthCheckOptions`], plus which
/// 1.x fields the JS object carried. `#[napi(object)]` reads only the fields
/// it declares, so those are visible only here, during conversion (#262).
#[derive(Default)]
pub struct HealthCheckInput {
    options: HealthCheckOptions,
    /// Of [`LEGACY_HEALTH_CHECK_FIELDS`], those set to anything but
    /// `undefined` or `null`.
    legacy_fields: Vec<&'static str>,
}

/// `healthCheck` fields of `@fugle/marketdata` 1.x that 3.0 does not have.
const LEGACY_HEALTH_CHECK_FIELDS: [&std::ffi::CStr; 2] = [c"pingInterval", c"maxMissedPongs"];

/// Set once the legacy `healthCheck` warning has been attempted in this
/// process, whether or not `process.emitWarning` succeeded. One flag for the
/// whole process, worker threads included.
static LEGACY_HEALTH_CHECK_WARNED: AtomicBool = AtomicBool::new(false);

impl HealthCheckInput {
    /// Warn, once per process, that the 1.x fields passed were ignored.
    fn warn_legacy_fields(&self, env: &Env) {
        if self.legacy_fields.is_empty() || LEGACY_HEALTH_CHECK_WARNED.swap(true, Ordering::SeqCst) {
            return;
        }
        emit_process_warning(
            env.raw(),
            &legacy_health_check_message(&self.legacy_fields),
            "FugleHealthCheckWarning",
            "FUGLE_HEALTH_CHECK_LEGACY_OPTIONS",
        );
    }
}

fn legacy_health_check_message(fields: &[&str]) -> String {
    let names: Vec<String> = fields.iter().map(|field| format!("healthCheck.{field}")).collect();
    let (verb, was) = if names.len() == 1 { ("does", "was") } else { ("do", "were") };
    format!(
        "{} {verb} not exist in @fugle/marketdata 3.0 and {was} ignored. Use heartbeatTimeoutMs \
         (how long without any inbound frame before the connection is declared dead, default 35000 ms), \
         or probeEnabled with idleProbeAfterMs and probeTimeoutMs to have the SDK ping a silent connection.",
        names.join(" and "),
    )
}

impl napi::bindgen_prelude::TypeName for HealthCheckInput {
    fn type_name() -> &'static str {
        HealthCheckOptions::type_name()
    }

    fn value_type() -> napi::ValueType {
        HealthCheckOptions::value_type()
    }
}

impl napi::bindgen_prelude::ValidateNapiValue for HealthCheckInput {
    unsafe fn validate(env: sys::napi_env, napi_val: sys::napi_value) -> napi::Result<sys::napi_value> {
        unsafe { HealthCheckOptions::validate(env, napi_val) }
    }
}

impl napi::bindgen_prelude::FromNapiValue for HealthCheckInput {
    unsafe fn from_napi_value(env: sys::napi_env, napi_val: sys::napi_value) -> napi::Result<Self> {
        let options = unsafe { HealthCheckOptions::from_napi_value(env, napi_val) }?;
        let legacy_fields = LEGACY_HEALTH_CHECK_FIELDS
            .iter()
            .filter(|field| {
                named_property(env, napi_val, field)
                    .and_then(|value| type_of(env, value))
                    .is_some_and(|kind| !matches!(kind, sys::ValueType::napi_undefined | sys::ValueType::napi_null))
            })
            .filter_map(|field| field.to_str().ok())
            .collect();
        Ok(Self { options, legacy_fields })
    }
}

impl ToNapiValue for HealthCheckInput {
    unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
        unsafe { HealthCheckOptions::to_napi_value(env, val.options) }
    }
}

/// The credential `setCredentials()` takes: exactly ONE non-empty apiKey,
/// bearerToken, or sdkToken, as in the client options; an empty or
/// whitespace-only value counts as not provided.
#[napi(object)]
#[derive(Default)]
pub struct Credentials {
    /// API key for authentication
    pub api_key: Option<String>,
    /// Bearer token for authentication
    pub bearer_token: Option<String>,
    /// SDK token for authentication
    pub sdk_token: Option<String>,
}

impl Credentials {
    /// The core credential; `ConfigError` (1004) unless exactly one is given.
    pub(crate) fn into_auth(self) -> Result<marketdata_core::Auth, marketdata_core::MarketDataError> {
        marketdata_core::Auth::from_credentials(self.api_key, self.bearer_token, self.sdk_token)
    }
}

/// REST client options
///
/// Exactly ONE non-empty apiKey, bearerToken, or sdkToken must be provided;
/// an empty or whitespace-only value counts as not provided.
/// baseUrl is optional for custom endpoint override.
#[napi(object)]
#[derive(Default)]
pub struct RestClientOptions {
    /// API key for authentication
    pub api_key: Option<String>,
    /// Bearer token for authentication
    pub bearer_token: Option<String>,
    /// SDK token for authentication
    pub sdk_token: Option<String>,
    /// Override base URL (optional)
    pub base_url: Option<String>,
    /// Additional root CA (PEM bytes). Appended to the OS trust store;
    /// chains signed by either this CA or an OS-trusted root are accepted.
    /// Bytes without a valid PEM certificate (a DER file, say) make the
    /// constructor throw code 1004.
    pub tls_root_cert_pem: Option<napi::bindgen_prelude::Uint8Array>,
    /// Disable ALL TLS verification (chain + hostname + expiry).
    /// Dev/testing only — exposes MITM risk. Defaults to false.
    pub tls_accept_invalid_certs: Option<bool>,
    /// How long a request may take in all, in milliseconds (default 30000):
    /// from the call to the last byte of the response, with the host name
    /// lookup, a proxy, redirects and the automatic resend. A request that
    /// takes longer rejects with code 3001. Below 1 the constructor throws
    /// code 1004.
    pub request_timeout_ms: Option<f64>,
}

/// WebSocket client options
///
/// Exactly ONE non-empty apiKey, bearerToken, or sdkToken must be provided;
/// an empty or whitespace-only value counts as not provided.
/// reconnect and healthCheck are optional configuration objects.
#[napi(object)]
#[derive(Default)]
pub struct WebSocketClientOptions {
    /// API key for authentication
    pub api_key: Option<String>,
    /// Bearer token for authentication
    pub bearer_token: Option<String>,
    /// SDK token for authentication
    pub sdk_token: Option<String>,
    /// Override base URL (optional). Host and path prefix ONLY — the SDK
    /// appends the version segment.
    pub base_url: Option<String>,
    /// Per-product streaming version, e.g. `{ futopt: 'v1.0' }`.
    /// Omitted products get their latest: stock v1.0, futopt v1.1.
    pub version: Option<StreamingVersionOptions>,
    /// Reconnection configuration (optional)
    pub reconnect: Option<ReconnectOptions>,
    /// Health check configuration (optional)
    #[napi(ts_type = "HealthCheckOptions")]
    pub health_check: Option<HealthCheckInput>,
    /// Additional root CA (PEM bytes). Appended to the OS trust store.
    /// Bytes without a valid PEM certificate (a DER file, say) make
    /// `connect()` reject with code 1004.
    pub tls_root_cert_pem: Option<napi::bindgen_prelude::Uint8Array>,
    /// Disable ALL TLS verification (chain + hostname + expiry).
    /// Dev/testing only — exposes MITM risk. Defaults to false.
    pub tls_accept_invalid_certs: Option<bool>,
    /// What happens while `messageBuffer` messages are unread: `'dropNewest'`
    /// (default) drops new ones and reports them with `messagesDropped`;
    /// `'dropOldest'` drops the oldest unread one instead, so the newest
    /// messages are the ones kept; `'unbounded'` never drops, and memory
    /// grows while listeners lag.
    #[napi(ts_type = "'dropNewest' | 'dropOldest' | 'unbounded'")]
    pub message_overflow: Option<String>,
    /// Unread messages held before `messageOverflow` applies (default 4096).
    /// Up to this many wait in the SDK, and up to this many more may be
    /// queued for `message` listeners that have not run yet. While those
    /// listeners hold up delivery, events wait as well; beyond 1024 unread
    /// events the SDK drops them too. With `'dropOldest'` or `messageMaxAgeMs`
    /// set, at most 256 frames wait for listeners on top of the queue.
    pub message_buffer: Option<u32>,
    /// How long the auth handshake may take once the WebSocket is open, in
    /// milliseconds: from the auth frame being sent until the server's
    /// verdict (default 10000). Applies to the first `connect()` and to
    /// every reconnect; elapsing it fails the attempt with a `TimeoutError`
    /// (code 3001). Must be greater than 0. The server itself allows 60 s.
    pub auth_timeout_ms: Option<f64>,
    /// Longest an unread message may wait, in milliseconds. When the next
    /// message arrives, unread ones older than this are dropped and
    /// reported with `messagesDropped`. Unset (default) means no limit.
    /// Must be greater than 0.
    pub message_max_age_ms: Option<f64>,
}

/// Cap on frames in flight to `message` listeners when delivery must stay
/// fresh (`messageOverflow: 'dropOldest'` or `messageMaxAgeMs` set). A deep
/// second layer of waiting frames would add its own wait on top of the
/// latency bound the SDK's queue enforces, so it is kept shallow.
const FRESH_IN_FLIGHT_LIMIT: usize = 256;

/// A JS error with the code and fields of `err` and this binding's own message.
fn coded_error(env: &Env, err: marketdata_core::MarketDataError, message: impl Into<String>) -> napi::Error {
    let mut info = err.info();
    info.message = message.into();
    crate::errors::js_error(env, &info)
}

/// 1005 for a `subscribe()` / `unsubscribe()` argument that is missing a
/// required field or names it twice.
fn invalid_argument(env: &Env, name: &str, message: impl Into<String>) -> napi::Error {
    let message = message.into();
    let err = marketdata_core::MarketDataError::invalid_parameter(name, message.clone());
    coded_error(env, err, message)
}

/// 1003: an internal runtime operation failed.
fn runtime_info(message: impl Into<String>) -> ErrorInfo {
    ErrorInfo::new(marketdata_core::error_code::RUNTIME, marketdata_core::ErrorKind::Client, message)
}

fn runtime_error(env: &Env, message: impl Into<String>) -> napi::Error {
    crate::errors::js_error(env, &runtime_info(message))
}

/// `messageOverflow` / `messageBuffer` of a `WebSocketClient` (#46).
#[derive(Clone, Copy)]
struct MessageQueueSettings {
    overflow: marketdata_core::MessageOverflow,
    buffer: usize,
    max_age: Option<Duration>,
}

impl MessageQueueSettings {
    fn parse(
        overflow: Option<&str>,
        buffer: Option<u32>,
        max_age: Option<Duration>,
    ) -> Result<Self, String> {
        let overflow = match overflow {
            None | Some("dropNewest") => marketdata_core::MessageOverflow::DropNewest,
            Some("dropOldest") => marketdata_core::MessageOverflow::DropOldest,
            Some("unbounded") => marketdata_core::MessageOverflow::Unbounded,
            Some(other) => {
                return Err(format!(
                    "messageOverflow must be 'dropNewest', 'dropOldest' or 'unbounded', got {other:?}"
                ))
            }
        };
        let buffer = match buffer {
            None => marketdata_core::websocket::DEFAULT_MESSAGE_BUFFER,
            Some(0) => {
                return Err("messageBuffer must be a positive integer".to_string())
            }
            Some(n) => n as usize,
        };
        Ok(Self { overflow, buffer, max_age })
    }

    fn apply(self, config: &mut marketdata_core::ConnectionConfig) {
        config.message_overflow = self.overflow;
        config.message_buffer = self.buffer;
        config.message_max_age = self.max_age;
    }

    /// Frames that may be in flight to `message` listeners at once.
    fn in_flight_limit(self) -> Option<usize> {
        let fresh = self.max_age.is_some()
            || self.overflow == marketdata_core::MessageOverflow::DropOldest;
        let unbounded = self.overflow == marketdata_core::MessageOverflow::Unbounded;
        match (fresh, unbounded) {
            (false, true) => None,
            (false, false) => Some(self.buffer),
            // `buffer` does not bound an unbounded queue, so it says nothing
            // about how deep the second layer may be.
            (true, true) => Some(FRESH_IN_FLIGHT_LIMIT),
            (true, false) => Some(self.buffer.min(FRESH_IN_FLIGHT_LIMIT)),
        }
    }
}

/// Read-only handles on a client's current or last core connection. They
/// outlive the core client, which the worker drops when the connection ends:
/// holding the client itself would keep its stream, and so the event thread,
/// alive.
struct ConnectionHandles {
    state: marketdata_core::ConnectionStateHandle,
    messages_dropped: marketdata_core::MessagesDroppedHandle,
}

/// The [`ConnectionHandles`] of a client's current or last connection; `None`
/// before the first `connect()`.
type ConnectionSlot = Arc<Mutex<Option<ConnectionHandles>>>;

/// Lock `slot`. A poisoned lock still yields the handles: writers only
/// assign, so they can never be left half-updated.
fn lock_connection(slot: &ConnectionSlot) -> std::sync::MutexGuard<'_, Option<ConnectionHandles>> {
    slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Read the handles in `slot`; `None` before the first `connect()`.
fn read_connection<T>(slot: &ConnectionSlot, read: impl FnOnce(&ConnectionHandles) -> T) -> Option<T> {
    lock_connection(slot).as_ref().map(read)
}

/// Per-product streaming version selection.
///
/// The official SDK takes a free-form map and validates at runtime; expressing
/// it as a struct lets TypeScript reject an unknown product at compile time.
/// At runtime an unknown product, a non-string value or a version the
/// product does not serve throws a `TypeError`.
#[napi(object)]
pub struct StreamingVersionOptions {
    /// Stock streaming version. Only "v1.0" is served.
    #[napi(ts_type = "'v1.0'")]
    pub stock: Option<String>,
    /// FutOpt streaming version: "v1.0" or "v1.1" (default).
    ///
    /// v1.1 adds trial-matching (試撮) frames on trades / books — branch on
    /// the frame's `isTrial` before acting on a price.
    #[napi(ts_type = "'v1.0' | 'v1.1'")]
    pub futopt: Option<String>,
}

pub(crate) use marketdata_core::websocket::StreamProduct as WsProduct;

/// The `version` option as core's per-product enums. The constructor's
/// options check has already refused anything core would (#294).
pub(crate) fn parse_ws_versions(
    version: &Option<StreamingVersionOptions>,
) -> napi::Result<(
    marketdata_core::websocket::StockVersion,
    marketdata_core::websocket::FutOptVersion,
)> {
    let entries = version.iter().flat_map(|opts| {
        [("stock", opts.stock.as_deref()), ("futopt", opts.futopt.as_deref())]
            .into_iter()
            .filter_map(|(product, v)| v.map(|v| (product, v)))
    });
    marketdata_core::websocket::version::option::resolve(entries)
        .map_err(|err| napi::Error::new(napi::Status::InvalidArg, crate::options::version_message(&err)))
}

/// Words a `baseUrl` rejection in Node's terms: the option's own name and the
/// version option in Node syntax, not the Rust ones (#316). REST ignores
/// `version_hint`.
pub(crate) const BASE_URL_WORDING: marketdata_core::urls::BaseUrlWording<'static> =
    marketdata_core::urls::BaseUrlWording {
        option: "baseUrl",
        version_hint: "The version comes from the version option, e.g. version: { futopt: 'v1.1' }.",
    };

/// Forwards to [`marketdata_core::websocket::stream_config_worded`], which owns the
/// endpoint rules (#252).
pub(crate) fn build_stream_config(
    auth: &marketdata_core::AuthRequest,
    base_url: Option<&str>,
    product: WsProduct,
    stock_version: marketdata_core::websocket::StockVersion,
    futopt_version: marketdata_core::websocket::FutOptVersion,
) -> Result<marketdata_core::ConnectionConfig, marketdata_core::MarketDataError> {
    marketdata_core::websocket::stream_config_worded(
        auth,
        base_url,
        product,
        stock_version,
        futopt_version,
        BASE_URL_WORDING,
    )
}

/// Command sent to WebSocket worker thread
#[derive(Debug)]
enum WsCommand {
    Subscribe(Subscription),
    Unsubscribe { ids: Vec<String> },
    /// Send a `ping` frame carrying `data` (mirrors 1.x `ping(params)`)
    Ping { data: Option<serde_json::Value> },
    /// Ask the server for its current subscription list (response arrives via `message`)
    QuerySubscriptions,
    /// Measure the round trip to the server (`measureLatency()`)
    MeasureLatency {
        timeout: Option<Duration>,
        reply: tokio::sync::oneshot::Sender<Result<Duration, marketdata_core::MarketDataError>>,
    },
    Disconnect,
}

/// A subscription whose channel `subscribe()` already parsed (#113).
#[derive(Debug)]
enum Subscription {
    Stock(marketdata_core::StockSubscription),
    FutOpt(marketdata_core::FutOptSubscription),
}

impl Subscription {
    async fn send(self, client: &marketdata_core::aio::WebSocketClient) -> Result<(), marketdata_core::MarketDataError> {
        match self {
            Subscription::Stock(sub) => client.subscribe(sub).await,
            Subscription::FutOpt(sub) => client.subscribe_futopt(sub).await,
        }
    }
}

/// A `ping()` argument as the frame's `data` (#23): an object (or any other
/// value) as-is, 1.x style; a string as `{ state }`, as rc.2 sent it; nothing
/// (or `null`) omits `data`.
/// The server ids `unsubscribe()` names: a string, `{ id }` or `{ ids }`.
/// `None` for options naming a `channel` instead; naming both is 1005.
fn unsubscribe_ids(env: &Env, options: &serde_json::Value) -> napi::Result<Option<Vec<String>>> {
    if let Some(s) = options.as_str() {
        return Ok(Some(vec![s.to_string()]));
    }
    let has_ids = options.get("id").is_some() || options.get("ids").is_some();
    if options.get("channel").is_some() {
        if has_ids {
            let err = marketdata_core::MarketDataError::invalid_parameter(
                "channel",
                "cannot be combined with 'id' or 'ids'",
            );
            return Err(crate::errors::to_napi_error(env, err));
        }
        return Ok(None);
    }

    let single = options.get("id").and_then(|v| v.as_str()).map(String::from);
    let batch = options
        .get("ids")
        .and_then(|v| v.as_array())
        .map(|arr| crate::options::string_array("unsubscribe", "ids", arr))
        .transpose()
        .map_err(|message| crate::options::type_error(env.raw(), &message))?;

    match (single, batch) {
        (Some(id), None) => Ok(Some(vec![id])),
        (None, Some(list)) if !list.is_empty() => Ok(Some(list)),
        (None, Some(_)) => Err(invalid_argument(
            env,
            "ids",
            "unsubscribe({ids:[]}) is empty - provide at least one id",
        )),
        (Some(_), Some(_)) => Err(invalid_argument(
            env,
            "ids",
            "unsubscribe() accepts either 'id' or 'ids', not both",
        )),
        (None, None) => Err(invalid_argument(
            env,
            "id",
            "unsubscribe() requires 'id', 'ids' or 'channel'",
        )),
    }
}

/// The `channel` of `unsubscribe()` options, parsed as for `subscribe()` (1005).
fn unsubscribe_channel<C>(env: &Env, options: &serde_json::Value) -> napi::Result<C>
where
    C: std::str::FromStr<Err = marketdata_core::MarketDataError>,
{
    options
        .get("channel")
        .and_then(|v| v.as_str())
        .ok_or_else(|| invalid_argument(env, "channel", "Missing 'channel' field"))?
        .parse::<C>()
        .map_err(|e| crate::errors::to_napi_error(env, e))
}

/// The `symbol` or `symbols` of subscribe-shaped options — exactly one.
/// `call` names the method in error messages.
fn option_symbols(env: &Env, call: &str, options: &serde_json::Value) -> napi::Result<Vec<String>> {
    let single = options.get("symbol").and_then(|v| v.as_str()).map(String::from);
    // A non-string element is a `TypeError` rather than dropped (#294).
    let batch = options
        .get("symbols")
        .and_then(|v| v.as_array())
        .map(|arr| crate::options::string_array(call, "symbols", arr))
        .transpose()
        .map_err(|message| crate::options::type_error(env.raw(), &message))?;
    // Core drops blank symbols, so the frame would name none (#521).
    let all_blank = |list: &[String]| list.iter().all(|s| s.trim().is_empty());
    match (single, batch) {
        (Some(s), None) if !all_blank(std::slice::from_ref(&s)) => Ok(vec![s]),
        (None, Some(list)) if !all_blank(&list) => Ok(list),
        (None, Some(list)) if list.is_empty() => Err(invalid_argument(
            env,
            "symbols",
            format!("{call}({{symbols:[]}}) is empty - provide at least one symbol"),
        )),
        (Some(_), Some(_)) => Err(invalid_argument(
            env,
            "symbols",
            format!("{call}() accepts either 'symbol' or 'symbols', not both"),
        )),
        (Some(_), None) | (None, Some(_)) => Err(invalid_argument(
            env,
            "symbols",
            format!("{call}(): at least one symbol is required"),
        )),
        (None, None) => Err(invalid_argument(
            env,
            "symbols",
            format!("{call}() requires 'symbol' or 'symbols'"),
        )),
    }
}

fn ping_data(params: Option<serde_json::Value>) -> Option<serde_json::Value> {
    match params? {
        serde_json::Value::Null => None,
        serde_json::Value::String(state) => Some(serde_json::json!({ "state": state })),
        value => Some(value),
    }
}

/// Rejection for `connect()` while a connection is open or its first
/// `connect()` is still in progress (#44): core's `AlreadyConnected`, decided
/// here from the worker slot rather than core's client state (#119).
fn already_connected() -> ErrorInfo {
    marketdata_core::MarketDataError::AlreadyConnected.info()
}

/// Rejection for a `connect()` whose connection was given up because
/// `disconnect()` was called before the connection was established (#44):
/// core's `ConnectionAborted` (#121). Also what a `connect()` waiting on an
/// automatic reconnect gets when the connection ends otherwise (#230).
fn connect_aborted() -> Failure {
    Failure::Coded(marketdata_core::MarketDataError::ConnectionAborted.info())
}

/// How long, once `disconnect()` was called, each command made before it may
/// wait for room in core's outbound queue. Ample for a server that reads, so
/// every one of them is sent before the close; one that has stopped reading
/// never makes room (#465).
const CLOSE_GRACE: Duration = Duration::from_millis(100);

/// The worker's end of the notice that `disconnect()` was called, and when.
/// It reaches a worker waiting on a command, which `WsCommand::Disconnect`,
/// queued behind it, does not (#465). The other end being dropped counts as
/// well: the client was garbage collected.
struct CloseRequest {
    called: tokio::sync::watch::Receiver<Option<Instant>>,
    at: Option<Instant>,
    /// The other reason to close, and not to wait for the server then.
    env_ended: EnvEnded,
}

fn close_request(env_ended: EnvEnded) -> (tokio::sync::watch::Sender<Option<Instant>>, CloseRequest) {
    let (tx, called) = tokio::sync::watch::channel(None);
    (tx, CloseRequest { called, at: None, env_ended })
}

impl CloseRequest {
    /// Wait for the notice; when it was given.
    async fn requested(&mut self) -> Instant {
        if let Some(at) = self.at {
            return at;
        }
        let called = self.called.wait_for(Option::is_some).await.ok().and_then(|at| *at);
        *self.at.insert(called.unwrap_or_else(Instant::now))
    }

    /// Wait for `disconnect()` itself. The client being collected does not
    /// count: its pending `connect()` still settles as the server answers.
    async fn disconnect_called(&mut self) {
        if self.called.wait_for(Option::is_some).await.is_err() {
            std::future::pending::<()>().await;
        }
    }

    /// Wait until a command that has been waiting since `since` is to be given
    /// up: [`CLOSE_GRACE`] after the notice or `since`, whichever is later, so
    /// that the commands before it do not use up its time (#478), but no later
    /// than the close's own timeout. At once when the environment has ended.
    async fn grace_over(&mut self, since: Instant) {
        let mut env_ended = self.env_ended.clone();
        tokio::select! {
            () = env_ended.wait() => {}
            () = self.requested_grace_over(since) => {}
        }
    }

    async fn requested_grace_over(&mut self, since: Instant) {
        let at = self.requested().await;
        let until = (at.max(since) + CLOSE_GRACE).min(at + marketdata_core::aio::DEFAULT_SHUTDOWN_TIMEOUT);
        tokio::time::sleep_until(until.into()).await;
    }
}

/// Core's `connect()`, aborted by `disconnect()` (#477): core then gives the
/// connection up with `ConnectionAborted` and emits one `Disconnected`, which
/// the stream reader settles the `connect()` Promise with. Aborted too when
/// the environment ends, or not started if it has (#519).
fn connect_or_abort(
    rt: &tokio::runtime::Runtime,
    client: &marketdata_core::aio::WebSocketClient,
    close: &mut CloseRequest,
) -> Result<(), marketdata_core::MarketDataError> {
    let mut env_ended = close.env_ended.clone();
    if env_ended.now() {
        return Err(marketdata_core::MarketDataError::ConnectionAborted);
    }
    rt.block_on(async {
        let connect = client.connect();
        tokio::pin!(connect);
        tokio::select! {
            biased;
            result = connect.as_mut() => return result,
            () = close.disconnect_called() => {}
            () = env_ended.wait() => {}
        }
        // Together: core's disconnect() waits for connect() to let go.
        // disconnect() first, so that connect() cannot also report a failure.
        let (_, result) = tokio::join!(biased; close_or_cut(client, env_ended, client.disconnect()), connect);
        result
    })
}

/// Run `command`, the next one in order. `false` once the connection is
/// closed: by `Disconnect`, or because `disconnect()` was called and the
/// command waited for the server for longer than [`CLOSE_GRACE`], or the
/// environment ended while it waited; the ones behind it are then not sent
/// either.
///
/// Failures are not reported: the calls returned when they queued it.
fn run_command(
    rt: &tokio::runtime::Runtime,
    client: &Arc<marketdata_core::aio::WebSocketClient>,
    close: &mut CloseRequest,
    command: WsCommand,
) -> bool {
    let send = async {
        match command {
            WsCommand::Subscribe(sub) => {
                let _ = sub.send(client).await;
            }
            WsCommand::Unsubscribe { ids } => {
                let _ = client.unsubscribe(ids).await;
            }
            WsCommand::Ping { data } => {
                let _ = client.send(marketdata_core::WebSocketRequest::new("ping", data)).await;
            }
            WsCommand::QuerySubscriptions => {
                let _ = client.send(marketdata_core::WebSocketRequest::subscriptions()).await;
            }
            WsCommand::MeasureLatency { timeout, reply } => {
                // Spawned: waiting for the pong must not hold up the commands
                // behind it.
                let client = Arc::clone(client);
                tokio::spawn(async move {
                    let _ = reply.send(client.measure_latency(timeout).await);
                });
            }
            WsCommand::Disconnect => return false,
        }
        true
    };
    let since = Instant::now();
    let open = rt.block_on(async {
        tokio::select! {
            // A command that need not wait is sent, however late.
            biased;
            open = send => open,
            () = close.grace_over(since) => false,
        }
    });
    if !open {
        close_connection(rt, client, close);
    }
    open
}

/// Close the connection within core's usual timeout, counted from the
/// `disconnect()` call.
///
/// Core's shutdown emits `Disconnected` on its stream and the stream reader
/// forwards it; firing here too duplicates the callback (#22).
///
/// Once the environment has ended, the socket is closed without waiting for
/// the server or telling it, as when the process exits (#519).
fn close_connection(
    rt: &tokio::runtime::Runtime,
    client: &marketdata_core::aio::WebSocketClient,
    close: &mut CloseRequest,
) {
    let env_ended = close.env_ended.clone();
    rt.block_on(close_or_cut(client, env_ended, async {
        let waited = close.requested().await.elapsed();
        client
            .shutdown_with_timeout(marketdata_core::aio::DEFAULT_SHUTDOWN_TIMEOUT.saturating_sub(waited))
            .await
    }));
}

/// Run `close`, one of core's graceful closes, or close the socket at once
/// when the environment ends or has ended.
async fn close_or_cut(
    client: &marketdata_core::aio::WebSocketClient,
    mut env_ended: EnvEnded,
    close: impl std::future::Future<Output = Result<(), marketdata_core::MarketDataError>>,
) {
    tokio::select! {
        biased;
        () = env_ended.wait() => {}
        _ = close => return,
    }
    let _ = client.force_close().await;
}

/// The worker thread that owns a client's connection (#44).
struct Worker {
    tx: std::sync::mpsc::Sender<WsCommand>,
    /// See [`CloseRequest`].
    close: tokio::sync::watch::Sender<Option<Instant>>,
    handle: thread::JoinHandle<()>,
    /// Set once the connection is on its way out for good: `disconnect()` was
    /// called, authentication failed, or core stopped with no reconnect left.
    /// Always set *before* the JS side can observe the end (a `disconnect` /
    /// `error` callback, a rejected `connect()`), so calling `connect()` from
    /// there is accepted rather than racing the worker's exit.
    ending: Arc<AtomicBool>,
    /// Whether the first authentication has been reported (#44).
    decision: AuthDecision,
    /// The connection's pending `connect()` calls (#230).
    auth: AuthSlot,
    /// The sink's [`EventSink::auth_delivered`].
    auth_delivered: Arc<AtomicU8>,
    client: ClientSlot,
}

/// A client's current worker, shared by every `ws.stock` / `ws.futopt` wrapper.
type WorkerSlot = Arc<Mutex<Option<Worker>>>;

/// What `connect()` does with the client's worker slot.
enum Claim {
    /// Start a new worker, joining the previous one's thread (if any) first.
    Fresh(Option<thread::JoinHandle<()>>),
    /// Wait on the current worker's automatic reconnect (#230).
    Join(PendingConnect),
}

/// Decide what `connect()` does with `slot`, shared by stock and futopt.
///
/// A worker that is ending (or already gone) is taken out and its handle
/// returned: the new worker joins it before connecting, so the old
/// connection is torn down before the new one replaces it.
///
/// A live worker's connection is judged as the JS thread has seen it (#230),
/// so that a `connect()` from a `disconnect` listener joins the reconnect
/// even if core has already reconnected:
///
/// - its first `connect()` is still in progress (no `authenticated` delivered
///   yet), or `authenticated` was the last of `authenticated` /
///   `unauthenticated` / `disconnect` delivered: rejected with 2011;
/// - the reader has forwarded an `Authenticated` the JS thread has not
///   delivered yet: resolved with its `data`;
/// - otherwise it is reconnecting: settled with the reconnect's outcome.
fn claim_worker_slot(slot: &mut Option<Worker>) -> Result<Claim, ErrorInfo> {
    match slot.take() {
        None => Ok(Claim::Fresh(None)),
        Some(worker)
            if worker.ending.load(Ordering::SeqCst) || worker.handle.is_finished() =>
        {
            Ok(Claim::Fresh(Some(worker.handle)))
        }
        Some(worker) => {
            let claim = join_reconnect(&worker);
            *slot = Some(worker);
            claim.map(Claim::Join)
        }
    }
}

/// See [`claim_worker_slot`], for a worker that is not ending.
fn join_reconnect(worker: &Worker) -> Result<PendingConnect, ErrorInfo> {
    if worker.decision.load(Ordering::SeqCst) == AUTH_PENDING
        || worker.auth_delivered.load(Ordering::SeqCst) != DELIVERED_LOST
    {
        return Err(already_connected());
    }
    let reconnect = worker
        .client
        .get()
        .map(|client| JoinedReconnect { client: client.clone(), auth: Arc::clone(&worker.auth) });
    let (tx, rx) = tokio::sync::oneshot::channel();
    // Under the lock the reader updates `last_auth` in, so this either sees
    // the authentication or is settled by it. If the connection ends
    // meanwhile, the settlement queued when its stream closes follows this.
    let mut waiters = lock_auth(&worker.auth);
    match &waiters.last_auth {
        Some(data) => {
            let _ = tx.send(AuthOutcome::Authenticated(data.clone()));
        }
        None => waiters.waiting.push(tx),
    }
    Ok(PendingConnect { rx, reconnect })
}

/// Queue `command` for the running worker. Not being connected is 2001: no
/// worker, or one whose connection is over or being closed (`ending`). A
/// connection being made or re-made accepts the command.
fn queue_command(slot: &WorkerSlot, command: WsCommand, name: &str) -> Result<(), ErrorInfo> {
    let not_connected = |message: String| {
        let mut info = marketdata_core::MarketDataError::connection_error(message.clone()).info();
        info.message = message;
        info
    };
    let guard = slot.lock().map_err(|e| runtime_info(format!("Lock error: {}", e)))?;
    let worker = guard
        .as_ref()
        .filter(|worker| !worker.ending.load(Ordering::SeqCst) && !worker.handle.is_finished())
        .ok_or_else(|| not_connected("Not connected. Call connect() first.".to_string()))?;
    worker
        .tx
        .send(command)
        .map_err(|_| not_connected(format!("Failed to send {} command", name)))
}

/// [`queue_command`] for the synchronous methods.
fn send_command(env: &Env, slot: &WorkerSlot, command: WsCommand, name: &str) -> napi::Result<()> {
    queue_command(slot, command, name).map_err(|info| crate::errors::js_error(env, &info))
}

/// `measureLatency()`: ask the worker's core client for the round trip,
/// in milliseconds.
async fn measure_latency(slot: WorkerSlot, timeout_ms: Option<f64>) -> napi::Result<Settled> {
    let timeout = match timeout_ms {
        None => None,
        Some(ms) if ms.is_finite() && ms >= 0.0 => Some(Duration::from_millis(ms as u64)),
        Some(_) => {
            return Ok(Settled::from(Err(marketdata_core::MarketDataError::invalid_parameter(
                "timeoutMs",
                "must be a positive number",
            ))));
        }
    };
    let (reply, rx) = tokio::sync::oneshot::channel();
    // 2010 when not connected, as in every other language (#150).
    if queue_command(&slot, WsCommand::MeasureLatency { timeout, reply }, "measureLatency").is_err() {
        return Ok(Settled::from(Err(marketdata_core::MarketDataError::ClientClosed)));
    }
    // The worker ended without answering: its connection is gone.
    let result = rx.await.unwrap_or(Err(marketdata_core::MarketDataError::ClientClosed));
    Ok(Settled::from(result.map(|rtt| serde_json::Value::from(rtt.as_secs_f64() * 1000.0))))
}

/// Mark the worker as ending and ask it to disconnect; no-op without one.
fn request_disconnect(env: &Env, slot: &WorkerSlot) -> napi::Result<()> {
    let guard = slot
        .lock()
        .map_err(|e| runtime_error(env, format!("Lock error: {}", e)))?;
    if let Some(worker) = guard.as_ref() {
        worker.ending.store(true, Ordering::SeqCst);
        // A repeated call does not extend the first one's timeout.
        worker.close.send_if_modified(|at| {
            let first = at.is_none();
            at.get_or_insert_with(Instant::now);
            first
        });
        let _ = worker.tx.send(WsCommand::Disconnect);
    }
    Ok(())
}

/// One `on()` / `once()` registration (#307).
struct Registration {
    /// The function as registered: called, and what `off()` compares against.
    original: Listener,
    /// The client `on()` was called on, held weakly (see [`weak_object`]).
    /// For 1.x compatibility the listener runs with `this` set to it, as an
    /// EventEmitter's do; see [`listener_this`] for when it has been
    /// collected.
    ///
    /// Not a strong reference: the client holds these registrations through
    /// its `Arc<Listeners>`, and a strong reference from Rust is a GC root, so
    /// the client would never be collected once a listener was registered.
    ///
    /// `original` is strong, though, so a listener closure that captures the
    /// client itself — `const s = ws.stock; s.on('message', () =>
    /// s.subscribe(...))` — still keeps it alive until the listener is
    /// removed; MIGRATION §12 suggests `removeAllListeners()` before
    /// dropping such a client.
    client: WeakObject,
    /// Removed before its first call, as `EventEmitter.once` does.
    once: bool,
}

/// The listeners of each event, in registration order. For 1.x
/// compatibility (#307), `on()` adds one, as the 1.x EventEmitter did, rather
/// than replacing the previous one; `once` / `off` / `removeAllListeners` /
/// `listenerCount` follow the EventEmitter too.
///
/// Shared as `Arc`s so [`call_listener`] can release the lock before calling.
#[derive(Default)]
struct EventCallbacks {
    message: Vec<Arc<Registration>>,
    connect: Vec<Arc<Registration>>,
    disconnect: Vec<Arc<Registration>>,
    reconnect: Vec<Arc<Registration>>,
    error: Vec<Arc<Registration>>,
    authenticated: Vec<Arc<Registration>>,
    unauthenticated: Vec<Arc<Registration>>,
    messages_dropped: Vec<Arc<Registration>>,
}

impl EventCallbacks {
    fn slot(&mut self, event: &str) -> Option<&mut Vec<Arc<Registration>>> {
        match event {
            "message" => Some(&mut self.message),
            "connect" => Some(&mut self.connect),
            "disconnect" => Some(&mut self.disconnect),
            "reconnect" => Some(&mut self.reconnect),
            "error" => Some(&mut self.error),
            "authenticated" => Some(&mut self.authenticated),
            "unauthenticated" => Some(&mut self.unauthenticated),
            "messagesDropped" => Some(&mut self.messages_dropped),
            _ => None,
        }
    }
}

/// A client's listeners, shared by its connections' [`EventSink`]s.
struct Listeners {
    callbacks: Mutex<EventCallbacks>,
    /// Whether any `message` listener is registered. Read by the worker for
    /// every frame (see [`EventSink::emit_message`]).
    has_message: AtomicBool,
    /// Throttles the reports of failed listeners (#83), across the client's
    /// connections.
    callback_failures: Mutex<marketdata_core::websocket::ReportThrottle>,
    /// Carries a close made soon after an automatic reconnect to the next
    /// `connect()`, and whether the 3006 warning was given, across the
    /// client's connections: each has its own core client (#226, #242).
    reconnect_conflict: marketdata_core::ReconnectConflictHandle,
    /// The credential each of the client's connections authenticates with,
    /// for `setCredentials()` to change between and during them (#322).
    credentials: marketdata_core::CredentialsHandle,
    /// Makes a new wrapper of the client these listeners belong to, for
    /// [`listener_this`]. Set by the first `on()`.
    root_factory: std::sync::OnceLock<RootFactory>,
    /// The wrapper [`listener_this`] last made, held weakly.
    root: Mutex<Option<WeakObject>>,
}

/// A new `ws.stock` / `ws.futopt` wrapper sharing the given listeners.
type RootFactory = Box<dyn Fn(&Env, Arc<Listeners>) -> napi::Result<sys::napi_value> + Send + Sync>;

/// A JS object held weakly: a `WeakRef`'s `deref`, bound to it. A function
/// reference, so it may be dropped on any thread, unlike a raw weak
/// `napi_ref`.
type WeakObject = Listener;

/// What this module keeps per environment (the main thread, or one
/// `worker_threads` worker), as the environment's instance data.
struct EnvData {
    intrinsics: std::cell::OnceCell<Intrinsics>,
    ended: EnvEnded,
}

/// The [`EnvData`] of `env`, created on first use. On the JS thread.
fn env_data(env: &Env) -> napi::Result<&'static EnvData> {
    if let Some(data) = env.get_instance_data::<EnvData>()? {
        return Ok(data);
    }
    let (ended, receiver) = tokio::sync::watch::channel(false);
    // Only a notice: the hook must not hold up the thread that ends. It waits
    // at most for a release in progress (see `EnvBound`).
    env.add_env_cleanup_hook(ended, |ended| {
        ended.send_replace(true);
    })?;
    env.set_instance_data(EnvData { intrinsics: std::cell::OnceCell::new(), ended: EnvEnded(receiver) }, (), |_| {})?;
    env.get_instance_data::<EnvData>()?
        .map(|data| &*data)
        .ok_or_else(|| runtime_error(env, "Failed to keep the environment's data"))
}

/// Whether the environment a connection was made in has ended (#519): a
/// worker that was terminated, called `process.exit()` or threw, or the main
/// thread exiting. Nothing can use the connection any more, or close it.
#[derive(Clone)]
struct EnvEnded(tokio::sync::watch::Receiver<bool>);

impl EnvEnded {
    fn now(&self) -> bool {
        *self.0.borrow()
    }

    async fn wait(&mut self) {
        // The sender is dropped only by the hook, after it has sent.
        let _ = self.0.wait_for(|ended| *ended).await;
    }
}

/// The built-ins [`weak_object`] uses, looked up on its first call in an
/// environment and kept in the environment's [`EnvData`]: replacing
/// `globalThis.WeakRef` or `Function.prototype.bind` afterwards does not make
/// `on()` fail.
struct Intrinsics {
    weak_ref: Listener,
    deref: Listener,
    bind: Listener,
}

fn intrinsics(env: &Env) -> napi::Result<&'static Intrinsics> {
    let data = env_data(env)?;
    if let Some(intrinsics) = data.intrinsics.get() {
        return Ok(intrinsics);
    }
    let raw = env.raw();
    let failed = || {
        clear_exception(raw);
        runtime_error(env, "Failed to look up WeakRef")
    };
    let function_ref = |value: sys::napi_value| {
        unsafe {
            <Function<'_, EventArgs, Unknown<'static>> as napi::bindgen_prelude::FromNapiValue>::from_napi_value(raw, value)
        }?
        .create_ref()
    };
    let mut global = std::ptr::null_mut();
    if unsafe { sys::napi_get_global(raw, &mut global) } != sys::Status::napi_ok {
        return Err(failed());
    }
    let weak_ref = named_property(raw, global, c"WeakRef").ok_or_else(failed)?;
    let prototype = named_property(raw, weak_ref, c"prototype").ok_or_else(failed)?;
    let deref = named_property(raw, prototype, c"deref").ok_or_else(failed)?;
    let function = named_property(raw, global, c"Function").ok_or_else(failed)?;
    let prototype = named_property(raw, function, c"prototype").ok_or_else(failed)?;
    let bind = named_property(raw, prototype, c"bind").ok_or_else(failed)?;
    let intrinsics = Intrinsics {
        weak_ref: function_ref(weak_ref)?,
        deref: function_ref(deref)?,
        bind: function_ref(bind)?,
    };
    Ok(data.intrinsics.get_or_init(|| intrinsics))
}

/// Hold `object` weakly (see [`WeakObject`]).
fn weak_object(env: &Env, object: sys::napi_value) -> napi::Result<WeakObject> {
    let raw = env.raw();
    let failed = || {
        clear_exception(raw);
        runtime_error(env, "Failed to create a WeakRef")
    };
    let intrinsics = intrinsics(env)?;
    let constructor = intrinsics.weak_ref.borrow_back(env)?;
    let mut weak = std::ptr::null_mut();
    let args = [object];
    if unsafe { sys::napi_new_instance(raw, constructor.raw(), args.len(), args.as_ptr(), &mut weak) } != sys::Status::napi_ok {
        return Err(failed());
    }
    // `Function.prototype.bind.call(WeakRef.prototype.deref, weak)`
    let deref = intrinsics.deref.borrow_back(env)?;
    let bind = intrinsics.bind.borrow_back(env)?;
    let bound = call_function(raw, deref.raw(), bind.raw(), &[weak]).map_err(|_| failed())?;
    let bound = unsafe {
        <Function<'_, EventArgs, Unknown<'static>> as napi::bindgen_prelude::FromNapiValue>::from_napi_value(raw, bound)
    }?;
    bound.create_ref()
}

/// The object `weak` holds, unless it has been collected.
fn deref_object(env: &Env, weak: &WeakObject) -> Option<sys::napi_value> {
    let raw = env.raw();
    let deref = weak.borrow_back(env).ok()?;
    let object = call_function(raw, undefined(raw), deref.raw(), &[]).ok()?;
    (type_of(raw, object) == Some(sys::ValueType::napi_object)).then_some(object)
}

/// `this` for `registration`'s listener: the client `on()` was called on, or,
/// once that wrapper has been collected, another wrapper of the same client
/// — the one made last time, or a new one. Wrappers share their state, so
/// `this.subscribe(...)` works the same on either. `undefined` only if no
/// wrapper can be made.
fn listener_this(listeners: &Arc<Listeners>, env: &Env, registration: &Registration) -> sys::napi_value {
    if let Some(client) = deref_object(env, &registration.client) {
        return client;
    }
    let raw = env.raw();
    let mut root = listeners.root.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(client) = root.as_ref().and_then(|weak| deref_object(env, weak)) {
        return client;
    }
    let Some(factory) = listeners.root_factory.get() else { return undefined(raw) };
    match factory(env, Arc::clone(listeners)) {
        Ok(client) => {
            *root = weak_object(env, client).ok();
            client
        }
        Err(_) => {
            clear_exception(raw);
            undefined(raw)
        }
    }
}

impl Listeners {
    fn new(credentials: marketdata_core::CredentialsHandle) -> Self {
        Self {
            callbacks: Mutex::default(),
            has_message: AtomicBool::default(),
            callback_failures: Mutex::default(),
            reconnect_conflict: marketdata_core::ReconnectConflictHandle::default(),
            credentials,
            root_factory: std::sync::OnceLock::new(),
            root: Mutex::default(),
        }
    }

    /// A panic while holding the lock must not silence the events that
    /// report it (#25).
    fn lock(&self) -> std::sync::MutexGuard<'_, EventCallbacks> {
        self.callbacks.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The listeners one emission of `event` calls: those registered now, in
    /// order. `once` registrations are removed as they are taken, so a
    /// listener added or removed while they run only affects later emissions,
    /// as with an EventEmitter.
    fn take_for_emit(&self, event: &str) -> Vec<Arc<Registration>> {
        let mut callbacks = self.lock();
        let Some(slot) = callbacks.slot(event) else { return Vec::new() };
        let taken = slot.clone();
        if taken.iter().any(|registration| registration.once) {
            slot.retain(|registration| !registration.once);
            self.changed(event, slot);
        }
        taken
    }

    fn count(&self, event: &str) -> usize {
        self.lock().slot(event).map_or(0, |slot| slot.len())
    }

    /// Keep [`Self::has_message`] in step with `event`'s new `slot`.
    fn changed(&self, event: &str, slot: &[Arc<Registration>]) {
        if event == "message" {
            self.has_message.store(!slot.is_empty(), Ordering::SeqCst);
        }
    }
}

/// `on()` / `addListener()` / `once()`, shared by the stock and futopt
/// clients: adds `callback` to `event`'s listeners, called with `this` set to
/// `client` (see [`listener_this`]). `root` makes the client's
/// [`RootFactory`] on first use.
fn add_listener(
    listeners: &Listeners,
    env: &Env,
    client: &Object,
    event: &str,
    callback: Function<'_, EventArgs, Unknown<'static>>,
    once: bool,
    root: impl FnOnce() -> RootFactory,
) -> napi::Result<()> {
    let registration = Arc::new(Registration {
        original: callback.create_ref()?,
        client: weak_object(env, client.raw())?,
        once,
    });
    listeners.root_factory.get_or_init(root);
    let mut callbacks = listeners.lock();
    let slot = callbacks.slot(event).ok_or_else(|| {
        invalid_argument(env, "event", format!(
            "Unknown event type: {}. Valid events: message, connect, disconnect, reconnect, error, authenticated, unauthenticated, messagesDropped",
            event
        ))
    })?;
    slot.push(registration);
    listeners.changed(event, slot);
    Ok(())
}

/// `off()` / `removeListener()`: removes the most recently added
/// registration of `callback` for `event`, as an EventEmitter does. Nothing
/// happens if there is none, or `event` is not one of the client's events.
fn remove_listener(
    listeners: &Listeners,
    env: &Env,
    event: &str,
    callback: Function<'_, EventArgs, Unknown<'static>>,
) -> napi::Result<()> {
    let raw = env.raw();
    let mut callbacks = listeners.lock();
    let Some(slot) = callbacks.slot(event) else { return Ok(()) };
    let found = slot.iter().rposition(|registration| {
        let Ok(original) = registration.original.borrow_back(env) else { return false };
        let mut equal = false;
        let status = unsafe { sys::napi_strict_equals(raw, original.raw(), callback.raw(), &mut equal) };
        status == sys::Status::napi_ok && equal
    });
    if let Some(index) = found {
        slot.remove(index);
        listeners.changed(event, slot);
    }
    Ok(())
}

/// `removeAllListeners(event?)`: the listeners of `event`, or of every event.
fn remove_all_listeners(listeners: &Listeners, event: Option<&str>) {
    let mut callbacks = listeners.lock();
    match event {
        Some(event) => {
            if let Some(slot) = callbacks.slot(event) {
                slot.clear();
                listeners.changed(event, slot);
            }
        }
        None => {
            *callbacks = EventCallbacks::default();
            listeners.has_message.store(false, Ordering::SeqCst);
        }
    }
}

/// WebSocket client for real-time market data (JavaScript wrapper)
///
/// # JavaScript Usage
///
/// ```javascript
/// const { WebSocketClient } = require('@fugle/marketdata');
///
/// // Create client with API key
/// const ws = new WebSocketClient({ apiKey: 'your-api-key' });
///
/// // Register event handlers for stock data
/// ws.stock.on('message', (data) => console.log(JSON.parse(data)));
/// ws.stock.on('connect', () => console.log('Connected!'));
/// ws.stock.on('error', (err) => console.error(err));
///
/// // Connect and subscribe
/// async function main() {
///   await ws.stock.connect();
///   ws.stock.subscribe({ channel: 'trades', symbol: '2330' });
/// }
/// main().catch(console.error);
/// ```
#[napi]
pub struct WebSocketClient {
    auth: marketdata_core::AuthRequest,
    base_url: Option<String>,
    stock_version: marketdata_core::websocket::StockVersion,
    futopt_version: marketdata_core::websocket::FutOptVersion,
    reconnect_config: marketdata_core::ReconnectionConfig,
    health_check_config: marketdata_core::HealthCheckConfig,
    tls_config: marketdata_core::TlsConfig,
    message_queue: MessageQueueSettings,
    /// `authTimeoutMs`, validated in the constructor (#199).
    auth_timeout: Duration,
    // Shared state for child clients — created once in constructor so that
    // every `ws.stock` / `ws.futopt` getter access shares the same Arcs.
    stock_callbacks: Arc<Listeners>,
    stock_worker: WorkerSlot,
    stock_connection: ConnectionSlot,
    futopt_callbacks: Arc<Listeners>,
    futopt_worker: WorkerSlot,
    futopt_connection: ConnectionSlot,
}

#[napi]
impl WebSocketClient {
    /// Create a new WebSocket client with configuration
    ///
    /// @param options - Client configuration options
    /// @throws {Error} If validation fails (zero or multiple auth methods, invalid config values)
    ///
    /// @example
    /// ```javascript
    /// const { WebSocketClient } = require('@fugle/marketdata');
    ///
    /// // Simple usage with defaults
    /// const ws = new WebSocketClient({ apiKey: 'your-key' });
    ///
    /// // Custom reconnection config
    /// const ws = new WebSocketClient({
    ///   apiKey: 'your-key',
    ///   reconnect: { maxAttempts: 10, initialDelayMs: 2000 }
    /// });
    ///
    /// // Enable health check
    /// const ws = new WebSocketClient({
    ///   apiKey: 'your-key',
    ///   healthCheck: { probeEnabled: true, idleProbeAfterMs: 10000 }
    /// });
    /// ```
    #[napi(constructor, ts_args_type = "options: WebSocketClientOptions")]
    pub fn new(env: Env, options: crate::options::Checked<WebSocketClientOptions>) -> napi::Result<Self> {
        // The JS object was checked against `options::WEBSOCKET_CLIENT_FIELDS`
        // before this conversion (#294): unknown keys and wrong types are a
        // `TypeError` already.
        let options = options.0;
        use marketdata_core::{DEFAULT_MAX_ATTEMPTS, DEFAULT_INITIAL_DELAY_MS, DEFAULT_MAX_DELAY_MS};
        use std::time::Duration;

        // Core requires exactly one non-blank credential (ConfigError, 1004)
        // and sends it in the auth frame field matching its kind (#91).
        let auth = marketdata_core::AuthRequest::from(
            marketdata_core::Auth::from_credentials(
                options.api_key,
                options.bearer_token,
                options.sdk_token,
            )
            .map_err(|e| crate::errors::to_napi_error(&env, e))?,
        );

        let (stock_version, futopt_version) = parse_ws_versions(&options.version)?;
        // Same rule as `authTimeoutMs`: below 1 ms is 0, which is refused.
        let message_max_age = match options.message_max_age_ms {
            None => None,
            Some(ms) => match crate::options::millis(ms) {
                0 => {
                    return Err(crate::errors::to_napi_error(
                        &env,
                        marketdata_core::MarketDataError::ConfigError(
                            "messageMaxAgeMs must be greater than 0".to_string(),
                        ),
                    ))
                }
                ms => Some(Duration::from_millis(ms)),
            },
        };
        let message_queue = MessageQueueSettings::parse(
            options.message_overflow.as_deref(),
            options.message_buffer,
            message_max_age,
        )
        .map_err(|message| {
            let err = marketdata_core::MarketDataError::ConfigError(message.clone());
            coded_error(&env, err, message)
        })?;
        // Core validates it (ConfigError, 1004): 0 or negative is refused.
        let auth_timeout = match options.auth_timeout_ms {
            None => marketdata_core::websocket::DEFAULT_AUTH_TIMEOUT,
            Some(ms) => marketdata_core::websocket::auth_timeout_from_millis(
                crate::options::millis(ms),
            )
            .map_err(|e| crate::errors::to_napi_error(&env, e))?,
        };

        // Resolve both endpoints now so a bad `baseUrl` throws from the
        // constructor rather than from `.stock.connect()` much later. Matches
        // the official SDK, which rejects a versioned baseUrl up front.
        for product in [WsProduct::Stock, WsProduct::FutOpt] {
            build_stream_config(
                &auth,
                options.base_url.as_deref(),
                product,
                stock_version,
                futopt_version,
            )
            .map_err(|e| crate::errors::to_napi_error(&env, e))?;
        }

        // Build reconnection config with validation via core. Omitting
        // `options.reconnect` uses the core default (auto-reconnect on,
        // unlimited attempts); `{ reconnect: { enabled: false } }` turns it off.
        let reconnect_cfg = if let Some(r) = &options.reconnect {
            let max = r.max_attempts.unwrap_or(DEFAULT_MAX_ATTEMPTS);
            let initial = Duration::from_millis(
                r.initial_delay_ms.map(crate::options::millis).unwrap_or(DEFAULT_INITIAL_DELAY_MS)
            );
            let max_delay = Duration::from_millis(
                r.max_delay_ms.map(crate::options::millis).unwrap_or(DEFAULT_MAX_DELAY_MS)
            );
            let mut cfg = marketdata_core::ReconnectionConfig::new(max, initial, max_delay)
                .map_err(|e| crate::errors::to_napi_error(&env, e))?;
            // Honor explicit opt-out: `{ reconnect: { enabled: false } }`.
            if let Some(enabled) = r.enabled {
                cfg.enabled = enabled;
            }
            cfg
        } else {
            marketdata_core::ReconnectionConfig::default()
        };

        // Build health check config with validation via core. 1.x fields are
        // ignored as before, and warned about once the options are accepted
        // (#262); nothing below fails.
        let health_check = options.health_check.unwrap_or_default();
        let health_check_cfg = health_check
            .options
            .to_core()
            .map_err(|e| crate::errors::to_napi_error(&env, e))?;
        health_check.warn_legacy_fields(&env);

        // Build TLS config from options. Default config matches previous
        // behaviour (OS trust store, no overrides); custom CA / accept_invalid
        // flow through to the worker thread's ConnectionConfig.
        let mut tls_config = marketdata_core::TlsConfig::default();
        tls_config.root_cert_pem = options.tls_root_cert_pem.map(|arr| arr.to_vec());
        tls_config.accept_invalid_certs = options.tls_accept_invalid_certs.unwrap_or(false);

        let credentials = || {
            marketdata_core::CredentialsHandle::new(auth.clone())
                .map_err(|e| crate::errors::to_napi_error(&env, e))
        };
        let (stock_credentials, futopt_credentials) = (credentials()?, credentials()?);

        Ok(Self {
            auth,
            base_url: options.base_url,
            stock_version,
            futopt_version,
            reconnect_config: reconnect_cfg,
            health_check_config: health_check_cfg,
            tls_config,
            message_queue,
            auth_timeout,
            stock_callbacks: Arc::new(Listeners::new(stock_credentials)),
            stock_worker: Arc::new(Mutex::new(None)),
            stock_connection: Arc::new(Mutex::new(None)),
            futopt_callbacks: Arc::new(Listeners::new(futopt_credentials)),
            futopt_worker: Arc::new(Mutex::new(None)),
            futopt_connection: Arc::new(Mutex::new(None)),
        })
    }

    /// Replace the credential both `ws.stock` and `ws.futopt` authenticate
    /// with from their next connection attempt on: the next `connect()` or
    /// automatic reconnect. Any of the three kinds may replace any other. A
    /// connection already authenticated is not authenticated again.
    /// `ws.stock.setCredentials()` changes the stock client's alone.
    ///
    /// Call it before a token expires. Rejected credentials still end
    /// automatic reconnection; set a new credential, then `connect()`.
    ///
    /// @param credentials - Exactly one of apiKey, bearerToken, sdkToken
    /// @throws {TypeError} If `credentials` is not an object of those keys
    ///   holding strings
    /// @throws {Error} code 1004 unless exactly one non-empty credential is
    ///   given; the current credential is then kept
    ///
    /// @example
    /// ```javascript
    /// ws.setCredentials({ sdkToken: newToken });
    /// ```
    #[napi(ts_args_type = "credentials: Credentials")]
    pub fn set_credentials(&self, env: Env, credentials: crate::options::Checked<Credentials>) -> napi::Result<()> {
        let auth = credentials.0.into_auth().map_err(|e| crate::errors::to_napi_error(&env, e))?;
        for listeners in [&self.stock_callbacks, &self.futopt_callbacks] {
            listeners.credentials.set(auth.clone()).map_err(|e| crate::errors::to_napi_error(&env, e))?;
        }
        Ok(())
    }

    /// Get the stock WebSocket client for real-time stock data.
    ///
    /// Every access returns a new JS wrapper but all wrappers share the same
    /// underlying state (callbacks, connection state, command channel), so the
    /// legacy `ws.stock.on(...); ws.stock.connect()` pattern works correctly.
    #[napi(getter)]
    pub fn stock(&self) -> StockWebSocketClient {
        StockWebSocketClient::from_shared(
            self.auth.clone(),
            self.base_url.clone(),
            self.stock_version,
            self.futopt_version,
            self.reconnect_config.clone(),
            self.health_check_config.clone(),
            self.tls_config.clone(),
            self.message_queue,
            self.auth_timeout,
            Arc::clone(&self.stock_callbacks),
            Arc::clone(&self.stock_worker),
            Arc::clone(&self.stock_connection),
        )
    }

    /// Get the FutOpt WebSocket client for real-time futures/options data.
    ///
    /// Same shared-state semantics as `stock` — see its doc comment.
    #[napi(getter)]
    pub fn futopt(&self) -> FutOptWebSocketClient {
        FutOptWebSocketClient::from_shared(
            self.auth.clone(),
            self.base_url.clone(),
            self.stock_version,
            self.futopt_version,
            self.reconnect_config.clone(),
            self.health_check_config.clone(),
            self.tls_config.clone(),
            self.message_queue,
            self.auth_timeout,
            Arc::clone(&self.futopt_callbacks),
            Arc::clone(&self.futopt_worker),
            Arc::clone(&self.futopt_connection),
        )
    }
}

/// Stock WebSocket client for real-time stock market data
///
/// # JavaScript Usage
///
/// ```javascript
/// // Event handlers
/// ws.stock.on('message', (data) => {
///   const msg = JSON.parse(data);
///   console.log(msg);
/// });
/// ws.stock.on('connect', () => console.log('Stock WebSocket connected'));
/// ws.stock.on('disconnect', ({ code, reason, intent, willReconnect }) =>
///   console.log('Disconnected:', code, reason, intent, willReconnect));
/// ws.stock.on('reconnect', (info) => console.log('Reconnecting:', info));
/// ws.stock.on('error', (err) => console.error('Error:', err));
///
/// async function main() {
///   // Connect
///   await ws.stock.connect();
///
///   // Subscribe to channels
///   ws.stock.subscribe({ channel: 'trades', symbol: '2330' });
///   ws.stock.subscribe({ channel: 'candles', symbol: '2330' });
/// }
/// main().catch(console.error);
/// ```
#[napi]
pub struct StockWebSocketClient {
    auth: marketdata_core::AuthRequest,
    base_url: Option<String>,
    stock_version: marketdata_core::websocket::StockVersion,
    futopt_version: marketdata_core::websocket::FutOptVersion,
    reconnect_config: marketdata_core::ReconnectionConfig,
    health_check_config: marketdata_core::HealthCheckConfig,
    tls_config: marketdata_core::TlsConfig,
    message_queue: MessageQueueSettings,
    auth_timeout: Duration,
    callbacks: Arc<Listeners>,
    worker: WorkerSlot,
    connection: ConnectionSlot,
}

#[napi]
impl StockWebSocketClient {
    /// Create from pre-existing shared state (called by WebSocketClient getter).
    /// All mutable state lives behind Arc so multiple JS wrappers returned by
    /// the `ws.stock` getter share the same underlying callbacks, connection
    /// state, and command channel.
    fn from_shared(
        auth: marketdata_core::AuthRequest,
        base_url: Option<String>,
        stock_version: marketdata_core::websocket::StockVersion,
        futopt_version: marketdata_core::websocket::FutOptVersion,
        reconnect_config: marketdata_core::ReconnectionConfig,
        health_check_config: marketdata_core::HealthCheckConfig,
        tls_config: marketdata_core::TlsConfig,
        message_queue: MessageQueueSettings,
        auth_timeout: Duration,
        callbacks: Arc<Listeners>,
        worker: WorkerSlot,
        connection: ConnectionSlot,
    ) -> Self {
        Self {
            auth,
            base_url,
            stock_version,
            futopt_version,
            reconnect_config,
            health_check_config,
            tls_config,
            message_queue,
            auth_timeout,
            callbacks,
            worker,
            connection,
        }
    }

    /// Replace the credential this client authenticates with from its next
    /// connection attempt on: the next `connect()` or automatic reconnect.
    /// Any of the three kinds may replace any other. A connection already
    /// authenticated is not authenticated again.
    /// `ws.setCredentials()` changes both `ws.stock`'s and `ws.futopt`'s.
    ///
    /// Call it before a token expires. Rejected credentials still end
    /// automatic reconnection; set a new credential, then `connect()`.
    ///
    /// @param credentials - Exactly one of apiKey, bearerToken, sdkToken
    /// @throws {TypeError} If `credentials` is not an object of those keys
    ///   holding strings
    /// @throws {Error} code 1004 unless exactly one non-empty credential is
    ///   given; the current credential is then kept
    #[napi(ts_args_type = "credentials: Credentials")]
    pub fn set_credentials(&self, env: Env, credentials: crate::options::Checked<Credentials>) -> napi::Result<()> {
        let auth = credentials.0.into_auth().map_err(|e| crate::errors::to_napi_error(&env, e))?;
        self.callbacks.credentials.set(auth).map_err(|e| crate::errors::to_napi_error(&env, e))
    }

    /// Makes new wrappers sharing this one's state, for the listeners'
    /// `this` once the wrapper they were registered on has been collected
    /// (see `listener_this`). Holds no `Listeners`, so no cycle: they are
    /// passed in.
    fn root_factory(&self) -> RootFactory {
        let auth = self.auth.clone();
        let base_url = self.base_url.clone();
        let stock_version = self.stock_version;
        let futopt_version = self.futopt_version;
        let reconnect_config = self.reconnect_config.clone();
        let health_check_config = self.health_check_config.clone();
        let tls_config = self.tls_config.clone();
        let message_queue = self.message_queue;
        let auth_timeout = self.auth_timeout;
        let worker = Arc::clone(&self.worker);
        let connection = Arc::clone(&self.connection);
        Box::new(move |env, callbacks| {
            let client = Self::from_shared(
                auth.clone(),
                base_url.clone(),
                stock_version,
                futopt_version,
                reconnect_config.clone(),
                health_check_config.clone(),
                tls_config.clone(),
                message_queue,
                auth_timeout,
                callbacks,
                Arc::clone(&worker),
                Arc::clone(&connection),
            );
            unsafe { Self::to_napi_value(env.raw(), client) }
        })
    }

    /// Register an event handler
    ///
    /// Arguments match `@fugle/marketdata` 1.x (#23): `message(data: string)`,
    /// `connect()` when the socket opens, `authenticated(data)` /
    /// `unauthenticated(data)` with the server's `data`,
    /// `disconnect({ code, reason, intent, willReconnect })` (`intent` and
    /// `willReconnect` are 3.0 additions, #293; a panic of the SDK's worker
    /// thread is reported as intent `network`), `reconnect({ attempt })`, and
    /// `error(Error)` with a numeric `code` when core supplied one. Without an
    /// `error` listener errors are ignored rather than thrown.
    ///
    /// `message` frames that arrive before a `message` listener is registered
    /// are dropped, not delivered to it later (#62).
    ///
    /// Each call adds a listener, as on the 1.x `EventEmitter`: every
    /// listener of an event is called, in registration order, with `this`
    /// set to the client (#307). `once`, `off` / `removeListener`,
    /// `removeAllListeners` and `listenerCount` work as on an EventEmitter.
    ///
    /// Returns the client it was called on, as the 1.x `EventEmitter` did,
    /// so calls chain: `ws.stock.on('message', cb).subscribe({ ... })` (#245).
    ///
    /// @param event - Event type: "message", "connect", "authenticated",
    ///                "unauthenticated", "disconnect", "reconnect", "error"
    /// @param callback - Listener for that event
    ///
    /// @example
    /// ```javascript
    /// ws.stock.on('message', (data) => console.log(data));
    /// ws.stock.on('connect', () => console.log('Connected'));
    /// ws.stock.on('disconnect', ({ code, reason, willReconnect }) => {
    ///   if (!willReconnect) console.log('connection over:', code, reason);
    /// });
    /// ws.stock.on('error', (err) => console.error(err.code, err.message));
    /// ```
    #[napi(
        ts_generic_types = "E extends WebSocketEvent",
        ts_args_type = "event: E, callback: WebSocketEventMap[E]",
        ts_return_type = "this"
    )]
    pub fn on<'env>(
        &self,
        env: &Env,
        this: This<'env>,
        event: String,
        callback: Function<'_, EventArgs, Unknown<'static>>,
    ) -> napi::Result<Object<'env>> {
        add_listener(&self.callbacks, env, &this.object, &event, callback, false, || self.root_factory())?;
        Ok(this.object)
    }

    /// Alias of `on()`, as on an EventEmitter (#307).
    #[napi(
        ts_generic_types = "E extends WebSocketEvent",
        ts_args_type = "event: E, callback: WebSocketEventMap[E]",
        ts_return_type = "this"
    )]
    pub fn add_listener<'env>(
        &self,
        env: &Env,
        this: This<'env>,
        event: String,
        callback: Function<'_, EventArgs, Unknown<'static>>,
    ) -> napi::Result<Object<'env>> {
        add_listener(&self.callbacks, env, &this.object, &event, callback, false, || self.root_factory())?;
        Ok(this.object)
    }

    /// Like `on()`, but the listener is removed before its first call, as
    /// with `EventEmitter.once` (#307).
    #[napi(
        ts_generic_types = "E extends WebSocketEvent",
        ts_args_type = "event: E, callback: WebSocketEventMap[E]",
        ts_return_type = "this"
    )]
    pub fn once<'env>(
        &self,
        env: &Env,
        this: This<'env>,
        event: String,
        callback: Function<'_, EventArgs, Unknown<'static>>,
    ) -> napi::Result<Object<'env>> {
        add_listener(&self.callbacks, env, &this.object, &event, callback, true, || self.root_factory())?;
        Ok(this.object)
    }

    /// Remove `callback` from `event`'s listeners: the most recently added
    /// registration of it, as an EventEmitter does (#307). Nothing happens if
    /// it is not registered.
    #[napi(
        ts_generic_types = "E extends WebSocketEvent",
        ts_args_type = "event: E, callback: WebSocketEventMap[E]",
        ts_return_type = "this"
    )]
    pub fn off<'env>(
        &self,
        env: &Env,
        this: This<'env>,
        event: String,
        callback: Function<'_, EventArgs, Unknown<'static>>,
    ) -> napi::Result<Object<'env>> {
        remove_listener(&self.callbacks, env, &event, callback)?;
        Ok(this.object)
    }

    /// Alias of `off()`, as on an EventEmitter (#307).
    #[napi(
        ts_generic_types = "E extends WebSocketEvent",
        ts_args_type = "event: E, callback: WebSocketEventMap[E]",
        ts_return_type = "this"
    )]
    pub fn remove_listener<'env>(
        &self,
        env: &Env,
        this: This<'env>,
        event: String,
        callback: Function<'_, EventArgs, Unknown<'static>>,
    ) -> napi::Result<Object<'env>> {
        remove_listener(&self.callbacks, env, &event, callback)?;
        Ok(this.object)
    }

    /// Remove every listener of `event`, or of every event when it is
    /// omitted (#307).
    #[napi(ts_args_type = "event?: WebSocketEvent", ts_return_type = "this")]
    pub fn remove_all_listeners<'env>(&self, this: This<'env>, event: Option<String>) -> Object<'env> {
        remove_all_listeners(&self.callbacks, event.as_deref());
        this.object
    }

    /// How many listeners `event` has (#307).
    #[napi(ts_args_type = "event: WebSocketEvent")]
    pub fn listener_count(&self, event: String) -> u32 {
        self.callbacks.count(&event) as u32
    }

    /// Connect to the stock WebSocket server.
    ///
    /// Returns a Promise that resolves with the server's `authenticated`
    /// `data` once authentication completes, matching `@fugle/marketdata` 1.x
    /// (#23):
    ///
    /// ```js
    /// stock.connect().then((data) => {
    ///   stock.subscribe({ channel: 'trades', symbol: '2330' });
    /// });
    /// ```
    ///
    /// A failure rejects with a `MarketDataError` (`code`, `sourceKind`, … as
    /// properties; no `[code]` prefix in the message). If the server rejects
    /// the credentials, its `code` is `2002`, its `message` the server's
    /// (`Unknown error` if it sent none) and its `data` the server's `data`
    /// object (after `unauthenticated` fires).
    ///
    /// For 1.x compatibility, when the client has an `error` listener, a
    /// connection failure reaching this Promise or a `.then(f)` chain on it
    /// without a rejection handler is marked handled, so 1.x's
    /// `connect().then(f)` with no `.catch` does not end the process (#307).
    /// `await`, `.catch` and `.then(f, r)` still receive it. See
    /// [MIGRATION §12](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/MIGRATION.md#12-node-websocket-events-match-1x).
    ///
    /// Rejects with code `2011` (`Already connected`) while a connection is open,
    /// or while the first `connect()` is still in progress (#44). Calling
    /// connect() right after disconnect(), or from a `disconnect` handler once
    /// no auto-reconnect will follow, is fine. Code that manages reconnects on
    /// its own should turn auto-reconnect off (`reconnect: { enabled: false }`):
    /// calling disconnect() then connect() after an automatic reconnect closes
    /// the connection it restored, over and over (#226).
    ///
    /// During an automatic reconnect — for instance from a `disconnect`
    /// handler, as 1.x code often does — it waits for the reconnect instead
    /// of starting another connection (#230). It then resolves with the
    /// reconnect's `authenticated` `data` once the stored subscriptions have
    /// been re-sent, so a `subscribe()` made then follows them. It rejects
    /// with code `2010` (`Connection aborted`) if disconnect() is called or
    /// the connection ends without reconnecting, `3005` (`ReconnectFailed`)
    /// when the attempts run out, and `2002` when the reconnect's
    /// credentials are rejected.
    #[napi(ts_return_type = "Promise<WebSocketAuthData | undefined>")]
    pub fn connect<'env>(&self, env: &'env Env) -> napi::Result<PromiseRaw<'env, Unknown<'env>>> {
        auth_promise(env, self.start_worker(env))
    }

    /// Spawn the worker thread, or join the current one's reconnect (#230);
    /// the receiver fires once it has authenticated.
    fn start_worker(&self, env: &Env) -> napi::Result<PendingConnect> {
        // Held until the new worker is stored, so concurrent connect() calls
        // cannot both claim the slot (#44).
        let mut slot = self.worker.lock().map_err(|e| {
            runtime_error(env, format!("Lock error: {}", e))
        })?;
        let previous = match claim_worker_slot(&mut slot)
            .map_err(|info| crate::errors::js_error(env, &info))?
        {
            Claim::Join(pending) => return Ok(pending),
            Claim::Fresh(previous) => previous,
        };
        let sink = EventSink::new(
            env,
            Arc::clone(&self.callbacks),
            self.message_queue.in_flight_limit(),
        )?;
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<WsCommand>();
        let (close_tx, mut close) = close_request(sink.env_ended.clone());
        let ending = Arc::new(AtomicBool::new(false));
        let decision: AuthDecision = Arc::new(AtomicU8::new(AUTH_PENDING));
        let panic_reported = Arc::new(AtomicBool::new(false));
        let delay_after_connect = test_delay_after_connect();

        let (auth_tx, auth_rx) = tokio::sync::oneshot::channel::<AuthOutcome>();
        let auth: AuthSlot = Arc::new(Mutex::new(AuthWaiters { waiting: vec![auth_tx], ..AuthWaiters::default() }));
        let client_slot: ClientSlot = Arc::default();
        let worker_auth = Arc::clone(&auth);
        let worker_decision = Arc::clone(&decision);
        let worker_client = Arc::clone(&client_slot);
        let auth_delivered = Arc::clone(&sink.auth_delivered);

        // Clone data for the worker thread
        let auth_request = self.auth.clone();
        let base_url = self.base_url.clone();
        let stock_version = self.stock_version;
        let futopt_version = self.futopt_version;
        let reconnect_config = self.reconnect_config.clone();
        let health_check_config = self.health_check_config.clone();
        let tls_config = self.tls_config.clone();
        let message_queue = self.message_queue;
        let auth_timeout = self.auth_timeout;
        let connection = Arc::clone(&self.connection);
        let ending_for_worker = Arc::clone(&ending);
        let test_panic = test_panic_site();

        // Spawn worker thread that owns WebSocketClient
        let handle = thread::Builder::new()
            .name("stock_ws_worker".to_string())
            .spawn(move || {
                use marketdata_core::aio::WebSocketClient as CoreClient;
                use marketdata_core::websocket::ConnectionConfig;

                let ending = ending_for_worker;
                // A connection being reused: let the previous worker finish
                // its teardown before this connection replaces it. Only the
                // worker is joined, not its stream reader, so the old
                // connection's `disconnect` callback may still arrive after
                // this connection's `connect`.
                if let Some(previous) = previous {
                    let _ = previous.join();
                }

                // Create tokio runtime
                // Multi-thread runtime so core's dispatch/writer/health-check
                // tasks keep running while the worker loop blocks on std::mpsc
                // receive_timeout. With a current_thread runtime those tasks
                // starve the moment the worker stops driving the executor,
                // causing incoming frames (subscribed, snapshot, heartbeat...)
                // to stall in tokio-tungstenite's buffer.
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        // No core client yet, so no event to forward: only
                        // the Promise reports it.
                        ending.store(true, Ordering::SeqCst);
                        settle(&auth, AuthOutcome::Failed(Failure::Plain(format!("Failed to create runtime: {}", e))));
                        return;
                    }
                };

                // `baseUrl` was validated in the constructor, so the only way
                // this can fail is a client built by other means — fall back to
                // production rather than kill the worker thread.
                let mut config = build_stream_config(
                    &auth_request,
                    base_url.as_deref(),
                    WsProduct::Stock,
                    stock_version,
                    futopt_version,
                )
                .unwrap_or_else(|_| {
                    ConnectionConfig::fugle_stock(auth_request.clone())
                });
                config.tls = tls_config;
                message_queue.apply(&mut config);
                config.auth_timeout = auth_timeout;
                let client = Arc::new(CoreClient::with_full_config(config, reconnect_config.clone(), health_check_config));
                // Before connect(): it warns about the previous connection's close.
                client.use_reconnect_conflict_handle(&sink.listeners.reconnect_conflict);
                client.use_credentials_handle(&sink.listeners.credentials);
                let _ = client_slot.set(Arc::downgrade(&client));
                // isConnected / isClosed read this connection's core state
                // from here on (#67).
                let state = client.state_handle();
                *lock_connection(&connection) = Some(ConnectionHandles {
                    state: state.clone(),
                    messages_dropped: client.messages_dropped_handle(),
                });

                // Supervised: a panic anywhere in here is reported instead of
                // leaving the connection silently dead (#25).
                let run = || {

                    // Forward core's stream from before connect(): `Connected` is
                    // emitted when the socket opens, ahead of authentication, and
                    // the authentication outcome settles the Promise (#23).
                    // Messages come through the same reader, in order (#68).
                    let dispatch_ended = Arc::new(AtomicBool::new(false));
                    let not_started = Arc::new(std::sync::OnceLock::new());
                    spawn_stream_reader(
                        client.stream_receiver(),
                        sink.clone(),
                        Arc::clone(&auth),
                        state.clone(),
                        Arc::clone(&ending),
                        Arc::clone(&dispatch_ended),
                        test_panic.clone(),
                        Arc::clone(&decision),
                        Arc::clone(&panic_reported),
                        Arc::clone(&not_started),
                    );

                    // Core's connect().await returns once authenticated. A
                    // failure was already emitted as `Unauthenticated` or
                    // `Error`, or as `Disconnected` when disconnect() aborted
                    // it, which the forwarder turns into the rejection, unless
                    // the settings stopped it before it started (#459): the
                    // forwarder then takes it from `not_started`.
                    if let Err(error) = connect_or_abort(&rt, &client, &mut close) {
                        if matches!(error, marketdata_core::MarketDataError::ConfigError(_)) {
                            let _ = not_started.set(error.info());
                        }
                        ending.store(true, Ordering::SeqCst);
                        return;
                    }

                    if let Some(delay) = delay_after_connect {
                        thread::sleep(delay);
                    }

                    // disconnect() arrived while authenticating, and connect() may
                    // already have started a newer worker that is joining this
                    // one: abandon the connection instead of reporting success
                    // (#44) — unless the forwarder already reported it, in which
                    // case the queued Disconnect ends it like any other.
                    if ending.load(Ordering::SeqCst) && decide(&decision, AUTH_ABORTED) {
                        rt.block_on(close_or_cut(&client, close.env_ended.clone(), client.disconnect()));
                        settle(&auth, AuthOutcome::Failed(connect_aborted()));
                        return;
                    }

                    // Main event loop
                    loop {
                        // Once connect() is reported resolved, not merely once
                        // core is connected, so the panic follows `authenticated`.
                        if decision.load(Ordering::SeqCst) == AUTH_REPORTED {
                            inject_test_panic(test_panic.as_deref(), "ws_worker");
                        }
                        if dispatch_ended.load(Ordering::SeqCst) {
                            // Core records its close before reporting it (#86),
                            // so only an event thread panic (#25) leaves the
                            // connection up. Closing it otherwise would overwrite
                            // the server's close in core's state with a client
                            // force close. This worker has not panicked, so
                            // `panic_reported` means the event thread did.
                            if panic_reported.load(Ordering::SeqCst) {
                                let _ = rt.block_on(client.force_close());
                            }
                            break;
                        }

                        // Nothing else ends the connection: the client's
                        // `tx` outlives the environment (#519).
                        if close.env_ended.now() {
                            close_connection(&rt, &client, &mut close);
                            break;
                        }

                        // Wait briefly for a command, then re-check the flags.
                        match cmd_rx.recv_timeout(Duration::from_millis(50)) {
                            Ok(command) => {
                                if !run_command(&rt, &client, &mut close, command) {
                                    break;
                                }
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            // The client is gone.
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                close_connection(&rt, &client, &mut close);
                                break;
                            }
                        }
                    }
                    ending.store(true, Ordering::SeqCst);
                };
                if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(run)) {
                    report_panic(
                        &PanicContext {
                            sink: &sink,
                            auth: &auth,
                            state: &state,
                            ending: &ending,
                            reported: &panic_reported,
                            decision: &decision,
                        },
                        "worker",
                        &*payload,
                    );
                    // The panic left core's connection up: close it. The event
                    // thread does not report its `Disconnected` again.
                    let _ = rt.block_on(client.force_close());
                }
            })
            .map_err(|e| runtime_error(env, format!("Failed to spawn worker thread: {}", e)))?;

        *slot = Some(Worker {
            tx: cmd_tx,
            close: close_tx,
            handle,
            ending,
            decision: worker_decision,
            auth: worker_auth,
            auth_delivered,
            client: worker_client,
        });
        Ok(PendingConnect { rx: auth_rx, reconnect: None })
    }

    /// Subscribe to a channel
    ///
    /// @param options - Subscription options. Provide either `symbol` (single)
    ///                  or `symbols` (batch list) — exactly one is required, matching
    ///                  the old `@fugle/marketdata` shape.
    ///                  Shape: `{ channel, symbol?, symbols?, intradayOddLot? }`
    #[napi(ts_args_type = "options: StockSubscribeOptions")]
    pub fn subscribe(&self, env: Env, options: crate::options::SubscriptionArg, extra: Option<crate::options::ExtraArg>) -> napi::Result<()> {
        crate::options::check_subscription("subscribe", WsProduct::Stock, &options.shape, extra)
            .map_err(|message| crate::options::type_error(env.raw(), &message))?;
        let options = options.value?;
        let channel = options
            .get("channel")
            .and_then(|v| v.as_str())
            .ok_or_else(|| invalid_argument(&env, "channel", "Missing 'channel' field"))?
            .parse::<marketdata_core::models::Channel>()
            .map_err(|e| crate::errors::to_napi_error(&env, e))?;

        let target_symbols = option_symbols(&env, "subscribe", &options)?;

        let odd_lot = options.get("intradayOddLot").and_then(|v| v.as_bool()).unwrap_or(false);
        let sub = marketdata_core::StockSubscription::new(channel, target_symbols).with_odd_lot(odd_lot);

        send_command(&env, &self.worker, WsCommand::Subscribe(Subscription::Stock(sub)), "subscribe")
    }

    /// Unsubscribe from a channel
    ///
    /// Accepts the server id as a string, `{ id: "..." }` (single) or
    /// `{ ids: ["...", "..."] }` (batch), mirroring the old `@fugle/marketdata`
    /// Node SDK shape; or the `subscribe` options
    /// `{ channel, symbol | symbols, intradayOddLot? }`.
    #[napi(ts_args_type = "options: string | UnsubscribeOptions | StockUnsubscribeOptions")]
    pub fn unsubscribe(&self, env: Env, options: crate::options::SubscriptionArg, extra: Option<crate::options::ExtraArg>) -> napi::Result<()> {
        crate::options::check_subscription("unsubscribe", WsProduct::Stock, &options.shape, extra)
            .map_err(|message| crate::options::type_error(env.raw(), &message))?;
        let options = options.value?;
        // Accept legacy positional string for backward compat with the previous
        // `unsubscribe(id: string)` signature.
        let target_ids = match unsubscribe_ids(&env, &options)? {
            Some(ids) => ids,
            None => {
                let channel = unsubscribe_channel::<marketdata_core::models::Channel>(&env, &options)?;
                let odd_lot = options.get("intradayOddLot").and_then(|v| v.as_bool()).unwrap_or(false);
                marketdata_core::StockSubscription::new(channel, option_symbols(&env, "unsubscribe", &options)?)
                    .with_odd_lot(odd_lot)
                    .keys()
            }
        };

        send_command(&env, &self.worker, WsCommand::Unsubscribe { ids: target_ids }, "unsubscribe")
    }

    /// Send a `ping` frame to the server.
    ///
    /// Mirrors the old `@fugle/marketdata` Node SDK: fire and forget. The
    /// server's `pong` reply is delivered via the `message` callback. To wait
    /// for the pong and get the round trip, use `measureLatency()`.
    ///
    /// @param params - Sent as the frame's `data`, e.g. `{ state: 'x' }`, whose
    ///                 `state` the server echoes back in its pong. A string is
    ///                 accepted for compatibility and sent as `{ state }`.
    #[napi(ts_args_type = "params?: string | WebSocketPingParams")]
    pub fn ping(&self, env: Env, params: Option<serde_json::Value>) -> napi::Result<()> {
        send_command(&env, &self.worker, WsCommand::Ping { data: ping_data(params) }, "ping")
    }

    /// Measure the round trip to the server: send a ping, wait for its pong,
    /// and resolve with the time between the two in milliseconds.
    ///
    /// Works whether or not `healthCheck.probeEnabled` is set, and sends
    /// nothing in the background. Its pong is not delivered to `message`.
    ///
    /// Rejects with `ClientClosed` (2010) when not connected,
    /// `ConnectionError` (2001) when the connection closes before the pong,
    /// and `TimeoutError` (3001) when no pong arrives within `timeoutMs`.
    ///
    /// @param timeoutMs - How long to wait for the pong (default: 5000).
    #[napi(ts_return_type = "Promise<number>")]
    pub fn measure_latency<'env>(&self, env: &'env Env, timeout_ms: Option<f64>) -> napi::Result<PromiseRaw<'env, Settled>> {
        env.spawn_future(measure_latency(Arc::clone(&self.worker), timeout_ms))
    }

    /// Ask the server for its current subscription list.
    ///
    /// Sends `{ event: "subscriptions" }` to the server. The reply is delivered
    /// asynchronously via the `message` callback, matching the old
    /// `@fugle/marketdata` Node SDK semantics.
    #[napi]
    pub fn subscriptions(&self, env: Env) -> napi::Result<()> {
        send_command(&env, &self.worker, WsCommand::QuerySubscriptions, "subscriptions")
    }

    /// Disconnect from the WebSocket server
    ///
    /// Returns at once; the `disconnect` event follows once the connection is
    /// closed. An established connection is closed within 5 seconds, also
    /// when the server has stopped reading. Commands made before are sent
    /// first, as far as that time allows. If the server stops reading for over
    /// 100 ms while one of them waits, that one and those after it are not.
    ///
    /// A `connect()` that has not finished is aborted at once and rejects
    /// with code `2010` (`Connection aborted`). `disconnect` is emitted then
    /// too, without `connect` before it if the socket had not opened yet. If
    /// an earlier connection is still being closed, that finishes first.
    ///
    /// If the connection happens to be lost before those commands are sent, the
    /// events can be `error`, `disconnect` (`willReconnect: true`),
    /// `reconnect` and `disconnect` (`willReconnect: false`), in that order.
    /// The last one is the end: no connection is restored.
    #[napi]
    pub fn disconnect(&self, env: Env) -> napi::Result<()> {
        request_disconnect(&env, &self.worker)
    }

    /// The endpoint this client connects to, e.g.
    /// `wss://api.fugle.tw/marketdata/v1.0/stock/streaming`: `baseUrl` (host and
    /// path prefix), the version segment picked by `version`, then the
    /// product path. Readable before `connect()`.
    #[napi(getter)]
    pub fn url(&self, env: Env) -> napi::Result<String> {
        // `baseUrl` and `version` were validated in the constructor, so
        // this cannot fail for a client built through it; no fallback to
        // the production endpoint (#245).
        build_stream_config(
            &self.auth,
            self.base_url.as_deref(),
            WsProduct::Stock,
            self.stock_version,
            self.futopt_version,
        )
        .map(|config| config.url)
        .map_err(|e| crate::errors::to_napi_error(&env, e))
    }

    /// Messages dropped because `messageBuffer` were unread (`'dropNewest'`
    /// drops the new one, `'dropOldest'` the oldest) or because they waited
    /// longer than `messageMaxAgeMs`.
    ///
    /// Counted from the start of the current connection (every `connect()` or
    /// reconnect restarts it); after `disconnect()` it still reads the last
    /// connection's count. 0 before the first `connect()`.
    #[napi(getter)]
    pub fn messages_dropped_total(&self) -> f64 {
        read_connection(&self.connection, |handles| handles.messages_dropped.total() as f64)
            .unwrap_or(0.0)
    }

    /// Check if connected
    ///
    /// True while the connection is authenticated; false while an
    /// auto-reconnect is in progress.
    #[napi(getter)]
    pub fn is_connected(&self) -> bool {
        read_connection(&self.connection, |handles| handles.state.is_connected()).unwrap_or(false)
    }

    /// Check if client has been closed
    ///
    /// Returns true once the connection has closed: after disconnect(), or
    /// after the server or network ended it with no reconnect left. A closed
    /// client can connect() again; isClosed turns false once the new
    /// connection starts.
    #[napi(getter)]
    pub fn is_closed(&self) -> bool {
        read_connection(&self.connection, |handles| handles.state.is_closed()).unwrap_or(false)
    }
}

/// FutOpt WebSocket client for real-time futures/options market data
///
/// # JavaScript Usage
///
/// ```javascript
/// // Event handlers
/// ws.futopt.on('message', (data) => {
///   const msg = JSON.parse(data);
///   console.log(msg);
/// });
/// ws.futopt.on('connect', () => console.log('FutOpt WebSocket connected'));
///
/// async function main() {
///   // Connect
///   await ws.futopt.connect();
///
///   // Subscribe to channels
///   const contract = '...'; // a `symbol` from RestClient's futopt.intraday.tickers()
///   ws.futopt.subscribe({ channel: 'trades', symbol: contract });
///   ws.futopt.subscribe({ channel: 'books', symbol: contract, afterHours: true });
/// }
/// main().catch(console.error);
/// ```
#[napi]
pub struct FutOptWebSocketClient {
    auth: marketdata_core::AuthRequest,
    base_url: Option<String>,
    stock_version: marketdata_core::websocket::StockVersion,
    futopt_version: marketdata_core::websocket::FutOptVersion,
    reconnect_config: marketdata_core::ReconnectionConfig,
    health_check_config: marketdata_core::HealthCheckConfig,
    tls_config: marketdata_core::TlsConfig,
    message_queue: MessageQueueSettings,
    auth_timeout: Duration,
    callbacks: Arc<Listeners>,
    worker: WorkerSlot,
    connection: ConnectionSlot,
}

#[napi]
impl FutOptWebSocketClient {
    /// Create from pre-existing shared state (called by WebSocketClient getter).
    /// See StockWebSocketClient::from_shared for rationale.
    fn from_shared(
        auth: marketdata_core::AuthRequest,
        base_url: Option<String>,
        stock_version: marketdata_core::websocket::StockVersion,
        futopt_version: marketdata_core::websocket::FutOptVersion,
        reconnect_config: marketdata_core::ReconnectionConfig,
        health_check_config: marketdata_core::HealthCheckConfig,
        tls_config: marketdata_core::TlsConfig,
        message_queue: MessageQueueSettings,
        auth_timeout: Duration,
        callbacks: Arc<Listeners>,
        worker: WorkerSlot,
        connection: ConnectionSlot,
    ) -> Self {
        Self {
            auth,
            base_url,
            stock_version,
            futopt_version,
            reconnect_config,
            health_check_config,
            tls_config,
            message_queue,
            auth_timeout,
            callbacks,
            worker,
            connection,
        }
    }

    /// Replace the credential this client authenticates with from its next
    /// connection attempt on: the next `connect()` or automatic reconnect.
    /// Any of the three kinds may replace any other. A connection already
    /// authenticated is not authenticated again.
    /// `ws.setCredentials()` changes both `ws.stock`'s and `ws.futopt`'s.
    ///
    /// Call it before a token expires. Rejected credentials still end
    /// automatic reconnection; set a new credential, then `connect()`.
    ///
    /// @param credentials - Exactly one of apiKey, bearerToken, sdkToken
    /// @throws {TypeError} If `credentials` is not an object of those keys
    ///   holding strings
    /// @throws {Error} code 1004 unless exactly one non-empty credential is
    ///   given; the current credential is then kept
    #[napi(ts_args_type = "credentials: Credentials")]
    pub fn set_credentials(&self, env: Env, credentials: crate::options::Checked<Credentials>) -> napi::Result<()> {
        let auth = credentials.0.into_auth().map_err(|e| crate::errors::to_napi_error(&env, e))?;
        self.callbacks.credentials.set(auth).map_err(|e| crate::errors::to_napi_error(&env, e))
    }

    /// Makes new wrappers sharing this one's state, for the listeners'
    /// `this` once the wrapper they were registered on has been collected
    /// (see `listener_this`). Holds no `Listeners`, so no cycle: they are
    /// passed in.
    fn root_factory(&self) -> RootFactory {
        let auth = self.auth.clone();
        let base_url = self.base_url.clone();
        let stock_version = self.stock_version;
        let futopt_version = self.futopt_version;
        let reconnect_config = self.reconnect_config.clone();
        let health_check_config = self.health_check_config.clone();
        let tls_config = self.tls_config.clone();
        let message_queue = self.message_queue;
        let auth_timeout = self.auth_timeout;
        let worker = Arc::clone(&self.worker);
        let connection = Arc::clone(&self.connection);
        Box::new(move |env, callbacks| {
            let client = Self::from_shared(
                auth.clone(),
                base_url.clone(),
                stock_version,
                futopt_version,
                reconnect_config.clone(),
                health_check_config.clone(),
                tls_config.clone(),
                message_queue,
                auth_timeout,
                callbacks,
                Arc::clone(&worker),
                Arc::clone(&connection),
            );
            unsafe { Self::to_napi_value(env.raw(), client) }
        })
    }

    /// Register an event handler
    ///
    /// Same events, arguments and return value as `StockWebSocketClient::on`
    /// (#23, #245).
    #[napi(
        ts_generic_types = "E extends WebSocketEvent",
        ts_args_type = "event: E, callback: WebSocketEventMap[E]",
        ts_return_type = "this"
    )]
    pub fn on<'env>(
        &self,
        env: &Env,
        this: This<'env>,
        event: String,
        callback: Function<'_, EventArgs, Unknown<'static>>,
    ) -> napi::Result<Object<'env>> {
        add_listener(&self.callbacks, env, &this.object, &event, callback, false, || self.root_factory())?;
        Ok(this.object)
    }

    /// Alias of `on()`, as on an EventEmitter (#307).
    #[napi(
        ts_generic_types = "E extends WebSocketEvent",
        ts_args_type = "event: E, callback: WebSocketEventMap[E]",
        ts_return_type = "this"
    )]
    pub fn add_listener<'env>(
        &self,
        env: &Env,
        this: This<'env>,
        event: String,
        callback: Function<'_, EventArgs, Unknown<'static>>,
    ) -> napi::Result<Object<'env>> {
        add_listener(&self.callbacks, env, &this.object, &event, callback, false, || self.root_factory())?;
        Ok(this.object)
    }

    /// Like `on()`, but the listener is removed before its first call, as
    /// with `EventEmitter.once` (#307).
    #[napi(
        ts_generic_types = "E extends WebSocketEvent",
        ts_args_type = "event: E, callback: WebSocketEventMap[E]",
        ts_return_type = "this"
    )]
    pub fn once<'env>(
        &self,
        env: &Env,
        this: This<'env>,
        event: String,
        callback: Function<'_, EventArgs, Unknown<'static>>,
    ) -> napi::Result<Object<'env>> {
        add_listener(&self.callbacks, env, &this.object, &event, callback, true, || self.root_factory())?;
        Ok(this.object)
    }

    /// Remove `callback` from `event`'s listeners: the most recently added
    /// registration of it, as an EventEmitter does (#307). Nothing happens if
    /// it is not registered.
    #[napi(
        ts_generic_types = "E extends WebSocketEvent",
        ts_args_type = "event: E, callback: WebSocketEventMap[E]",
        ts_return_type = "this"
    )]
    pub fn off<'env>(
        &self,
        env: &Env,
        this: This<'env>,
        event: String,
        callback: Function<'_, EventArgs, Unknown<'static>>,
    ) -> napi::Result<Object<'env>> {
        remove_listener(&self.callbacks, env, &event, callback)?;
        Ok(this.object)
    }

    /// Alias of `off()`, as on an EventEmitter (#307).
    #[napi(
        ts_generic_types = "E extends WebSocketEvent",
        ts_args_type = "event: E, callback: WebSocketEventMap[E]",
        ts_return_type = "this"
    )]
    pub fn remove_listener<'env>(
        &self,
        env: &Env,
        this: This<'env>,
        event: String,
        callback: Function<'_, EventArgs, Unknown<'static>>,
    ) -> napi::Result<Object<'env>> {
        remove_listener(&self.callbacks, env, &event, callback)?;
        Ok(this.object)
    }

    /// Remove every listener of `event`, or of every event when it is
    /// omitted (#307).
    #[napi(ts_args_type = "event?: WebSocketEvent", ts_return_type = "this")]
    pub fn remove_all_listeners<'env>(&self, this: This<'env>, event: Option<String>) -> Object<'env> {
        remove_all_listeners(&self.callbacks, event.as_deref());
        this.object
    }

    /// How many listeners `event` has (#307).
    #[napi(ts_args_type = "event: WebSocketEvent")]
    pub fn listener_count(&self, event: String) -> u32 {
        self.callbacks.count(&event) as u32
    }

    /// Connect to the FutOpt WebSocket server.
    ///
    /// Returns a Promise that resolves with the server's `authenticated`
    /// `data`. See `StockWebSocketClient::connect` for the rejections,
    /// including code `2011` (`Already connected`) (#44), for waiting on
    /// an automatic reconnect (#230), and for the connection failures marked
    /// handled when the client has an `error` listener, for 1.x compatibility
    /// (#307; [MIGRATION §12](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/MIGRATION.md#12-node-websocket-events-match-1x)).
    #[napi(ts_return_type = "Promise<WebSocketAuthData | undefined>")]
    pub fn connect<'env>(&self, env: &'env Env) -> napi::Result<PromiseRaw<'env, Unknown<'env>>> {
        auth_promise(env, self.start_worker(env))
    }

    /// Spawn the worker thread, or join the current one's reconnect (#230);
    /// the receiver fires once it has authenticated.
    fn start_worker(&self, env: &Env) -> napi::Result<PendingConnect> {
        // Held until the new worker is stored, so concurrent connect() calls
        // cannot both claim the slot (#44).
        let mut slot = self.worker.lock().map_err(|e| {
            runtime_error(env, format!("Lock error: {}", e))
        })?;
        let previous = match claim_worker_slot(&mut slot)
            .map_err(|info| crate::errors::js_error(env, &info))?
        {
            Claim::Join(pending) => return Ok(pending),
            Claim::Fresh(previous) => previous,
        };
        let sink = EventSink::new(
            env,
            Arc::clone(&self.callbacks),
            self.message_queue.in_flight_limit(),
        )?;
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<WsCommand>();
        let (close_tx, mut close) = close_request(sink.env_ended.clone());
        let ending = Arc::new(AtomicBool::new(false));
        let decision: AuthDecision = Arc::new(AtomicU8::new(AUTH_PENDING));
        let panic_reported = Arc::new(AtomicBool::new(false));
        let delay_after_connect = test_delay_after_connect();

        let (auth_tx, auth_rx) = tokio::sync::oneshot::channel::<AuthOutcome>();
        let auth: AuthSlot = Arc::new(Mutex::new(AuthWaiters { waiting: vec![auth_tx], ..AuthWaiters::default() }));
        let client_slot: ClientSlot = Arc::default();
        let worker_auth = Arc::clone(&auth);
        let worker_decision = Arc::clone(&decision);
        let worker_client = Arc::clone(&client_slot);
        let auth_delivered = Arc::clone(&sink.auth_delivered);

        let auth_request = self.auth.clone();
        let base_url = self.base_url.clone();
        let stock_version = self.stock_version;
        let futopt_version = self.futopt_version;
        let reconnect_config = self.reconnect_config.clone();
        let health_check_config = self.health_check_config.clone();
        let tls_config = self.tls_config.clone();
        let message_queue = self.message_queue;
        let auth_timeout = self.auth_timeout;
        let connection = Arc::clone(&self.connection);
        let ending_for_worker = Arc::clone(&ending);
        let test_panic = test_panic_site();

        let handle = thread::Builder::new()
            .name("futopt_ws_worker".to_string())
            .spawn(move || {
                use marketdata_core::aio::WebSocketClient as CoreClient;
                use marketdata_core::websocket::ConnectionConfig;

                let ending = ending_for_worker;
                // A connection being reused: let the previous worker finish
                // its teardown before this connection replaces it. Only the
                // worker is joined, not its stream reader, so the old
                // connection's `disconnect` callback may still arrive after
                // this connection's `connect`.
                if let Some(previous) = previous {
                    let _ = previous.join();
                }

                // Multi-thread runtime so core's dispatch/writer/health-check
                // tasks keep running while the worker loop blocks on std::mpsc
                // receive_timeout. With a current_thread runtime those tasks
                // starve the moment the worker stops driving the executor,
                // causing incoming frames (subscribed, snapshot, heartbeat...)
                // to stall in tokio-tungstenite's buffer.
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        // No core client yet, so no event to forward: only
                        // the Promise reports it.
                        ending.store(true, Ordering::SeqCst);
                        settle(&auth, AuthOutcome::Failed(Failure::Plain(format!("Failed to create runtime: {}", e))));
                        return;
                    }
                };

                // See the stock sibling: `baseUrl` was validated in the
                // constructor, so this cannot fail for a normally-built client.
                let mut config = build_stream_config(
                    &auth_request,
                    base_url.as_deref(),
                    WsProduct::FutOpt,
                    stock_version,
                    futopt_version,
                )
                .unwrap_or_else(|_| {
                    ConnectionConfig::fugle_futopt(auth_request.clone())
                });
                config.tls = tls_config;
                message_queue.apply(&mut config);
                config.auth_timeout = auth_timeout;
                let client = Arc::new(CoreClient::with_full_config(config, reconnect_config.clone(), health_check_config));
                // Before connect(): it warns about the previous connection's close.
                client.use_reconnect_conflict_handle(&sink.listeners.reconnect_conflict);
                client.use_credentials_handle(&sink.listeners.credentials);
                let _ = client_slot.set(Arc::downgrade(&client));
                // isConnected / isClosed read this connection's core state
                // from here on (#67).
                let state = client.state_handle();
                *lock_connection(&connection) = Some(ConnectionHandles {
                    state: state.clone(),
                    messages_dropped: client.messages_dropped_handle(),
                });

                // Supervised: a panic anywhere in here is reported instead of
                // leaving the connection silently dead (#25).
                let run = || {

                    // Forward core's stream from before connect(): `Connected` is
                    // emitted when the socket opens, ahead of authentication, and
                    // the authentication outcome settles the Promise (#23).
                    // Messages come through the same reader, in order (#68).
                    let dispatch_ended = Arc::new(AtomicBool::new(false));
                    let not_started = Arc::new(std::sync::OnceLock::new());
                    spawn_stream_reader(
                        client.stream_receiver(),
                        sink.clone(),
                        Arc::clone(&auth),
                        state.clone(),
                        Arc::clone(&ending),
                        Arc::clone(&dispatch_ended),
                        test_panic.clone(),
                        Arc::clone(&decision),
                        Arc::clone(&panic_reported),
                        Arc::clone(&not_started),
                    );

                    // Core's connect().await returns once authenticated. A
                    // failure was already emitted as `Unauthenticated` or
                    // `Error`, or as `Disconnected` when disconnect() aborted
                    // it, which the forwarder turns into the rejection, unless
                    // the settings stopped it before it started (#459): the
                    // forwarder then takes it from `not_started`.
                    if let Err(error) = connect_or_abort(&rt, &client, &mut close) {
                        if matches!(error, marketdata_core::MarketDataError::ConfigError(_)) {
                            let _ = not_started.set(error.info());
                        }
                        ending.store(true, Ordering::SeqCst);
                        return;
                    }

                    if let Some(delay) = delay_after_connect {
                        thread::sleep(delay);
                    }

                    // disconnect() arrived while authenticating, and connect() may
                    // already have started a newer worker that is joining this
                    // one: abandon the connection instead of reporting success
                    // (#44) — unless the forwarder already reported it, in which
                    // case the queued Disconnect ends it like any other.
                    if ending.load(Ordering::SeqCst) && decide(&decision, AUTH_ABORTED) {
                        rt.block_on(close_or_cut(&client, close.env_ended.clone(), client.disconnect()));
                        settle(&auth, AuthOutcome::Failed(connect_aborted()));
                        return;
                    }

                    // Main event loop
                    loop {
                        // Once connect() is reported resolved, not merely once
                        // core is connected, so the panic follows `authenticated`.
                        if decision.load(Ordering::SeqCst) == AUTH_REPORTED {
                            inject_test_panic(test_panic.as_deref(), "ws_worker");
                        }
                        if dispatch_ended.load(Ordering::SeqCst) {
                            // Core records its close before reporting it (#86),
                            // so only an event thread panic (#25) leaves the
                            // connection up. Closing it otherwise would overwrite
                            // the server's close in core's state with a client
                            // force close. This worker has not panicked, so
                            // `panic_reported` means the event thread did.
                            if panic_reported.load(Ordering::SeqCst) {
                                let _ = rt.block_on(client.force_close());
                            }
                            break;
                        }

                        // Nothing else ends the connection: the client's
                        // `tx` outlives the environment (#519).
                        if close.env_ended.now() {
                            close_connection(&rt, &client, &mut close);
                            break;
                        }

                        // Wait briefly for a command, then re-check the flags.
                        match cmd_rx.recv_timeout(Duration::from_millis(50)) {
                            Ok(command) => {
                                if !run_command(&rt, &client, &mut close, command) {
                                    break;
                                }
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            // The client is gone.
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                close_connection(&rt, &client, &mut close);
                                break;
                            }
                        }
                    }
                    ending.store(true, Ordering::SeqCst);
                };
                if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(run)) {
                    report_panic(
                        &PanicContext {
                            sink: &sink,
                            auth: &auth,
                            state: &state,
                            ending: &ending,
                            reported: &panic_reported,
                            decision: &decision,
                        },
                        "worker",
                        &*payload,
                    );
                    // The panic left core's connection up: close it. The event
                    // thread does not report its `Disconnected` again.
                    let _ = rt.block_on(client.force_close());
                }
            })
            .map_err(|e| runtime_error(env, format!("Failed to spawn worker thread: {}", e)))?;

        *slot = Some(Worker {
            tx: cmd_tx,
            close: close_tx,
            handle,
            ending,
            decision: worker_decision,
            auth: worker_auth,
            auth_delivered,
            client: worker_client,
        });
        Ok(PendingConnect { rx: auth_rx, reconnect: None })
    }

    /// Subscribe to a channel
    ///
    /// @param options - Subscription options. Provide either `symbol` (single)
    ///                  or `symbols` (batch list) — exactly one is required.
    ///                  Shape: `{ channel, symbol?, symbols?, afterHours? }`
    #[napi(ts_args_type = "options: FutOptSubscribeOptions")]
    pub fn subscribe(&self, env: Env, options: crate::options::SubscriptionArg, extra: Option<crate::options::ExtraArg>) -> napi::Result<()> {
        crate::options::check_subscription("subscribe", WsProduct::FutOpt, &options.shape, extra)
            .map_err(|message| crate::options::type_error(env.raw(), &message))?;
        let options = options.value?;
        let channel = options
            .get("channel")
            .and_then(|v| v.as_str())
            .ok_or_else(|| invalid_argument(&env, "channel", "Missing 'channel' field"))?
            .parse::<marketdata_core::models::futopt::FutOptChannel>()
            .map_err(|e| crate::errors::to_napi_error(&env, e))?;

        let target_symbols = option_symbols(&env, "subscribe", &options)?;

        let after_hours = options.get("afterHours").and_then(|v| v.as_bool()).unwrap_or(false);
        let sub = marketdata_core::FutOptSubscription::new(channel, target_symbols).with_after_hours(after_hours);

        send_command(&env, &self.worker, WsCommand::Subscribe(Subscription::FutOpt(sub)), "subscribe")
    }

    /// Unsubscribe from a channel
    ///
    /// Accepts the server id as a string, `{ id: "..." }` (single) or
    /// `{ ids: ["...", "..."] }` (batch); or the `subscribe` options
    /// `{ channel, symbol | symbols, afterHours? }`.
    #[napi(ts_args_type = "options: string | UnsubscribeOptions | FutOptUnsubscribeOptions")]
    pub fn unsubscribe(&self, env: Env, options: crate::options::SubscriptionArg, extra: Option<crate::options::ExtraArg>) -> napi::Result<()> {
        crate::options::check_subscription("unsubscribe", WsProduct::FutOpt, &options.shape, extra)
            .map_err(|message| crate::options::type_error(env.raw(), &message))?;
        let options = options.value?;
        let target_ids = match unsubscribe_ids(&env, &options)? {
            Some(ids) => ids,
            None => {
                let channel =
                    unsubscribe_channel::<marketdata_core::models::futopt::FutOptChannel>(&env, &options)?;
                let after_hours = options.get("afterHours").and_then(|v| v.as_bool()).unwrap_or(false);
                marketdata_core::FutOptSubscription::new(channel, option_symbols(&env, "unsubscribe", &options)?)
                    .with_after_hours(after_hours)
                    .keys()
            }
        };

        send_command(&env, &self.worker, WsCommand::Unsubscribe { ids: target_ids }, "unsubscribe")
    }

    /// Send a `ping` frame to the server.
    ///
    /// Mirrors the old `@fugle/marketdata` Node SDK: fire and forget. The
    /// server's `pong` reply is delivered via the `message` callback. To wait
    /// for the pong and get the round trip, use `measureLatency()`.
    ///
    /// @param params - Sent as the frame's `data`, e.g. `{ state: 'x' }`, whose
    ///                 `state` the server echoes back in its pong. A string is
    ///                 accepted for compatibility and sent as `{ state }`.
    #[napi(ts_args_type = "params?: string | WebSocketPingParams")]
    pub fn ping(&self, env: Env, params: Option<serde_json::Value>) -> napi::Result<()> {
        send_command(&env, &self.worker, WsCommand::Ping { data: ping_data(params) }, "ping")
    }

    /// Measure the round trip to the server: send a ping, wait for its pong,
    /// and resolve with the time between the two in milliseconds.
    ///
    /// Works whether or not `healthCheck.probeEnabled` is set, and sends
    /// nothing in the background. Its pong is not delivered to `message`.
    ///
    /// Rejects with `ClientClosed` (2010) when not connected,
    /// `ConnectionError` (2001) when the connection closes before the pong,
    /// and `TimeoutError` (3001) when no pong arrives within `timeoutMs`.
    ///
    /// @param timeoutMs - How long to wait for the pong (default: 5000).
    #[napi(ts_return_type = "Promise<number>")]
    pub fn measure_latency<'env>(&self, env: &'env Env, timeout_ms: Option<f64>) -> napi::Result<PromiseRaw<'env, Settled>> {
        env.spawn_future(measure_latency(Arc::clone(&self.worker), timeout_ms))
    }

    /// Ask the server for its current subscription list.
    ///
    /// Sends `{ event: "subscriptions" }` to the server. The reply is delivered
    /// asynchronously via the `message` callback, matching the old
    /// `@fugle/marketdata` Node SDK semantics.
    #[napi]
    pub fn subscriptions(&self, env: Env) -> napi::Result<()> {
        send_command(&env, &self.worker, WsCommand::QuerySubscriptions, "subscriptions")
    }

    /// Disconnect from the WebSocket server
    ///
    /// Returns at once; the `disconnect` event follows once the connection is
    /// closed. An established connection is closed within 5 seconds, also
    /// when the server has stopped reading. Commands made before are sent
    /// first, as far as that time allows. If the server stops reading for over
    /// 100 ms while one of them waits, that one and those after it are not.
    ///
    /// A `connect()` that has not finished is aborted at once and rejects
    /// with code `2010` (`Connection aborted`). `disconnect` is emitted then
    /// too, without `connect` before it if the socket had not opened yet. If
    /// an earlier connection is still being closed, that finishes first.
    ///
    /// If the connection happens to be lost before those commands are sent, the
    /// events can be `error`, `disconnect` (`willReconnect: true`),
    /// `reconnect` and `disconnect` (`willReconnect: false`), in that order.
    /// The last one is the end: no connection is restored.
    #[napi]
    pub fn disconnect(&self, env: Env) -> napi::Result<()> {
        request_disconnect(&env, &self.worker)
    }

    /// The endpoint this client connects to, e.g.
    /// `wss://api.fugle.tw/marketdata/v1.1/futopt/streaming`: `baseUrl` (host and
    /// path prefix), the version segment picked by `version`, then the
    /// product path. Readable before `connect()`.
    #[napi(getter)]
    pub fn url(&self, env: Env) -> napi::Result<String> {
        // `baseUrl` and `version` were validated in the constructor, so
        // this cannot fail for a client built through it; no fallback to
        // the production endpoint (#245).
        build_stream_config(
            &self.auth,
            self.base_url.as_deref(),
            WsProduct::FutOpt,
            self.stock_version,
            self.futopt_version,
        )
        .map(|config| config.url)
        .map_err(|e| crate::errors::to_napi_error(&env, e))
    }

    /// Messages dropped because `messageBuffer` were unread (`'dropNewest'`
    /// drops the new one, `'dropOldest'` the oldest) or because they waited
    /// longer than `messageMaxAgeMs`.
    ///
    /// Counted from the start of the current connection (every `connect()` or
    /// reconnect restarts it); after `disconnect()` it still reads the last
    /// connection's count. 0 before the first `connect()`.
    #[napi(getter)]
    pub fn messages_dropped_total(&self) -> f64 {
        read_connection(&self.connection, |handles| handles.messages_dropped.total() as f64)
            .unwrap_or(0.0)
    }

    /// Check if connected
    ///
    /// True while the connection is authenticated; false while an
    /// auto-reconnect is in progress.
    #[napi(getter)]
    pub fn is_connected(&self) -> bool {
        read_connection(&self.connection, |handles| handles.state.is_connected()).unwrap_or(false)
    }

    /// Check if client has been closed
    ///
    /// Returns true once the connection has closed: after disconnect(), or
    /// after the server or network ended it with no reconnect left. A closed
    /// client can connect() again; isClosed turns false once the new
    /// connection starts.
    #[napi(getter)]
    pub fn is_closed(&self) -> bool {
        read_connection(&self.connection, |handles| handles.state.is_closed()).unwrap_or(false)
    }
}

/// Forward a connection's core stream — its events and messages, in the
/// order core produced them (#68) — to the JS listeners until core closes the
/// stream (#23). Only core events are forwarded; the worker emits none of its
/// own.
///
/// The first authentication outcome settles `connect()`: `Authenticated`
/// resolves with the server's `data`, `Unauthenticated` rejects with an
/// `Error` that carries it (#445), and an `Error` before either rejects with
/// that error's `MarketDataError` — each after its listener has run (see
/// [`fire_and_settle`]). `Authenticated`
/// settles it only once the server's `authenticated` frame has been queued
/// for `message` as well (#381), as 1.x had delivered that frame to `message`
/// by the time `connect()` resolved: core queues the frames the handshake
/// read, that one last, together with `Authenticated`. It settles before the
/// next event, and once nothing more is queued if the frame was dropped.
///
/// A `connect()` that joined an automatic reconnect (#230) is settled the same
/// way by the reconnect's `Authenticated` or `Unauthenticated`, but not by an
/// `Error`: a failed attempt is followed by another. It rejects with
/// `ReconnectFailed` (3005) when the attempts run out, and with
/// `ConnectionAborted` (2010) on a `Disconnected` that no reconnect follows or
/// when the stream closes. Every outcome but `Authenticated` is also kept as
/// how the connection ended, for a joined `connect()` whose reconnected
/// connection ends before it resolves (#273).
///
/// A message is forwarded only between an `Authenticated` this reader
/// reported and the next `Disconnected`: frames of a rejected or abandoned
/// connection never reach `message`, and frames still arriving while
/// `disconnect()` closes the connection do, before its `disconnect`.
fn spawn_stream_reader(
    stream: Arc<marketdata_core::StreamReceiver>,
    sink: EventSink,
    auth: AuthSlot,
    state: marketdata_core::ConnectionStateHandle,
    ending: Arc<AtomicBool>,
    dispatch_ended: Arc<AtomicBool>,
    test_panic: Option<String>,
    decision: AuthDecision,
    panic_reported: Arc<AtomicBool>,
    not_started: Arc<std::sync::OnceLock<ErrorInfo>>,
) {
    use marketdata_core::websocket::{ConnectionEvent, StreamItem};

    let delay_after_auth = test_delay_after_auth();
    std::thread::spawn(move || {
        // How a `connect()` still waiting when the stream closes settles
        // (#230): the reconnect's end if it gave up, else as aborted.
        let mut fallback = AuthOutcome::Failed(connect_aborted());
        // Whether core reported the failed `connect()` itself.
        let mut failure_reported = false;
        // An `Authenticated` whose settlement waits for its `authenticated`
        // frame to be queued for `message` (#381): the frame, and the outcome.
        let pending: RefCell<Option<(String, AuthOutcome)>> = RefCell::new(None);
        let settle_pending = || {
            let taken = pending.borrow_mut().take();
            if let Some((_, outcome)) = taken {
                let auth = Arc::clone(&auth);
                sink.after_queued(move || settle(&auth, outcome));
            }
        };
        let run = || {
            let mut reported = false;
            loop {
                // A slow `message` listener holds the reader here, leaving the
                // backlog to core's queue (#46).
                sink.wait_for_room();
                let next = if pending.borrow().is_some() {
                    // Whatever core queued with `Authenticated` is here
                    // already; nothing queued means the frame was dropped.
                    match stream.try_receive() {
                        Some(item) => Ok(item),
                        None => {
                            settle_pending();
                            stream.receive()
                        }
                    }
                } else {
                    stream.receive()
                };
                let Ok(item) = next else { break };
                let event = match item {
                    StreamItem::Event(event) => event,
                    StreamItem::Message(message) => {
                        if reported {
                            let auth_frame = pending
                                .borrow()
                                .as_ref()
                                .is_some_and(|(frame, _)| *frame == message.raw);
                            // The frame verbatim: re-serializing the routing
                            // struct would drop unknown fields and emit nulls
                            // for the ones the server omitted.
                            sink.emit_message(message.raw);
                            if auth_frame {
                                settle_pending();
                            }
                        }
                        continue;
                    }
                    _ => continue,
                };
                // Settled ahead of any event that follows (#381).
                settle_pending();
                match event {
                    ConnectionEvent::Connected => {
                        sink.emit("connect", EventArgs::None);
                    }
                    ConnectionEvent::Authenticated { data, frame, .. } => {
                        inject_test_panic(test_panic.as_deref(), "ws_events");
                        // The initial authentication: decide, atomically with the
                        // worker's abort, whether it is reported (#44).
                        if decision.load(Ordering::SeqCst) == AUTH_PENDING {
                            if ending.load(Ordering::SeqCst) {
                                // disconnect() came first. The queued Disconnect
                                // closes the connection; nothing else settles.
                                if decide(&decision, AUTH_ABORTED) {
                                    settle(&auth, AuthOutcome::Failed(connect_aborted()));
                                }
                                continue;
                            }
                            if !decide(&decision, AUTH_REPORTED) {
                                continue; // the worker aborted first
                            }
                        } else if decision.load(Ordering::SeqCst) == AUTH_ABORTED || ending.load(Ordering::SeqCst) {
                            continue; // a re-authentication after the connection was given up
                        }
                        reported = true;
                        lock_auth(&auth).last_auth = Some(data.clone());
                        // As `fire_and_settle`, but settled once the frame is
                        // queued for `message` too (#381).
                        sink.emit("authenticated", EventArgs::Json(data.clone()));
                        let no_frame = frame.is_empty();
                        *pending.borrow_mut() = Some((frame, AuthOutcome::Authenticated(data)));
                        if no_frame {
                            settle_pending();
                        }
                        if let Some(delay) = delay_after_auth {
                            thread::sleep(delay);
                        }
                    }
                    ConnectionEvent::Unauthenticated { message, data, .. } => {
                        reported = false;
                        lock_auth(&auth).last_auth = None;
                        // No reconnect follows rejected credentials (#201), so
                        // connect() from the listener starts a new connection.
                        ending.store(true, Ordering::SeqCst);
                        fire_and_settle(
                            &sink,
                            "unauthenticated",
                            EventArgs::Json(data.clone()),
                            &auth,
                            AuthOutcome::Rejected { message, data },
                            Some(&ending),
                        );
                    }
                    ConnectionEvent::Error(info)
                        if info.code == marketdata_core::error_code::RECONNECT_CONFLICT =>
                    {
                        sink.warn_reconnect_conflict(info.message);
                    }
                    ConnectionEvent::Error(info) => {
                        // Only the first connect() fails with an error; a
                        // failed reconnect attempt leaves joiners waiting.
                        if decision.load(Ordering::SeqCst) != AUTH_PENDING {
                            sink.emit("error", EventArgs::Error(info));
                            continue;
                        }
                        failure_reported = true;
                        let rejection = AuthOutcome::Failed(Failure::Coded(info.clone()));
                        fire_and_settle(
                            &sink,
                            "error",
                            EventArgs::Error(info),
                            &auth,
                            rejection,
                            Some(&ending),
                        );
                    }
                    ConnectionEvent::Disconnected { code, reason, intent, will_reconnect, .. } => {
                        reported = false;
                        lock_auth(&auth).last_auth = None;
                        if panic_reported.load(Ordering::SeqCst) {
                            // The worker closing the connection after a panic
                            // that already reported its end (#25).
                            continue;
                        }
                        let args = EventArgs::Json(serde_json::json!({
                            "code": code,
                            "reason": reason,
                            "intent": intent.as_str(),
                            "willReconnect": will_reconnect,
                        }));
                        if will_reconnect {
                            sink.emit("disconnect", args);
                            continue;
                        }
                        ending.store(true, Ordering::SeqCst);
                        // Core's dispatch task ends without reconnecting.
                        dispatch_ended.store(true, Ordering::SeqCst);
                        fire_and_settle(
                            &sink,
                            "disconnect",
                            args,
                            &auth,
                            AuthOutcome::Failed(connect_aborted()),
                            None,
                        );
                    }
                    ConnectionEvent::MessagesDropped { dropped, total, .. } => {
                        sink.emit(
                            "messagesDropped",
                            EventArgs::Json(serde_json::json!({ "dropped": dropped, "total": total })),
                        );
                    }
                    ConnectionEvent::Reconnecting { attempt, .. } => {
                        sink.emit(
                            "reconnect",
                            EventArgs::Json(serde_json::json!({ "attempt": attempt })),
                        );
                    }
                    ConnectionEvent::ReconnectFailed { attempts, .. } => {
                        ending.store(true, Ordering::SeqCst);
                        let info = marketdata_core::MarketDataError::reconnect_failed(attempts).info();
                        fallback = AuthOutcome::Failed(Failure::Coded(info.clone()));
                        fire_and_settle(
                            &sink,
                            "error",
                            EventArgs::Error(info.clone()),
                            &auth,
                            AuthOutcome::Failed(Failure::Coded(info)),
                            None,
                        );
                        // Core's dispatch task has ended for good.
                        dispatch_ended.store(true, Ordering::SeqCst);
                    }
                    // `HeartbeatTimeout` is followed by `Disconnected`, which reports it.
                    _ => {}
                }
            }
        };
        let result = std::panic::catch_unwind(AssertUnwindSafe(run));
        // An `authenticated` already queued still resolves `connect()`, before
        // a panic's `error` (#381, #386).
        settle_pending();
        if let Err(payload) = result {
            report_panic(
                &PanicContext {
                    sink: &sink,
                    auth: &auth,
                    state: &state,
                    ending: &ending,
                    reported: &panic_reported,
                    decision: &decision,
                },
                "event",
                &*payload,
            );
            // Nothing reports the connection's end any more, and the worker
            // only exits once told core stopped: shut the connection down
            // rather than leave it (and the process) running unobserved.
            dispatch_ended.store(true, Ordering::SeqCst);
        }
        // Core returned the failure without an event: report it as it reports
        // any other `connect()` that fails (#459).
        if let Some(info) = not_started.get().filter(|_| !failure_reported) {
            fire_and_settle(
                &sink,
                "error",
                EventArgs::Error(info.clone()),
                &auth,
                AuthOutcome::Failed(Failure::Coded(info.clone())),
                Some(&ending),
            );
        }
        // The stream ends once the client is closed for good or dropped (#441),
        // so every event is queued by now: a `connect()` that nothing settled
        // settles after them (#230).
        sink.after_queued(move || settle(&auth, fallback));
    });
}

/// What a panicked worker or event thread needs to report it (#25).
struct PanicContext<'a> {
    sink: &'a EventSink,
    auth: &'a AuthSlot,
    state: &'a marketdata_core::ConnectionStateHandle,
    ending: &'a AtomicBool,
    /// Shared by the connection's worker and event thread, so a panic on
    /// both reports one `error`.
    reported: &'a AtomicBool,
    decision: &'a AtomicU8,
}

/// Report a panic on a connection's `thread` so the connection does not go
/// silently dead (#25): fire `error` (code -1) — rejecting `connect()` after
/// it unless its authentication was already reported — and `disconnect` if
/// it was reported and core has not closed it. The worker closes the core
/// connection.
/// Only the first panic of a connection fires them.
///
/// Both events go through the [`EventSink`], so each carries a keep-alive
/// clone and is delivered before the process may exit (#30). `ending` is set
/// before either listener runs, so connect() may be called again from it
/// (#44) — but only once the authentication decision is taken (#386).
fn report_panic(ctx: &PanicContext<'_>, thread: &str, payload: &(dyn std::any::Any + Send)) {
    let detail = payload
        .downcast_ref::<&str>()
        .map(|message| message.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_string());
    let reason = format!("WebSocket {} thread panicked: {}", thread, detail);

    // The other thread already reported this connection's end.
    if ctx.reported.swap(true, Ordering::SeqCst) {
        ctx.ending.store(true, Ordering::SeqCst);
        return;
    }

    let info = ErrorInfo::new(error_code::THREAD_PANIC, ErrorKind::Protocol, reason.clone());
    let error = EventArgs::Error(info.clone());
    if let Some(delay) = test_delay_before_panic_decision() {
        thread::sleep(delay);
    }
    // Reject connect() only if its authentication has not been reported yet,
    // taking that decision so it will not be (#44); once `authenticated` has
    // fired, connect() resolves and this is a disconnect like any other.
    //
    // Decided before `ending` is set (#386): a worker that sees `ending` once
    // core has authenticated takes the decision to abort, and would reject
    // connect() as aborted (2010) instead of with this panic.
    let aborted = decide(ctx.decision, AUTH_ABORTED);
    ctx.ending.store(true, Ordering::SeqCst);
    if aborted {
        fire_and_settle(
            ctx.sink,
            "error",
            error,
            ctx.auth,
            AuthOutcome::Failed(Failure::Coded(info)),
            None,
        );
        return;
    }
    ctx.sink.emit("error", error);
    if !ctx.state.is_closed() {
        // Neither you nor the server ended it, and the worker closes the
        // connection without reconnecting (#293).
        ctx.sink.emit(
            "disconnect",
            EventArgs::Json(serde_json::json!({
                "code": null,
                "reason": reason,
                "intent": "network",
                "willReconnect": false,
            })),
        );
    }
}

/// `FUGLE_MARKETDATA_TEST_PANIC`, naming where a test wants a WebSocket
/// thread to panic (#25). Read on the JS thread when connecting, so tests can
/// set it through `process.env`. Debug builds only.
#[cfg(debug_assertions)]
fn test_panic_site() -> Option<String> {
    std::env::var("FUGLE_MARKETDATA_TEST_PANIC").ok()
}

#[cfg(not(debug_assertions))]
fn test_panic_site() -> Option<String> {
    None
}

/// Panic if the test asked for one at `here` (`ws_worker`, `ws_events`).
#[cfg(debug_assertions)]
fn inject_test_panic(site: Option<&str>, here: &str) {
    if site == Some(here) {
        panic!("injected test panic at {}", here);
    }
}

#[cfg(not(debug_assertions))]
#[inline(always)]
fn inject_test_panic(_site: Option<&str>, _here: &str) {}

/// Emit `event`, then settle the pending `connect()` calls with `outcome` once
/// the listener has returned, so it runs before the Promise settles as it did
/// in 1.x, which emitted before settling (#23). A `connect()` that joins
/// after the event is queued is settled by it too.
///
/// `ending`, when given and `connect()` is still pending, is set before the
/// event is emitted, so calling connect() again from the listener or the
/// rejection is not refused as already connected (#44).
fn fire_and_settle(
    sink: &EventSink,
    event: &'static str,
    data: EventArgs,
    auth: &AuthSlot,
    outcome: AuthOutcome,
    ending: Option<&AtomicBool>,
) {
    let pending = !lock_auth(auth).waiting.is_empty();
    if let Some(ending) = ending.filter(|_| pending) {
        ending.store(true, Ordering::SeqCst);
    }
    // Settled even with no `connect()` pending, to record how the connection
    // ended for one that joins its wait later (#273).
    let auth = Arc::clone(auth);
    sink.emit_then(event, data, move || settle(&auth, outcome));
}

// Unit tests are disabled because ThreadsafeFunction requires Node.js runtime
// Integration tests are done via JavaScript (test_websocket.js)

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn queue(
        overflow: marketdata_core::MessageOverflow,
        buffer: usize,
        max_age_ms: Option<u64>,
    ) -> MessageQueueSettings {
        MessageQueueSettings { overflow, buffer, max_age: max_age_ms.map(Duration::from_millis) }
    }

    #[test]
    fn in_flight_limit_follows_overflow_and_max_age() {
        use marketdata_core::MessageOverflow::{DropNewest, DropOldest, Unbounded};
        assert_eq!(queue(DropNewest, 4096, None).in_flight_limit(), Some(4096));
        assert_eq!(queue(Unbounded, 4096, None).in_flight_limit(), None);
        assert_eq!(queue(DropOldest, 4096, None).in_flight_limit(), Some(256));
        assert_eq!(queue(DropOldest, 16, None).in_flight_limit(), Some(16));
        assert_eq!(queue(DropNewest, 4096, Some(50)).in_flight_limit(), Some(256));
        assert_eq!(queue(DropNewest, 16, Some(50)).in_flight_limit(), Some(16));
        assert_eq!(queue(Unbounded, 4096, Some(50)).in_flight_limit(), Some(256));
        assert_eq!(queue(Unbounded, 16, Some(50)).in_flight_limit(), Some(256));
    }

    #[test]
    fn parse_accepts_drop_oldest_and_rejects_others() {
        let parsed = MessageQueueSettings::parse(Some("dropOldest"), None, None).unwrap();
        assert_eq!(parsed.overflow, marketdata_core::MessageOverflow::DropOldest);
        let err = MessageQueueSettings::parse(Some("drop_oldest"), None, None).err().unwrap();
        assert_eq!(
            err,
            "messageOverflow must be 'dropNewest', 'dropOldest' or 'unbounded', got \"drop_oldest\""
        );
        let mut config = marketdata_core::ConnectionConfig::builder(
            "wss://example.com",
            marketdata_core::AuthRequest::with_api_key("k"),
        )
        .build();
        queue(marketdata_core::MessageOverflow::DropOldest, 8, Some(5)).apply(&mut config);
        assert_eq!(config.message_max_age, Some(Duration::from_millis(5)));
        assert_eq!(config.message_buffer, 8);
    }

    /// Whether `wait_for_room()` returns within `timeout`.
    fn room_within(in_flight: &Arc<InFlight>, env_ended: EnvEnded, timeout: Duration) -> mpsc::Receiver<()> {
        let (tx, rx) = mpsc::channel();
        let waiter = Arc::clone(in_flight);
        std::thread::spawn(move || {
            waiter.wait_for_room(&env_ended);
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(timeout).is_err(),
            "room while the only slot was taken"
        );
        rx
    }

    #[test]
    fn a_call_discarded_without_running_gives_back_its_in_flight_slot() {
        // napi drops a queued call's closure without running it when the
        // threadsafe function is torn down with the environment.
        let in_flight = Arc::new(InFlight::new(Some(1)));
        let permit = in_flight.acquire();
        let call = move || drop(permit);
        let (_ended, env_ended) = tokio::sync::watch::channel(false);
        let room = room_within(&in_flight, EnvEnded(env_ended), Duration::from_millis(200));
        drop(call);
        room.recv_timeout(Duration::from_secs(5))
            .expect("a discarded call kept its slot, so the reader would wait forever");
    }

    #[test]
    fn the_end_of_the_environment_ends_the_wait_for_room() {
        // napi leaks a call still queued then, and the slot with it (#519).
        let in_flight = Arc::new(InFlight::new(Some(1)));
        let _leaked = in_flight.acquire();
        let (ended, env_ended) = tokio::sync::watch::channel(false);
        let room = room_within(&in_flight, EnvEnded(env_ended), Duration::from_millis(200));
        ended.send_replace(true);
        room.recv_timeout(Duration::from_secs(5))
            .expect("the reader waits for a slot nothing gives back");
    }

    #[test]
    fn unbounded_never_waits() {
        let in_flight = Arc::new(InFlight::new(None));
        let _permits: Vec<_> = (0..8).map(|_| in_flight.acquire()).collect();
        let (_ended, env_ended) = tokio::sync::watch::channel(false);
        in_flight.wait_for_room(&EnvEnded(env_ended));
    }
}
