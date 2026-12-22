//! State of a [`RestClient`](super::client::RestClient) that has to stay
//! usable in a forked child (#414). [`PerProcess`] also serves the Python
//! binding's WebSocket clients and the credential handle (#424).
//!
//! The process-wide caches that a connect reads (the system root certificates,
//! the proxy settings) use it too, as a `OnceLock` a parent's thread was
//! filling at the `fork` would block the child for good.
//!
//! `fork` copies the parent's memory but only the calling thread. A lock that
//! another thread held is never released in the child, so nothing here locks.

use std::marker::PhantomData;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

struct Owned<T> {
    pid: u32,
    value: T,
}

/// A value each process builds for itself: the first use in a forked child
/// replaces the one inherited from the parent.
///
/// The inherited value is never used again and never dropped. The connection
/// pool it stands for shares its sockets with the parent, so closing a TLS
/// session from the child could end the parent's connection; and a thread of
/// the parent may have been changing the pool when it forked. The child only
/// keeps a few descriptors and their memory, once per client and fork.
pub struct PerProcess<T> {
    current: AtomicPtr<Owned<T>>,
    /// Makes `Send`, `Sync` and the unwind-safety traits follow `T`.
    _owns: PhantomData<T>,
}

impl<T> PerProcess<T> {
    /// A cell holding `value`, this process's.
    pub fn new(value: T) -> Self {
        let owned = Box::new(Owned {
            pid: std::process::id(),
            value,
        });
        Self {
            current: AtomicPtr::new(Box::into_raw(owned)),
            _owns: PhantomData,
        }
    }

    /// A cell with no value yet, for one built on first use.
    pub(crate) const fn empty() -> Self {
        Self {
            current: AtomicPtr::new(std::ptr::null_mut()),
            _owns: PhantomData,
        }
    }

    /// This process's value, if it has one: `None` in a forked child that has
    /// not built its own yet.
    pub fn current(&self) -> Option<&T> {
        // SAFETY: as in `get_or_try_build`.
        unsafe { self.current.load(Ordering::Acquire).as_ref() }
            .filter(|owned| owned.pid == std::process::id())
            .map(|owned| &owned.value)
    }

    /// [`get_or_try_build`](Self::get_or_try_build) that cannot fail: a
    /// `OnceLock::get_or_init` that a forked child is not blocked on, except
    /// that threads racing on the first call may each run `build`.
    pub(crate) fn get_or_build(&self, build: impl FnOnce(Option<&T>) -> T) -> &T {
        let built: Result<&T, std::convert::Infallible> =
            self.get_or_try_build(|inherited| Ok(build(inherited)));
        match built {
            Ok(value) => value,
            Err(never) => match never {},
        }
    }

    /// This process's value, built by `rebuild` from the inherited one on the
    /// first call after a fork.
    pub fn get(&self, rebuild: impl FnOnce(&T) -> T) -> &T {
        self.get_or_build(|inherited| {
            rebuild(inherited.expect("a cell made by `new` holds a value"))
        })
    }

    /// This process's value, built on the first call that finds none: from
    /// nothing in an [`empty`](Self::empty) cell, from the inherited value
    /// after a fork. Threads racing to build keep one of the results.
    pub(crate) fn get_or_try_build<E>(
        &self,
        build: impl FnOnce(Option<&T>) -> Result<T, E>,
    ) -> Result<&T, E> {
        let pid = std::process::id();
        let seen = self.current.load(Ordering::Acquire);
        // SAFETY: `current` is null or points to a box from `new` or from
        // below, which is freed only by `drop`, and `&self` rules that out.
        let inherited = unsafe { seen.as_ref() };
        if let Some(owned) = inherited.filter(|owned| owned.pid == pid) {
            return Ok(&owned.value);
        }
        let fresh = Box::into_raw(Box::new(Owned {
            pid,
            value: build(inherited.map(|owned| &owned.value))?,
        }));
        Ok(match self
            .current
            .compare_exchange(seen, fresh, Ordering::AcqRel, Ordering::Acquire)
        {
            // SAFETY: as above; `seen` is left allocated on purpose.
            Ok(_) => unsafe { &(*fresh).value },
            Err(winner) => {
                // SAFETY: `fresh` was never shared.
                drop(unsafe { Box::from_raw(fresh) });
                // SAFETY: as above. Only this process replaces the value, so
                // the winner is another of its threads.
                unsafe { &(*winner).value }
            }
        })
    }
}

impl<T> Drop for PerProcess<T> {
    fn drop(&mut self) {
        let current = *self.current.get_mut();
        // SAFETY: `current` is a live box, and `&mut self` means no one else
        // reads it. An inherited one is left alone (see the type's docs).
        unsafe {
            if !current.is_null() && (*current).pid == std::process::id() {
                drop(Box::from_raw(current));
            }
        }
    }
}

