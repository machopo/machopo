//! Rust's allocator in the `machopo` executable: mimalloc, and, where the
//! process is started with `MACHOPO_MEMORY_PARTS=1`, a ledger of what its
//! memory is for (`base::memory`), as Chromium's `base/allocator` stands
//! between `malloc` and PartitionAlloc.
//!
//! Each block then has one more byte than was asked for, its last, which says
//! whose it is: Rust gives the size back as it frees one, so the byte is found
//! without asking mimalloc. Without the ledger the blocks are as they would be
//! with mimalloc alone.
//!
//! Why the `unsafe` here is sound is in `soundness.md`.

#![allow(unsafe_code)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

use std::alloc::{GlobalAlloc, Layout};
use std::ffi::CStr;
use std::sync::atomic::{AtomicU8, Ordering};

use base::memory;

pub use usage::register_memory_dump_provider;

/// Gives the system back the pages of this thread's with nothing in them, what
/// other threads freed in them counted, and those any thread has left
/// (`base::memory::collect_thread`'s).
pub fn collect_thread() {
    // SAFETY: a thread may at any time, for itself.
    #[cfg(not(miri))]
    unsafe {
        libmimalloc_sys::mi_collect(true);
    }
}

/// What the blocks come from. Miri runs no C, and checks the rest with the
/// allocator it has.
#[cfg(not(miri))]
use mimalloc::MiMalloc as Blocks;
#[cfg(miri)]
use std::alloc::System as Blocks;

/// The executable's `#[global_allocator]`.
pub struct Allocator;

mod usage;

/// Read at the first allocation and never changed: a block is freed as it was
/// made.
static LEDGER: AtomicU8 = AtomicU8::new(UNREAD);
const UNREAD: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;

const VARIABLE: &CStr = c"MACHOPO_MEMORY_PARTS";

#[inline]
fn is_kept() -> bool {
    match LEDGER.load(Ordering::Relaxed) {
        OFF => false,
        ON => true,
        _ => read_environment(),
    }
}

/// Not `std::env::var`, which allocates. Threads that come here at once read
/// the same.
#[cold]
#[inline(never)]
fn read_environment() -> bool {
    // SAFETY: the name ends with a NUL. Until its first allocation the
    // process has the one thread, as starting another allocates, so none
    // changes the environment meanwhile (E1).
    let value = unsafe { libc::getenv(VARIABLE.as_ptr()) };
    let kept = !value.is_null() && {
        // SAFETY: what `getenv` gives ends with a NUL and, as above, isn't
        // changed while it is read.
        unsafe { CStr::from_ptr(value) == c"1" }
    };
    if kept {
        memory::keep();
    }
    usage::set_options();
    LEDGER.store(if kept { ON } else { OFF }, Ordering::Relaxed);
    kept
}

/// `size` bytes and the one that says whose they are; `None` where that is
/// more than a block can have.
#[inline]
fn with_owner(size: usize, align: usize) -> Option<Layout> {
    Layout::from_size_align(size.checked_add(1)?, align).ok()
}

// SAFETY: every block is one of `Blocks`', freed and resized with the layout
// it was made with: `layout` itself, or where a ledger is kept what
// `with_owner` gives for it (I1, I2). None of it unwinds (I4).
unsafe impl GlobalAlloc for Allocator {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if is_kept() {
            // SAFETY: as the caller's.
            return unsafe { ledger::alloc(layout) };
        }
        // SAFETY: as the caller's.
        unsafe { Blocks.alloc(layout) }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if is_kept() {
            // SAFETY: as the caller's.
            return unsafe { ledger::alloc_zeroed(layout) };
        }
        // SAFETY: as the caller's.
        unsafe { Blocks.alloc_zeroed(layout) }
    }

    #[inline]
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if is_kept() {
            // SAFETY: as the caller's; the block was made with a ledger kept,
            // as that never changes (I1).
            return unsafe { ledger::dealloc(block, layout) };
        }
        // SAFETY: as the caller's; the block was made without (I1).
        unsafe { Blocks.dealloc(block, layout) }
    }

    #[inline]
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if is_kept() {
            // SAFETY: as in `dealloc`.
            return unsafe { ledger::realloc(block, layout, new_size) };
        }
        // SAFETY: as in `dealloc`.
        unsafe { Blocks.realloc(block, layout, new_size) }
    }
}

