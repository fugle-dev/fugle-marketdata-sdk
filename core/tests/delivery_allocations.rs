//! `DeliveryReader` copies and allocates nothing per message (#569).
//!
//! In a file of its own, as it replaces the allocator.

#![cfg(feature = "test-utils")]

use marketdata_core::testing::FakeStream;
use marketdata_core::websocket::delivery::{Delivery, DeliveryReader};
use marketdata_core::websocket::{ConnectionConfig, StreamItem};
use marketdata_core::AuthRequest;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

const MESSAGES: usize = 1000;

struct Counting;

thread_local! {
    static ALLOCATED: Cell<usize> = const { Cell::new(0) };
}

fn count() {
    let _ = ALLOCATED.try_with(|n| n.set(n.get() + 1));
}

// SAFETY: every call goes to `System` as it came.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// How often `read` allocates, for a queue of [`MESSAGES`] messages.
fn allocations(read: impl FnOnce(std::sync::Arc<marketdata_core::websocket::StreamReceiver>) -> usize) -> usize {
    let config = ConnectionConfig::builder("ws://127.0.0.1", AuthRequest::with_api_key("k")).build();
    let (fake, stream) = FakeStream::new(&config);
    fake.authenticated(&[r#"{"event":"authenticated"}"#]);
    for id in 1..MESSAGES {
        fake.message(&format!(r#"{{"event":"data","id":"{id}","data":{{"price":1}}}}"#));
    }
    drop(fake);
    let before = ALLOCATED.get();
    assert_eq!(read(stream), MESSAGES);
    ALLOCATED.get() - before
}

#[test]
fn reading_allocates_as_often_as_the_stream_itself() {
    let stream = allocations(|stream| {
        std::iter::from_fn(|| stream.receive().ok())
            .filter(|item| matches!(item, StreamItem::Message(_)))
            .count()
    });
    let deliveries = allocations(|stream| {
        DeliveryReader::new(stream)
            .filter(|delivery| matches!(delivery, Delivery::Message { .. }))
            .count()
    });
    // The one copy of the `authenticated` frame's text, once per connection.
    assert_eq!(deliveries, stream + 1, "for {MESSAGES} messages");
}
