//! The tokio runtime each WebSocket product client owns: freed once no
//! connection needs it, and safe to drop on any thread.

use marketdata_core::aio::WebSocketClient;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use tokio::runtime::{Builder, Handle, Runtime};

/// A runtime that can be dropped on any thread. Tokio panics when a runtime
/// is dropped inside an async context, which is where the last reference to a
/// client goes when an awaitable lets go of it; there the runtime shuts down
/// without waiting for its threads.
pub(crate) struct ClientRuntime(Option<Runtime>);

impl std::ops::Deref for ClientRuntime {
    type Target = Runtime;

    fn deref(&self) -> &Runtime {
        self.0.as_ref().expect("only taken by drop")
    }
}

impl Drop for ClientRuntime {
    fn drop(&mut self) {
        let Some(runtime) = self.0.take() else { return };
        if Handle::try_current().is_ok() {
            runtime.shutdown_background();
        }
    }
}

/// Shared so blocking calls can clone it out of its lock before they block.
pub(crate) type SharedRuntime = Arc<ClientRuntime>;

/// Drop a reference without waiting for the threads, should it be the last.
fn shut_down_in_background(runtime: SharedRuntime) {
    if let Some(runtime) = Arc::into_inner(runtime).and_then(|mut shared| shared.0.take()) {
        runtime.shutdown_background();
    }
}

/// A runtime without threads of its own, for one call on a connection that
/// has ended and whose client no longer keeps a runtime.
pub(crate) fn current_thread_runtime() -> std::io::Result<SharedRuntime> {
    let runtime = Builder::new_current_thread().enable_all().build()?;
    Ok(Arc::new(ClientRuntime(Some(runtime))))
}

/// A client's runtime, and the connects that are using it.
#[derive(Default)]
pub(crate) struct RuntimeSlot {
    /// `None` until a connect needs one, and again once nothing does.
    pub(crate) runtime: Option<SharedRuntime>,
    connecting: usize,
}

impl RuntimeSlot {
    fn get_or_create(&mut self) -> std::io::Result<SharedRuntime> {
        if let Some(runtime) = &self.runtime {
            return Ok(Arc::clone(runtime));
        }
        let runtime = Builder::new_multi_thread().enable_all().build()?;
        let runtime = Arc::new(ClientRuntime(Some(runtime)));
        self.runtime = Some(Arc::clone(&runtime));
        Ok(runtime)
    }
}

pub(crate) type RuntimeCell = Arc<Mutex<RuntimeSlot>>;

fn lock(slot: &Mutex<RuntimeSlot>) -> MutexGuard<'_, RuntimeSlot> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a client's stored connection says about its runtime.
pub(crate) enum Stored {
    /// A connection that is up, or reconnecting.
    InUse,
    /// No connection.
    Empty,
    /// A connection that is over for good.
    Ended(Arc<WebSocketClient>),
}

/// Frees a client's runtime, threads and file descriptors, once no connect is
/// in progress and no connection needs it. Holds neither the client nor its
/// connection, so a stream reader can keep one.
#[derive(Clone)]
pub(crate) struct IdleRuntime {
    slot: Weak<Mutex<RuntimeSlot>>,
    /// Called with the slot locked, so it must not take that lock.
    stored: Arc<dyn Fn() -> Stored + Send + Sync>,
}

impl IdleRuntime {
    pub(crate) fn new(
        slot: &RuntimeCell,
        stored: impl Fn() -> Stored + Send + Sync + 'static,
    ) -> Self {
        Self {
            slot: Arc::downgrade(slot),
            stored: Arc::new(stored),
        }
    }

    pub(crate) fn release(&self) {
        let Some(slot) = self.slot.upgrade() else {
            return;
        };
        let (runtime, ended) = {
            let mut slot = lock(&slot);
            if slot.connecting > 0 {
                return;
            }
            let ended = match (self.stored)() {
                Stored::InUse => return,
                Stored::Empty => None,
                Stored::Ended(client) => Some(client),
            };
            (slot.runtime.take(), ended)
        };
        // Outside the lock.
        let Some(runtime) = runtime else { return };
        if let Some(client) = ended {
            close_ended(client);
        }
        shut_down_in_background(runtime);
    }
}

/// Close what a connection that ended by itself still has open: its socket,
/// which also keeps the file descriptors of the runtime it was made on. The
/// state and what is queued stay as they are.
fn close_ended(client: Arc<WebSocketClient>) {
    let close = async move {
        let _ = client.force_close().await;
    };
    match Handle::try_current() {
        Ok(handle) => {
            handle.spawn(close);
        }
        Err(_) => {
            if let Ok(runtime) = current_thread_runtime() {
                runtime.block_on(close);
            }
        }
    }
}

/// A connect's hold on the runtime: it is not freed while one is alive, and
/// dropping it frees it if the connect left nothing that needs it.
pub(crate) struct RuntimeLease {
    slot: RuntimeCell,
    idle: IdleRuntime,
    runtime: Option<SharedRuntime>,
}

impl RuntimeLease {
    pub(crate) fn new(slot: &RuntimeCell, idle: IdleRuntime) -> std::io::Result<Self> {
        let runtime = {
            let mut slot = lock(slot);
            let runtime = slot.get_or_create()?;
            slot.connecting += 1;
            runtime
        };
        Ok(Self {
            slot: Arc::clone(slot),
            idle,
            runtime: Some(runtime),
        })
    }

    /// The runtime to connect on, taken again from the client: a
    /// `disconnect()` may have taken the one this lease started with.
    pub(crate) fn current(&mut self) -> std::io::Result<SharedRuntime> {
        let runtime = lock(&self.slot).get_or_create()?;
        if let Some(previous) = self.runtime.replace(Arc::clone(&runtime)) {
            shut_down_in_background(previous);
        }
        Ok(runtime)
    }
}

impl Drop for RuntimeLease {
    fn drop(&mut self) {
        lock(&self.slot).connecting -= 1;
        self.idle.release();
        if let Some(runtime) = self.runtime.take() {
            shut_down_in_background(runtime);
        }
    }
}