/// A value that is read often and replaced rarely, without a lock.
///
/// A replaced value is freed unless a read is in progress, in which case it
/// is leaked: reads last as long as one clone, so that takes a replacement at
/// that very moment. (A child forked during a read leaks each value it
/// replaces.)
pub(super) struct Swap<T> {
    current: AtomicPtr<T>,
    readers: AtomicUsize,
    /// Makes `Send`, `Sync` and the unwind-safety traits follow `T`.
    _owns: PhantomData<T>,
}

impl<T: Clone> Swap<T> {
    pub(super) fn new(value: T) -> Self {
        Self {
            current: AtomicPtr::new(Box::into_raw(Box::new(value))),
            readers: AtomicUsize::new(0),
            _owns: PhantomData,
        }
    }

    /// A clone of the current value. `T::clone` must not panic.
    pub(super) fn load(&self) -> T {
        // `SeqCst` on these and in `store`: a `store` that sees no reader is
        // ordered before this increment, so the load below sees its value.
        self.readers.fetch_add(1, Ordering::SeqCst);
        // SAFETY: a box from `new` or `store`; `store` frees one only when it
        // counts no reader after swapping it out.
        let value = unsafe { (*self.current.load(Ordering::SeqCst)).clone() };
        self.readers.fetch_sub(1, Ordering::SeqCst);
        value
    }

    pub(super) fn store(&self, value: T) {
        let old = self
            .current
            .swap(Box::into_raw(Box::new(value)), Ordering::SeqCst);
        if self.readers.load(Ordering::SeqCst) == 0 {
            // SAFETY: swapped out, and a reader that could still hold it
            // would be counted.
            drop(unsafe { Box::from_raw(old) });
        }
    }
}

impl<T> Drop for Swap<T> {
    fn drop(&mut self) {
        // SAFETY: a live box, and no one else can be reading it.
        drop(unsafe { Box::from_raw(*self.current.get_mut()) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    struct Counted(Arc<AtomicUsize>);

    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Make `cell` look inherited from another process, as after a fork.
    fn disown<T>(cell: &PerProcess<T>) {
        // SAFETY: the test owns the only reference to `cell`.
        unsafe { (*cell.current.load(Ordering::SeqCst)).pid ^= 1 };
    }

    #[test]
    fn keeps_the_value_within_a_process() {
        let cell = PerProcess::new(1);
        assert_eq!(*cell.get(|_| unreachable!("same process")), 1);
    }

    #[test]
    fn rebuilds_once_and_never_drops_the_inherited_value() {
        let dropped = Arc::new(AtomicUsize::new(0));
        let cell = PerProcess::new(Counted(Arc::clone(&dropped)));
        disown(&cell);
        cell.get(|_| Counted(Arc::clone(&dropped)));
        cell.get(|_| unreachable!("already rebuilt"));
        drop(cell);
        assert_eq!(dropped.load(Ordering::SeqCst), 1, "only the rebuilt value");
    }

    #[test]
    fn dropping_an_unused_inherited_value_leaves_it_alone() {
        let dropped = Arc::new(AtomicUsize::new(0));
        let cell = PerProcess::new(Counted(Arc::clone(&dropped)));
        disown(&cell);
        drop(cell);
        assert_eq!(dropped.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn an_empty_cell_builds_on_first_use_and_again_after_a_fork() {
        let cell = PerProcess::empty();
        assert_eq!(cell.get_or_try_build(|_| Err("not yet")), Err("not yet"));
        let build = |from: Option<&i32>| Ok::<_, ()>(from.map_or(1, |n| n + 1));
        assert_eq!(cell.get_or_try_build(build), Ok(&1));
        assert_eq!(cell.get_or_try_build(build), Ok(&1));
        disown(&cell);
        assert_eq!(cell.get_or_try_build(build), Ok(&2));
        drop(PerProcess::<i32>::empty());
    }

    #[test]
    fn swap_replaces_under_concurrent_reads() {
        let swap = Arc::new(Swap::new("0".to_string()));
        let readers: Vec<_> = (0..4)
            .map(|_| {
                let swap = Arc::clone(&swap);
                std::thread::spawn(move || {
                    for _ in 0..2000 {
                        assert!(swap.load().parse::<u32>().is_ok());
                    }
                })
            })
            .collect();
        for n in 1..2000 {
            swap.store(n.to_string());
        }
        for reader in readers {
            reader.join().unwrap();
        }
        assert_eq!(swap.load(), "1999");
    }
}
