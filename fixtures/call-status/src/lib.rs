/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

//! Failures reported through `RustCallStatus`: the error buffer Rust hands over with them, calls
//! that fail while nested inside another call on the same thread, and callbacks that fail with a
//! throwable Java does not class as an `Exception`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

uniffi::setup_scaffolding!("call_status");

static LIVE_BYTES: AtomicI64 = AtomicI64::new(0);

struct CountingAllocator;

// SAFETY: allocation is delegated to `System` with the caller's layout and pointer untouched.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract for `layout`.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            LIVE_BYTES.fetch_add(layout.size() as i64, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `alloc` above, so from `System`, with this `layout`.
        unsafe { System.dealloc(ptr, layout) };
        LIVE_BYTES.fetch_sub(layout.size() as i64, Ordering::Relaxed);
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// Bytes this library has allocated and not yet freed, buffers handed across the FFI included.
#[uniffi::export]
fn live_bytes() -> i64 {
    LIVE_BYTES.load(Ordering::Relaxed)
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum CallError {
    #[error("refused: {reason}")]
    Refused { reason: String },
    #[error("callback failed: {reason}")]
    CallbackFailed { reason: String },
}

impl From<uniffi::UnexpectedUniFFICallbackError> for CallError {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::CallbackFailed { reason: e.reason }
    }
}

/// An interface used as an error, which reaches the caller as a handle rather than as serialized
/// fields.
#[derive(Debug, thiserror::Error, uniffi::Object)]
#[error("rejected")]
#[uniffi::export(Debug, Display)]
pub struct Rejection;

#[uniffi::export]
fn refuse(reason: String) -> Result<(), CallError> {
    Err(CallError::Refused { reason })
}

#[uniffi::export]
fn reject() -> Result<(), Arc<Rejection>> {
    Err(Arc::new(Rejection))
}

/// Implemented in Java by something that makes failing calls into Rust before it returns.
#[uniffi::export(with_foreign)]
pub trait Reentrant: Send + Sync {
    fn reenter(&self, depth: u32) -> Result<u32, CallError>;
}

#[uniffi::export]
fn call_reentrant(callback: Arc<dyn Reentrant>, depth: u32, fail: bool) -> Result<u32, CallError> {
    let value = callback.reenter(depth)?;
    if fail {
        Err(CallError::Refused {
            reason: depth.to_string(),
        })
    } else {
        Ok(value + 1)
    }
}

#[uniffi::export(with_foreign)]
pub trait Unreliable: Send + Sync {
    fn checked(&self) -> Result<u32, CallError>;
    /// With no error type, a failure in the implementation reaches Rust as a panic.
    fn unchecked(&self) -> u32;
}

#[uniffi::export]
fn call_checked(callback: Arc<dyn Unreliable>) -> Result<u32, CallError> {
    callback.checked()
}

#[uniffi::export]
fn call_unchecked(callback: Arc<dyn Unreliable>) -> u32 {
    callback.unchecked()
}
