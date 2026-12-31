//! The lang items a `no_std` static/shared library has to carry (matching `tinyasr`'s exact pattern).
//!
//! Forwards global allocation to the host C runtime (`malloc`/`free`) with alignment support;
//! panics abort without pulling in `core::fmt`.

use core::alloc::{GlobalAlloc, Layout};

extern "C" {
    fn malloc(size: usize) -> *mut u8;
    fn free(ptr: *mut u8);
    fn abort() -> !;
}

struct HostAlloc;

const MALLOC_ALIGN: usize = core::mem::align_of::<usize>();

unsafe impl GlobalAlloc for HostAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() <= MALLOC_ALIGN {
            return malloc(layout.size());
        }
        let Some(padded) = layout.size().checked_add(layout.align() + core::mem::size_of::<usize>()) else {
            return core::ptr::null_mut();
        };
        let raw = malloc(padded);
        if raw.is_null() {
            return raw;
        }
        let reserved = raw.add(core::mem::size_of::<*mut u8>());
        let aligned = reserved.add(reserved.align_offset(layout.align()));
        (aligned as *mut *mut u8).sub(1).write(raw);
        aligned
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if layout.align() <= MALLOC_ALIGN {
            free(ptr);
        } else {
            free((ptr as *mut *mut u8).sub(1).read());
        }
    }
}

#[global_allocator]
static ALLOCATOR: HostAlloc = HostAlloc;

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    unsafe { abort() }
}

/// Android's precompiled `core`/`alloc` reference this symbol even under `panic = "abort"`.
#[no_mangle]
pub extern "C" fn rust_eh_personality() {}
