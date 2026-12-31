//! Reuse of temporary buffers across matrix passes (eliminates Android page-fault overhead
//! while keeping retained pool RAM strictly bounded to <= 2.5 MiB).

use alloc::vec::Vec;

pub fn zeros(n: usize) -> Vec<f32> {
    if let Some(mut v) = imp::take(n) {
        v.clear();
        v.resize(n, 0.0);
        return v;
    }
    vec![0.0; n]
}

pub fn any(n: usize) -> Vec<f32> {
    if let Some(mut v) = imp::take(n) {
        v.resize(n, 0.0);
        return v;
    }
    vec![0.0; n]
}

pub fn any_i8(n: usize) -> Vec<i8> {
    if let Some(mut v) = imp::take_i8(n) {
        v.resize(n, 0);
        return v;
    }
    vec![0; n]
}

pub use imp::{clear, give, give_i8};

#[cfg(feature = "std")]
mod imp {
    use std::sync::Mutex;

    const MIN: usize = 1024;
    const CAP_F32: usize = 512 * 1024; // 2 MiB f32 max kept
    const CAP_I8: usize = 512 * 1024;  // 512 KiB i8 max kept

    struct Pool {
        free: Vec<Vec<f32>>,
        kept: usize,
        free_i8: Vec<Vec<i8>>,
        kept_i8: usize,
    }

    static POOL: Mutex<Pool> = Mutex::new(Pool {
        free: Vec::new(),
        kept: 0,
        free_i8: Vec::new(),
        kept_i8: 0,
    });

    fn lock() -> std::sync::MutexGuard<'static, Pool> {
        POOL.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn take(n: usize) -> Option<Vec<f32>> {
        if n < MIN {
            return None;
        }
        let mut p = lock();
        let i = (0..p.free.len())
            .filter(|&i| (n..=2 * n).contains(&p.free[i].capacity()))
            .min_by_key(|&i| p.free[i].capacity())?;
        let v = p.free.swap_remove(i);
        p.kept -= v.capacity();
        Some(v)
    }

    pub fn give(v: Vec<f32>) {
        let c = v.capacity();
        if c < MIN || c > CAP_F32 {
            return;
        }
        let mut p = lock();
        if p.kept + c <= CAP_F32 {
            p.kept += c;
            p.free.push(v);
        }
    }

    pub fn take_i8(n: usize) -> Option<Vec<i8>> {
        if n < MIN {
            return None;
        }
        let mut p = lock();
        let i = (0..p.free_i8.len())
            .filter(|&i| (n..=2 * n).contains(&p.free_i8[i].capacity()))
            .min_by_key(|&i| p.free_i8[i].capacity())?;
        let v = p.free_i8.swap_remove(i);
        p.kept_i8 -= v.capacity();
        Some(v)
    }

    pub fn give_i8(v: Vec<i8>) {
        let c = v.capacity();
        if c < MIN || c > CAP_I8 {
            return;
        }
        let mut p = lock();
        if p.kept_i8 + c <= CAP_I8 {
            p.kept_i8 += c;
            p.free_i8.push(v);
        }
    }

    pub fn clear() {
        let (free, free_i8) = {
            let mut p = lock();
            p.kept = 0;
            p.kept_i8 = 0;
            (core::mem::take(&mut p.free), core::mem::take(&mut p.free_i8))
        };
        drop(free);
        drop(free_i8);
    }
}

#[cfg(not(feature = "std"))]
mod imp {
    use alloc::vec::Vec;
    use core::cell::UnsafeCell;
    use core::sync::atomic::{AtomicBool, Ordering};

    const MIN: usize = 1024;
    const CAP_F32: usize = 512 * 1024;
    const CAP_I8: usize = 512 * 1024;

    struct Pool {
        free: Vec<Vec<f32>>,
        kept: usize,
        free_i8: Vec<Vec<i8>>,
        kept_i8: usize,
    }

    struct SpinLock(AtomicBool, UnsafeCell<Pool>);
    unsafe impl Sync for SpinLock {}

    static POOL: SpinLock = SpinLock(
        AtomicBool::new(false),
        UnsafeCell::new(Pool {
            free: Vec::new(),
            kept: 0,
            free_i8: Vec::new(),
            kept_i8: 0,
        }),
    );

    #[inline(always)]
    fn with_lock<R>(f: impl FnOnce(&mut Pool) -> R) -> R {
        while POOL.0.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            core::hint::spin_loop();
        }
        let r = f(unsafe { &mut *POOL.1.get() });
        POOL.0.store(false, Ordering::Release);
        r
    }

    pub fn take(n: usize) -> Option<Vec<f32>> {
        if n < MIN {
            return None;
        }
        with_lock(|p| {
            let i = (0..p.free.len())
                .filter(|&i| (n..=2 * n).contains(&p.free[i].capacity()))
                .min_by_key(|&i| p.free[i].capacity())?;
            let v = p.free.swap_remove(i);
            p.kept -= v.capacity();
            Some(v)
        })
    }

    pub fn give(v: Vec<f32>) {
        let c = v.capacity();
        if c < MIN || c > CAP_F32 {
            return;
        }
        with_lock(|p| {
            if p.kept + c <= CAP_F32 {
                p.kept += c;
                p.free.push(v);
            }
        });
    }

    pub fn take_i8(n: usize) -> Option<Vec<i8>> {
        if n < MIN {
            return None;
        }
        with_lock(|p| {
            let i = (0..p.free_i8.len())
                .filter(|&i| (n..=2 * n).contains(&p.free_i8[i].capacity()))
                .min_by_key(|&i| p.free_i8[i].capacity())?;
            let v = p.free_i8.swap_remove(i);
            p.kept_i8 -= v.capacity();
            Some(v)
        })
    }

    pub fn give_i8(v: Vec<i8>) {
        let c = v.capacity();
        if c < MIN || c > CAP_I8 {
            return;
        }
        with_lock(|p| {
            if p.kept_i8 + c <= CAP_I8 {
                p.kept_i8 += c;
                p.free_i8.push(v);
            }
        });
    }

    pub fn clear() {
        let (free, free_i8) = with_lock(|p| {
            p.kept = 0;
            p.kept_i8 = 0;
            (core::mem::take(&mut p.free), core::mem::take(&mut p.free_i8))
        });
        drop(free);
        drop(free_i8);
    }
}