/// The same four where a ledger is kept. Not inlined: without one, every
/// place that allocates would carry them for nothing.
mod ledger {
    use super::*;

    /// # Safety
    ///
    /// As [`GlobalAlloc::alloc`]'s.
    #[inline(never)]
    pub(super) unsafe fn alloc(layout: Layout) -> *mut u8 {
        let Some(whole) = with_owner(layout.size(), layout.align()) else {
            return std::ptr::null_mut();
        };
        // SAFETY: `whole` isn't empty: it has the owner's byte.
        let block = unsafe { Blocks.alloc(whole) };
        // SAFETY: made with `whole`, just now.
        unsafe { owned(block, layout) }
    }

    /// # Safety
    ///
    /// As [`GlobalAlloc::alloc_zeroed`]'s.
    #[inline(never)]
    pub(super) unsafe fn alloc_zeroed(layout: Layout) -> *mut u8 {
        let Some(whole) = with_owner(layout.size(), layout.align()) else {
            return std::ptr::null_mut();
        };
        // SAFETY: `whole` isn't empty: it has the owner's byte.
        let block = unsafe { Blocks.alloc_zeroed(whole) };
        // SAFETY: made with `whole`, just now.
        unsafe { owned(block, layout) }
    }

    /// A new block is this thread's part's; null, where there was none to
    /// give, is no one's.
    ///
    /// # Safety
    ///
    /// `block` is null, or a block of `with_owner` of `layout` that no one
    /// else has yet.
    #[inline]
    unsafe fn owned(block: *mut u8, layout: Layout) -> *mut u8 {
        if !block.is_null() {
            let part = memory::allocated(layout.size());
            // SAFETY: the block's last byte (I2).
            unsafe { block.add(layout.size()).write(part) };
            block.expose_provenance();
        }
        block
    }

    /// `block` as good for all of it. What Rust gives back may be good for the
    /// bytes it asked for alone (a `Box`'s is, by Stacked Borrows), and the
    /// owner's is past them: that one was exposed as the block was made. What
    /// was given is exposed too, as only it may end the borrow of a `Box`
    /// that is dropped in the function it was passed to.
    #[inline]
    fn whole(block: *mut u8) -> *mut u8 {
        std::ptr::with_exposed_provenance_mut(block.expose_provenance())
    }

    /// # Safety
    ///
    /// As [`GlobalAlloc::dealloc`]'s, and the block was made here.
    #[inline(never)]
    pub(super) unsafe fn dealloc(block: *mut u8, layout: Layout) {
        let block = whole(block);
        // SAFETY: the block's last byte, written as it was made (I2).
        let part = unsafe { block.add(layout.size()).read() };
        memory::freed(part, layout.size());
        // SAFETY: what `with_owner` gave as the block was made (I3).
        unsafe {
            let made_with =
                Layout::from_size_align_unchecked(layout.size().unchecked_add(1), layout.align());
            Blocks.dealloc(block, made_with);
        }
    }

    /// What grows stays whose it was.
    ///
    /// # Safety
    ///
    /// As [`GlobalAlloc::realloc`]'s, and the block was made here.
    #[inline(never)]
    pub(super) unsafe fn realloc(block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let Some(new_whole) = with_owner(new_size, layout.align()) else {
            return std::ptr::null_mut();
        };
        let block = whole(block);
        // SAFETY: the block's last byte, written as it was made (I2). Read
        // before, as a smaller block hasn't it.
        let part = unsafe { block.add(layout.size()).read() };
        // SAFETY: what `with_owner` gave as the block was made (I3); the new
        // size is a layout's.
        let resized = unsafe {
            let made_with =
                Layout::from_size_align_unchecked(layout.size().unchecked_add(1), layout.align());
            Blocks.realloc(block, made_with, new_whole.size())
        };
        if !resized.is_null() {
            memory::resized(part, layout.size(), new_size);
            // SAFETY: the last byte of the block it is now (I2).
            unsafe { resized.add(new_size).write(part) };
            resized.expose_provenance();
        }
        resized
    }
}

#[cfg(test)]
mod tests;
