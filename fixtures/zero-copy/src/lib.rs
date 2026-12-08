/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/. */

//! Borrowed `&[u8]` and `&mut [u8]` arguments, which cross the FFI as `ForeignBytes` (pointer +
//! length) instead of being copied through a `RustBuffer`.
//!
//! There is deliberately no async function here: one taking `&[u8]` does not compile, because
//! `ForeignBytes` holds a `*const u8` so the generated future isn't `Send` and fails
//! `rust_future_new`'s bound.

use std::sync::Arc;

uniffi::setup_scaffolding!("zero_copy");

#[uniffi::export]
fn checksum_borrowed(data: &[u8]) -> u64 {
    data.iter().map(|b| *b as u64).sum()
}

/// Baseline for `checksum_borrowed`.
#[uniffi::export]
fn checksum_owned(data: Vec<u8>) -> u64 {
    data.iter().map(|b| *b as u64).sum()
}

/// Lets a caller mutate its buffer between calls and see the change, which a copy would hide.
#[uniffi::export]
fn first_byte_borrowed(data: &[u8]) -> u8 {
    data.first().copied().unwrap_or(0)
}

#[uniffi::export]
fn len_borrowed(data: &[u8]) -> u32 {
    data.len() as u32
}

/// Argument order has to survive the two `bytes` taking different FFI paths.
#[uniffi::export]
fn concat_borrowed_and_owned(borrowed: &[u8], owned: Vec<u8>) -> Vec<u8> {
    [borrowed, &owned].concat()
}

/// Writes each byte's own index.
#[uniffi::export]
fn fill_bytes(data: &mut [u8]) {
    data.iter_mut().enumerate().for_each(|(i, b)| *b = i as u8);
}

#[uniffi::export]
fn increment_bytes(data: &mut [u8]) {
    data.iter_mut().for_each(|b| *b = b.wrapping_add(1));
}

/// Both borrow kinds in one call. Copies as much of `src` as fits and returns that length.
#[uniffi::export]
fn copy_borrowed(src: &[u8], dst: &mut [u8]) -> u32 {
    let len = src.len().min(dst.len());
    dst[..len].copy_from_slice(&src[..len]);
    len as u32
}

/// Lets the same borrowed-bytes call be made as a method, which reaches the FFI through Java's
/// `callWithHandle` instead of calling it directly.
#[derive(uniffi::Object)]
pub struct Checksummer;

#[uniffi::export]
impl Checksummer {
    #[uniffi::constructor]
    fn new() -> Arc<Self> {
        Arc::new(Self)
    }

    fn checksum_borrowed(&self, data: &[u8]) -> u64 {
        data.iter().map(|b| *b as u64).sum()
    }

    fn increment_bytes(&self, data: &mut [u8]) {
        increment_bytes(data)
    }
}
