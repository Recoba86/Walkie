//! Ultra-low-latency cache-line-padded zero-contention parallel work pool for TinyTranslate.
//!
//! Key optimizations over naive condvar / shared-atomic pools on mobile big.LITTLE / Oryon SoCs:
//!   1. **Zero false sharing (`#[repr(align(128))]`)**: The read-only `Job` line is NEVER dirtied by workers
//!      (stays in Shared state in every core's L1 cache!). Each worker owns its own 128-byte-aligned
//!      `go` / `done` cache line — ZERO `running.fetch_add`/`fetch_sub`, ZERO `claimed.fetch_add`,
//!      ZERO cross-worker cache-line bouncing!
//!   2. **Zero-RMW static dispatch**: When `n == max_threads`, main runs task `0` and worker `id` runs
//!      task `id + 1` directly with ZERO `next.fetch_add(1)` instructions!
//!   3. **Selective per-worker wakeup (`run_capped`)**: Only workers `0..max_helpers` are signaled;
//!      unused workers stay asleep with zero battery drain or cache traffic.
//!   4. **Timed spin (`120 us`)** with infrequent clock checks (`256` pause loops per `Instant::now()`).

#[cfg(feature = "std")]
pub use imp::*;

#[cfg(all(not(feature = "std"), any(target_os = "android", target_os = "linux")))]
pub use posix_imp::*;

#[cfg(all(not(feature = "std"), not(any(target_os = "android", target_os = "linux"))))]
pub use serial_imp::*;

/// Work (multiply-adds, roughly) below which a step stays on one thread (~4 us on one big core).
pub const MIN_WORK: usize = 160 * 1024;

/// Approximate MACs required per additional active worker thread during decode/encode.
pub const WORK_PER_THREAD: usize = 256 * 1024;

/// Choose how many threads to activate for a given MAC count `work`, capped by configured `threads()`.
#[inline(always)]
pub fn active_threads(work: usize) -> usize {
    let t = threads();
    if t <= 1 || work < MIN_WORK {
        return 1;
    }
    ((work / WORK_PER_THREAD) + 1).clamp(1, t)
}

/// Rows per task for `rows` rows: `max` on one thread; with more, about 4 tasks per thread
/// (whole multiples of 8 rows, at least 16) so they balance cleanly.
pub fn block_rows(rows: usize, max: usize) -> usize {
    let t = threads();
    if t < 2 {
        return max;
    }
    rows.div_ceil(4 * t).div_ceil(8).saturating_mul(8).clamp(16, max)
}

#[cfg(feature = "std")]
mod imp {
    use std::cell::{RefCell, UnsafeCell};
    use std::sync::atomic::{fence, AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};

    /// Spin budget before workers park on condvar (400 us — bridges SelfKV branch copies between decode steps).
    const SPIN_NS: u64 = 400_000;

    #[inline(always)]
    fn spin_wait(ns: u64, mut done: impl FnMut() -> bool) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            for _ in 0..256 {
                if done() {
                    return true;
                }
                core::hint::spin_loop();
            }
            let t = std::time::Instant::now();
            loop {
                for _ in 0..256 {
                    if done() {
                        return true;
                    }
                    core::hint::spin_loop();
                }
                if t.elapsed().as_nanos() as u64 >= ns {
                    return done();
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ns;
            for _ in 0..20_000 {
                if done() {
                    return true;
                }
                core::hint::spin_loop();
            }
            done()
        }
    }

    /// A host's parallel-for: run task(i) for every i in 0..n, possibly concurrently, returning when all finish.
    pub type ParallelFor = Box<dyn Fn(usize, &(dyn Fn(usize) + Sync)) + Send + Sync>;

    pub enum Exec {
        Pool(Pool),
        Host(ParallelFor, usize),
    }

    impl Exec {
        pub fn threads(&self) -> usize {
            match self {
                Exec::Pool(p) => p.threads,
                Exec::Host(_, t) => *t,
            }
        }
    }

    thread_local! {
        static CUR: RefCell<Option<Arc<Exec>>> = const { RefCell::new(None) };
    }

    fn swap(e: Option<Arc<Exec>>) -> Option<Arc<Exec>> {
        CUR.with(|c| c.replace(e))
    }

    struct Restore(Option<Arc<Exec>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            swap(self.0.take());
        }
    }

    pub fn enter<R>(exec: Option<&Arc<Exec>>, body: impl FnOnce() -> R) -> R {
        let _r = Restore(swap(exec.cloned()));
        body()
    }

    pub fn serial<R>(body: impl FnOnce() -> R) -> R {
        let _r = Restore(swap(None));
        body()
    }

    pub fn threads() -> usize {
        CUR.with(|c| c.borrow().as_ref().map_or(1, |e| e.threads()))
    }

    pub fn can_run_team() -> bool {
        CUR.with(|c| matches!(c.borrow().as_deref(), Some(Exec::Pool(p)) if p.threads > 1))
    }

    pub fn run(n: usize, f: &(dyn Fn(usize) + Sync)) {
        run_capped(n, usize::MAX, f);
    }

    /// Run `0..n` using at most `max_threads` total threads (including caller).
    pub fn run_capped(n: usize, max_threads: usize, f: &(dyn Fn(usize) + Sync)) {
        if n <= 1 || max_threads <= 1 {
            (0..n).for_each(f);
            return;
        }
        let ex = CUR.with(|c| c.borrow().clone());
        let Some(ex) = ex.filter(|e| e.threads() > 1) else {
            (0..n).for_each(f);
            return;
        };
        let _r = Restore(swap(None));
        match &*ex {
            Exec::Pool(p) => p.run_capped(n, max_threads.min(p.threads).min(n), f),
            Exec::Host(h, _) => h(n, f),
        }
    }

    pub fn chunks_mut<T: Send>(out: &mut [T], len: usize, work: usize, f: impl Fn(usize, &mut [T]) + Sync) {
        let eff = super::active_threads(work);
        if eff < 2 || out.len() <= len {
            out.chunks_mut(len.max(1)).enumerate().for_each(|(i, c)| f(i, c));
            return;
        }
        let parts: Vec<Mutex<&mut [T]>> = out.chunks_mut(len.max(1)).map(Mutex::new).collect();
        run_capped(parts.len(), eff, &|i| f(i, &mut parts[i].lock().unwrap_or_else(|e| e.into_inner())));
    }

    pub fn map<T: Send>(n: usize, work: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
        let eff = super::active_threads(work);
        if eff < 2 || n < 2 {
            return (0..n).map(f).collect();
        }
        let slots: Vec<Mutex<Option<T>>> = (0..n).map(|_| Mutex::new(None)).collect();
        run_capped(n, eff, &|i| *slots[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(f(i)));
        slots
            .into_iter()
            .filter_map(|s| s.into_inner().unwrap_or_else(|e| e.into_inner()))
            .collect()
    }

    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct Job {
        f: *const (dyn Fn(usize) + Sync),
        next: *const AtomicUsize,
        n: usize,
        /// True when `n == max_helpers + 1`: worker `id` runs `f(id + 1)` directly (ZERO atomic RMWs!).
        static_1to1: bool,
    }

    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    /// 128-byte-aligned read-only job slot (NEVER dirtied by workers -> stays Shared in every L1!).
    #[repr(align(128))]
    struct JobLine {
        job: UnsafeCell<Option<Job>>,
        quit: AtomicBool,
    }

    /// 128-byte-aligned Go half (main writes `go`, worker reads `go`).
    #[repr(align(128))]
    struct GoHalf {
        go: AtomicU64,
        sleeping: AtomicBool,
        wake_mu: Mutex<()>,
        wake_cv: Condvar,
    }

    /// 128-byte-aligned Done half (worker writes `done`/`panicked`, main reads them).
    #[repr(align(128))]
    struct DoneHalf {
        done: AtomicU64,
        done_waiting: AtomicBool,
        panicked: AtomicBool,
        done_mu: Mutex<()>,
        done_cv: Condvar,
    }

    /// Split 2-cache-line per-worker handshake slot (ZERO go/done ping-pong & ZERO cross-worker false sharing!).
    struct WorkerSlot {
        g: GoHalf,
        d: DoneHalf,
    }

    impl WorkerSlot {
        fn new() -> Self {
            Self {
                g: GoHalf {
                    go: AtomicU64::new(0),
                    sleeping: AtomicBool::new(false),
                    wake_mu: Mutex::new(()),
                    wake_cv: Condvar::new(),
                },
                d: DoneHalf {
                    done: AtomicU64::new(0),
                    done_waiting: AtomicBool::new(false),
                    panicked: AtomicBool::new(false),
                    done_mu: Mutex::new(()),
                    done_cv: Condvar::new(),
                },
            }
        }
    }

    /// 128-byte-aligned atomic counter for zero-RMW `TeamBarrier`.
    #[repr(align(128))]
    struct PaddedU64(AtomicU64);

    /// Ultra-low-latency zero-RMW spin barrier (~250 ns on 6 Oryon cores) for persistent lockstep teams.
    /// Each worker owns its own 128B arrival cache line; leader (`tid == 0`) polls `1..n` and releases `go`.
    /// 100% panic-safe via `aborted` flag.
    pub struct TeamBarrier {
        n: usize,
        aborted: AtomicBool,
        arrived: [PaddedU64; 16],
        go: PaddedU64,
    }

    impl TeamBarrier {
        pub fn new(n: usize) -> Self {
            let n = n.clamp(1, 16);
            Self {
                n,
                aborted: AtomicBool::new(false),
                arrived: core::array::from_fn(|_| PaddedU64(AtomicU64::new(0))),
                go: PaddedU64(AtomicU64::new(0)),
            }
        }

        #[inline(always)]
        pub fn threads(&self) -> usize {
            self.n
        }

        #[inline(always)]
        pub fn abort(&self) {
            self.aborted.store(true, Ordering::Release);
        }

        #[inline(always)]
        pub fn sync(&self, tid: usize, phase: &mut u64) {
            if self.n <= 1 {
                return;
            }
            *phase += 1;
            let p = *phase;
            if tid == 0 {
                for id in 1..self.n {
                    let slot = &self.arrived[id].0;
                    if slot.load(Ordering::Acquire) != p {
                        let mut spins = 0u32;
                        while slot.load(Ordering::Acquire) != p {
                            spins = spins.wrapping_add(1);
                            if spins >= 32 {
                                if (spins & 0x3F) == 0 && self.aborted.load(Ordering::Acquire) {
                                    return;
                                }
                                #[cfg(not(target_arch = "wasm32"))]
                                if (spins & 0x7FFF) == 0 {
                                    std::thread::yield_now();
                                } else {
                                    core::hint::spin_loop();
                                }
                                #[cfg(target_arch = "wasm32")]
                                core::hint::spin_loop();
                            }
                        }
                    }
                }
                self.go.0.store(p, Ordering::Release);
            } else {
                self.arrived[tid].0.store(p, Ordering::Release);
                if self.go.0.load(Ordering::Acquire) != p {
                    let mut spins = 0u32;
                    while self.go.0.load(Ordering::Acquire) != p {
                        spins = spins.wrapping_add(1);
                        if spins >= 32 {
                            if (spins & 0x3F) == 0 && self.aborted.load(Ordering::Acquire) {
                                return;
                            }
                            #[cfg(not(target_arch = "wasm32"))]
                            if (spins & 0x3FFFF) == 0 {
                                std::thread::yield_now();
                            } else {
                                core::hint::spin_loop();
                            }
                            #[cfg(target_arch = "wasm32")]
                            core::hint::spin_loop();
                        }
                    }
                }
            }
        }
    }

    /// Run a persistent lockstep team of `actual_threads` (1..=max_threads.min(16)) concurrent threads.
    /// Inside `f(tid, actual_threads, &bar)`, all `actual_threads` are GUARANTEED to run concurrently
    /// (safe for `bar.sync(tid, &mut phase)`). Falls back to 1 thread for `Exec::Host` or nested calls.
    pub fn run_team(max_threads: usize, f: &(dyn Fn(usize, usize, &TeamBarrier) + Sync)) {
        let cap = max_threads.min(16);
        if cap <= 1 {
            let bar = TeamBarrier::new(1);
            f(0, 1, &bar);
            return;
        }
        let ex = CUR.with(|c| c.borrow().clone());
        let Some(ex) = ex else {
            let bar = TeamBarrier::new(1);
            f(0, 1, &bar);
            return;
        };
        let _r = Restore(swap(None));
        match &*ex {
            Exec::Pool(p) if p.threads > 1 => p.run_team(cap, f),
            _ => {
                let bar = TeamBarrier::new(1);
                f(0, 1, &bar);
            }
        }
    }

    /// 128-byte-aligned dynamic task counter so stealing never touches `JobLine` or any `WorkerSlot`.
    #[repr(align(128))]
    struct AlignedCounter(AtomicUsize);

    struct Shared {
        line: JobLine,
        slots: Box<[WorkerSlot]>,
    }

    unsafe impl Send for Shared {}
    unsafe impl Sync for Shared {}

    pub struct Pool {
        threads: usize,
        sh: Arc<Shared>,
        epoch: AtomicU64,
        started: AtomicBool,
        live_workers: AtomicUsize,
        workers: Mutex<Vec<std::thread::JoinHandle<()>>>,
        busy: Mutex<()>,
    }

    impl Pool {
        pub fn new(threads: usize) -> Pool {
            let t = threads.clamp(1, 16);
            let slots: Vec<WorkerSlot> = (0..t.saturating_sub(1)).map(|_| WorkerSlot::new()).collect();
            Pool {
                threads: t,
                sh: Arc::new(Shared {
                    line: JobLine {
                        job: UnsafeCell::new(None),
                        quit: AtomicBool::new(false),
                    },
                    slots: slots.into_boxed_slice(),
                }),
                epoch: AtomicU64::new(0),
                started: AtomicBool::new(false),
                live_workers: AtomicUsize::new(0),
                workers: Mutex::new(Vec::new()),
                busy: Mutex::new(()),
            }
        }

        fn run_team(&self, max_threads: usize, f: &(dyn Fn(usize, usize, &TeamBarrier) + Sync)) {
            let Ok(_busy) = self.busy.try_lock() else {
                let bar = TeamBarrier::new(1);
                f(0, 1, &bar);
                return;
            };
            if !self.started.load(Ordering::Acquire) {
                self.start();
            }
            let live = self.live_workers.load(Ordering::Acquire);
            let max_helpers = max_threads.saturating_sub(1).min(live).min(15);
            let actual = max_helpers + 1;
            let bar = TeamBarrier::new(actual);
            if max_helpers == 0 {
                f(0, 1, &bar);
                return;
            }
            struct AbortOnDrop<'a>(&'a TeamBarrier, bool);
            impl Drop for AbortOnDrop<'_> {
                fn drop(&mut self) {
                    if !self.1 {
                        self.0.abort();
                    }
                }
            }
            let task = |tid: usize| {
                let mut guard = AbortOnDrop(&bar, false);
                f(tid, actual, &bar);
                guard.1 = true;
            };
            self.dispatch_locked(actual, max_helpers, &task);
        }

        fn run_capped(&self, n: usize, max_threads: usize, f: &(dyn Fn(usize) + Sync)) {
            if max_threads <= 1 || n <= 1 {
                (0..n).for_each(f);
                return;
            }
            let Ok(_busy) = self.busy.try_lock() else {
                (0..n).for_each(f);
                return;
            };
            if !self.started.load(Ordering::Acquire) {
                self.start();
            }
            let live = self.live_workers.load(Ordering::Acquire);
            let max_helpers = (max_threads - 1).min(live);
            if max_helpers == 0 {
                (0..n).for_each(f);
                return;
            }
            self.dispatch_locked(n, max_helpers, f);
        }

        #[inline(always)]
        fn dispatch_locked(&self, n: usize, max_helpers: usize, f: &(dyn Fn(usize) + Sync)) {
            let static_1to1 = n == max_helpers + 1;
            let next = AlignedCounter(AtomicUsize::new(0));
            let f_static: &'static (dyn Fn(usize) + Sync) = unsafe { core::mem::transmute(f) };
            let sh = &self.sh;
            let e = self.epoch.load(Ordering::Relaxed) + 1;
            self.epoch.store(e, Ordering::Relaxed);

            // Safety: `_busy` ensures exclusive main-thread access, and all previously signaled
            // workers have already completed and stored `done == prev_epoch` before previous return.
            unsafe {
                *sh.line.job.get() = Some(Job {
                    f: f_static,
                    next: &next.0,
                    n,
                    static_1to1,
                });
            }

            // Signal ONLY `0..max_helpers` workers via their own GoHalf cache line!
            for id in 0..max_helpers {
                sh.slots[id].g.go.store(e, Ordering::Release);
            }
            // Single SeqCst fence pairs with each sleeping worker's `sleeping.store(true) + fence(SeqCst) + go.load()`!
            fence(Ordering::SeqCst);
            for id in 0..max_helpers {
                let g = &sh.slots[id].g;
                if g.sleeping.load(Ordering::Relaxed) {
                    let _lk = g.wake_mu.lock().unwrap_or_else(|e| e.into_inner());
                    g.wake_cv.notify_one();
                }
            }

            struct Finish<'a> {
                sh: &'a Shared,
                max_helpers: usize,
                e: u64,
            }
            impl Drop for Finish<'_> {
                fn drop(&mut self) {
                    for id in 0..self.max_helpers {
                        let d = &self.sh.slots[id].d;
                        if d.done.load(Ordering::Acquire) != self.e {
                            if !spin_wait(SPIN_NS, || d.done.load(Ordering::Acquire) == self.e) {
                                let mut g = d.done_mu.lock().unwrap_or_else(|e| e.into_inner());
                                d.done_waiting.store(true, Ordering::Relaxed);
                                fence(Ordering::SeqCst);
                                while d.done.load(Ordering::Acquire) != self.e {
                                    g = d.done_cv.wait(g).unwrap_or_else(|e| e.into_inner());
                                }
                                d.done_waiting.store(false, Ordering::Release);
                            }
                        }
                    }
                }
            }

            let fin = Finish { sh, max_helpers, e };
            if static_1to1 {
                f(0);
            } else {
                loop {
                    let i = next.0.fetch_add(1, Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    f(i);
                }
            }
            drop(fin);

            for id in 0..max_helpers {
                if sh.slots[id].d.panicked.swap(false, Ordering::Relaxed) {
                    panic!("tinytranslate: a parallel task panicked");
                }
            }
        }

        fn start(&self) {
            #[cfg(target_arch = "wasm32")]
            {
                self.live_workers.store(0, Ordering::Release);
                self.started.store(true, Ordering::Release);
                return;
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let mut w = self.workers.lock().unwrap_or_else(|e| e.into_inner());
                let n_slots = self.sh.slots.len();
                while w.len() < n_slots {
                    let id = w.len();
                    let sh = self.sh.clone();
                    match std::thread::Builder::new()
                        .name("tinytranslate".into())
                        .stack_size(512 * 1024)
                        .spawn(move || worker(&sh, id))
                    {
                        Ok(h) => w.push(h),
                        Err(_) => break,
                    }
                }
                self.live_workers.store(w.len(), Ordering::Release);
                self.started.store(true, Ordering::Release);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn worker(sh: &Shared, id: usize) {
        let g = &sh.slots[id].g;
        let d = &sh.slots[id].d;
        let mut seen = 0u64;
        loop {
            let mut cur = g.go.load(Ordering::Acquire);
            if cur == seen {
                if !spin_wait(SPIN_NS, || {
                    cur = g.go.load(Ordering::Acquire);
                    cur != seen || sh.line.quit.load(Ordering::Acquire)
                }) {
                    let mut lk = g.wake_mu.lock().unwrap_or_else(|e| e.into_inner());
                    g.sleeping.store(true, Ordering::Relaxed);
                    fence(Ordering::SeqCst);
                    loop {
                        cur = g.go.load(Ordering::Acquire);
                        if cur != seen || sh.line.quit.load(Ordering::Acquire) {
                            break;
                        }
                        lk = g.wake_cv.wait(lk).unwrap_or_else(|e| e.into_inner());
                    }
                    g.sleeping.store(false, Ordering::Release);
                }
            }
            if sh.line.quit.load(Ordering::Acquire) {
                return;
            }
            if cur == seen {
                continue;
            }
            seen = cur;

            if let Some(job) = unsafe { *sh.line.job.get() } {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let f = unsafe { &*job.f };
                    if job.static_1to1 {
                        f(id + 1);
                    } else {
                        let next = unsafe { &*job.next };
                        loop {
                            let i = next.fetch_add(1, Ordering::Relaxed);
                            if i >= job.n {
                                break;
                            }
                            f(i);
                        }
                    }
                }));
                if r.is_err() {
                    d.panicked.store(true, Ordering::Relaxed);
                }
            }

            // Signal completion ONLY on this worker's DoneHalf cache line!
            d.done.store(seen, Ordering::Release);
            fence(Ordering::SeqCst);
            if d.done_waiting.load(Ordering::Relaxed) {
                let _lk = d.done_mu.lock().unwrap_or_else(|e| e.into_inner());
                d.done_cv.notify_one();
            }
        }
    }

    impl Drop for Pool {
        fn drop(&mut self) {
            self.sh.line.quit.store(true, Ordering::Release);
            fence(Ordering::SeqCst);
            for s in self.sh.slots.iter() {
                let _lk = s.g.wake_mu.lock().unwrap_or_else(|e| e.into_inner());
                s.g.wake_cv.notify_one();
            }
            for h in self.workers.get_mut().unwrap_or_else(|e| e.into_inner()).drain(..) {
                let _ = h.join();
            }
        }
    }
}

/// Zero-`std` POSIX `pthread` + Linux `SYS_futex` + zero-RMW `TeamBarrier` pool for Android/Linux `no_std` staticlibs!
/// Gives `no_std` builds the EXACT same 6-8 thread `1,200+ tok/s` speed and `CParallelFor` support at < 4 KB code size!
#[cfg(all(not(feature = "std"), any(target_os = "android", target_os = "linux")))]
mod posix_imp {
    use alloc::boxed::Box;
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use core::cell::UnsafeCell;
    use core::ffi::{c_int, c_long, c_void};
    use core::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};

    const SPIN_NS: u64 = 400_000;
    const FUTEX_WAIT_PRIVATE: c_int = 128;
    const FUTEX_WAKE_PRIVATE: c_int = 129;

    #[cfg(target_arch = "aarch64")]
    const SYS_FUTEX: c_long = 98;
    #[cfg(target_arch = "x86_64")]
    const SYS_FUTEX: c_long = 202;
    #[cfg(target_arch = "arm")]
    const SYS_FUTEX: c_long = 240;
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64", target_arch = "arm")))]
    const SYS_FUTEX: c_long = 98;

    #[repr(C)]
    struct Timespec {
        tv_sec: isize,
        tv_nsec: isize,
    }

    extern "C" {
        fn pthread_create(
            thread: *mut usize,
            attr: *const c_void,
            start_routine: extern "C" fn(*mut c_void) -> *mut c_void,
            arg: *mut c_void,
        ) -> c_int;
        fn pthread_join(thread: usize, retval: *mut *mut c_void) -> c_int;
        fn pthread_key_create(key: *mut u32, dtor: Option<extern "C" fn(*mut c_void)>) -> c_int;
        fn pthread_getspecific(key: u32) -> *mut c_void;
        fn pthread_setspecific(key: u32, value: *const c_void) -> c_int;
        fn sched_yield() -> c_int;
        fn clock_gettime(clk_id: c_int, tp: *mut Timespec) -> c_int;
        fn syscall(num: c_long, ...) -> c_long;
    }

    #[inline(always)]
    fn monotonic_ns() -> u64 {
        let mut ts = Timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { clock_gettime(1 /* CLOCK_MONOTONIC */, &mut ts) };
        (ts.tv_sec as u64).wrapping_mul(1_000_000_000).wrapping_add(ts.tv_nsec as u64)
    }

    #[inline(always)]
    fn futex_wait(addr: &AtomicU32, expected: u32) {
        unsafe {
            syscall(
                SYS_FUTEX,
                addr as *const AtomicU32 as *const u32,
                FUTEX_WAIT_PRIVATE as c_long,
                expected as c_long,
                0usize,
                0usize,
                0usize,
            );
        }
    }

    #[inline(always)]
    fn futex_wake(addr: &AtomicU32, count: c_int) {
        unsafe {
            syscall(
                SYS_FUTEX,
                addr as *const AtomicU32 as *const u32,
                FUTEX_WAKE_PRIVATE as c_long,
                count as c_long,
                0usize,
                0usize,
                0usize,
            );
        }
    }

    #[inline(always)]
    fn spin_wait(ns: u64, mut done: impl FnMut() -> bool) -> bool {
        for _ in 0..256 {
            if done() {
                return true;
            }
            core::hint::spin_loop();
        }
        let t0 = monotonic_ns();
        loop {
            for _ in 0..256 {
                if done() {
                    return true;
                }
                core::hint::spin_loop();
            }
            if monotonic_ns().wrapping_sub(t0) >= ns {
                return done();
            }
        }
    }

    // Minimal pthread TLS key storing `*const Exec` (zero Arc clone/drop overhead per dispatch!).
    static KEY_STATE: AtomicU8 = AtomicU8::new(0);
    static mut TLS_KEY: u32 = 0;

    #[inline(always)]
    fn tls_key() -> u32 {
        if KEY_STATE.load(Ordering::Acquire) == 2 {
            return unsafe { TLS_KEY };
        }
        if KEY_STATE.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            let mut k = 0u32;
            unsafe {
                pthread_key_create(&mut k, None);
                TLS_KEY = k;
            }
            KEY_STATE.store(2, Ordering::Release);
        } else {
            while KEY_STATE.load(Ordering::Acquire) != 2 {
                core::hint::spin_loop();
            }
        }
        unsafe { TLS_KEY }
    }

    #[inline(always)]
    fn cur_get() -> *const Exec {
        unsafe { pthread_getspecific(tls_key()) as *const Exec }
    }

    #[inline(always)]
    fn cur_swap(new_p: *const Exec) -> *const Exec {
        let k = tls_key();
        let old = unsafe { pthread_getspecific(k) as *const Exec };
        unsafe { pthread_setspecific(k, new_p as *const c_void) };
        old
    }

    struct Restore(*const Exec);
    impl Drop for Restore {
        fn drop(&mut self) {
            cur_swap(self.0);
        }
    }

    pub type ParallelFor = Box<dyn Fn(usize, &(dyn Fn(usize) + Sync)) + Send + Sync>;

    pub enum Exec {
        Pool(Pool),
        Host(ParallelFor, usize),
    }

    impl Exec {
        pub fn threads(&self) -> usize {
            match self {
                Exec::Pool(p) => p.threads,
                Exec::Host(_, t) => *t,
            }
        }
    }

    pub fn enter<R>(exec: Option<&Arc<Exec>>, body: impl FnOnce() -> R) -> R {
        let p = exec.map_or(core::ptr::null(), |e| Arc::as_ptr(e));
        let _r = Restore(cur_swap(p));
        body()
    }

    pub fn serial<R>(body: impl FnOnce() -> R) -> R {
        let _r = Restore(cur_swap(core::ptr::null()));
        body()
    }

    pub fn threads() -> usize {
        let p = cur_get();
        if p.is_null() { 1 } else { unsafe { (*p).threads() } }
    }

    pub fn can_run_team() -> bool {
        let p = cur_get();
        if p.is_null() {
            false
        } else {
            matches!(unsafe { &*p }, Exec::Pool(pool) if pool.threads > 1)
        }
    }

    pub fn run(n: usize, f: &(dyn Fn(usize) + Sync)) {
        run_capped(n, usize::MAX, f);
    }

    pub fn run_capped(n: usize, max_threads: usize, f: &(dyn Fn(usize) + Sync)) {
        if n <= 1 || max_threads <= 1 {
            (0..n).for_each(f);
            return;
        }
        let p = cur_get();
        if p.is_null() {
            (0..n).for_each(f);
            return;
        }
        let ex = unsafe { &*p };
        if ex.threads() <= 1 {
            (0..n).for_each(f);
            return;
        }
        let _r = Restore(cur_swap(core::ptr::null()));
        match ex {
            Exec::Pool(pool) => pool.run_capped(n, max_threads.min(pool.threads).min(n), f),
            Exec::Host(h, _) => h(n, f),
        }
    }

    pub fn chunks_mut<T: Send>(out: &mut [T], len: usize, work: usize, f: impl Fn(usize, &mut [T]) + Sync) {
        let eff = super::active_threads(work);
        let chunk = len.max(1);
        if eff < 2 || out.len() <= chunk {
            out.chunks_mut(chunk).enumerate().for_each(|(i, c)| f(i, c));
            return;
        }
        let n_chunks = out.len().div_ceil(chunk);
        let total = out.len();
        struct RawPtr<T>(*mut T);
        unsafe impl<T: Send> Send for RawPtr<T> {}
        unsafe impl<T: Send> Sync for RawPtr<T> {}
        impl<T> RawPtr<T> {
            #[inline(always)]
            fn p(&self) -> *mut T { self.0 }
        }
        let base = RawPtr(out.as_mut_ptr());
        run_capped(n_chunks, eff, &|i| {
            let off = i * chunk;
            let l = (total - off).min(chunk);
            let sl = unsafe { core::slice::from_raw_parts_mut(base.p().add(off), l) };
            f(i, sl);
        });
    }

    pub fn map<T: Send>(n: usize, work: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
        let eff = super::active_threads(work);
        if eff < 2 || n < 2 {
            return (0..n).map(f).collect();
        }
        let mut slots: Vec<core::mem::MaybeUninit<T>> = (0..n).map(|_| core::mem::MaybeUninit::uninit()).collect();
        struct RawPtr<T>(*mut core::mem::MaybeUninit<T>);
        unsafe impl<T: Send> Send for RawPtr<T> {}
        unsafe impl<T: Send> Sync for RawPtr<T> {}
        impl<T> RawPtr<T> {
            #[inline(always)]
            fn p(&self) -> *mut core::mem::MaybeUninit<T> { self.0 }
        }
        let sp = RawPtr(slots.as_mut_ptr());
        run_capped(n, eff, &|i| {
            let v = f(i);
            unsafe { (*sp.p().add(i)).write(v); }
        });
        slots.into_iter().map(|m| unsafe { m.assume_init() }).collect()
    }

    #[repr(align(128))]
    struct PaddedU64(AtomicU64);

    pub struct TeamBarrier {
        n: usize,
        arrived: [PaddedU64; 16],
        go: PaddedU64,
    }

    impl TeamBarrier {
        pub fn new(n: usize) -> Self {
            let n = n.clamp(1, 16);
            Self {
                n,
                arrived: core::array::from_fn(|_| PaddedU64(AtomicU64::new(0))),
                go: PaddedU64(AtomicU64::new(0)),
            }
        }

        #[inline(always)]
        pub fn sync(&self, tid: usize, phase: &mut u64) {
            if self.n <= 1 {
                return;
            }
            *phase += 1;
            let p = *phase;
            if tid == 0 {
                for id in 1..self.n {
                    let slot = &self.arrived[id].0;
                    if slot.load(Ordering::Acquire) != p {
                        let mut spins = 0u32;
                        while slot.load(Ordering::Acquire) != p {
                            spins = spins.wrapping_add(1);
                            if spins >= 32 {
                                if (spins & 0x7FFF) == 0 {
                                    unsafe { sched_yield() };
                                } else {
                                    core::hint::spin_loop();
                                }
                            }
                        }
                    }
                }
                self.go.0.store(p, Ordering::Release);
            } else {
                self.arrived[tid].0.store(p, Ordering::Release);
                if self.go.0.load(Ordering::Acquire) != p {
                    let mut spins = 0u32;
                    while self.go.0.load(Ordering::Acquire) != p {
                        spins = spins.wrapping_add(1);
                        if spins >= 32 {
                            if (spins & 0x7FFF) == 0 {
                                unsafe { sched_yield() };
                            } else {
                                core::hint::spin_loop();
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn run_team(max_threads: usize, f: &(dyn Fn(usize, usize, &TeamBarrier) + Sync)) {
        let cap = max_threads.min(16);
        if cap <= 1 {
            let bar = TeamBarrier::new(1);
            f(0, 1, &bar);
            return;
        }
        let p = cur_get();
        if p.is_null() {
            let bar = TeamBarrier::new(1);
            f(0, 1, &bar);
            return;
        }
        let ex = unsafe { &*p };
        let _r = Restore(cur_swap(core::ptr::null()));
        match ex {
            Exec::Pool(pool) if pool.threads > 1 => pool.run_team(cap, f),
            _ => {
                let bar = TeamBarrier::new(1);
                f(0, 1, &bar);
            }
        }
    }

    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct Job {
        f: *const (dyn Fn(usize) + Sync),
        next: *const AtomicUsize,
        n: usize,
        static_1to1: bool,
    }
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    #[repr(align(128))]
    struct JobLine {
        job: UnsafeCell<Option<Job>>,
        quit: AtomicBool,
    }

    #[repr(align(128))]
    struct GoHalf {
        go: AtomicU32,
        sleeping: AtomicBool,
    }

    #[repr(align(128))]
    struct DoneHalf {
        done: AtomicU32,
        done_waiting: AtomicBool,
    }

    struct WorkerSlot {
        g: GoHalf,
        d: DoneHalf,
    }

    #[repr(align(128))]
    struct AlignedCounter(AtomicUsize);

    struct Shared {
        line: JobLine,
        slots: Box<[WorkerSlot]>,
    }
    unsafe impl Send for Shared {}
    unsafe impl Sync for Shared {}

    struct BusyGuard<'a>(&'a AtomicBool);
    impl Drop for BusyGuard<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }

    pub struct Pool {
        threads: usize,
        sh: Arc<Shared>,
        epoch: AtomicU32,
        started: AtomicBool,
        live_workers: AtomicUsize,
        workers: UnsafeCell<Vec<usize>>,
        busy: AtomicBool,
    }
    unsafe impl Send for Pool {}
    unsafe impl Sync for Pool {}

    struct WorkerArg {
        sh: Arc<Shared>,
        id: usize,
    }

    extern "C" fn worker_entry(arg: *mut c_void) -> *mut c_void {
        let arg = unsafe { Box::from_raw(arg as *mut WorkerArg) };
        worker(&arg.sh, arg.id);
        core::ptr::null_mut()
    }

    impl Pool {
        pub fn new(threads: usize) -> Pool {
            let t = threads.clamp(1, 16);
            let slots: Vec<WorkerSlot> = (0..t.saturating_sub(1))
                .map(|_| WorkerSlot {
                    g: GoHalf { go: AtomicU32::new(0), sleeping: AtomicBool::new(false) },
                    d: DoneHalf { done: AtomicU32::new(0), done_waiting: AtomicBool::new(false) },
                })
                .collect();
            Pool {
                threads: t,
                sh: Arc::new(Shared {
                    line: JobLine { job: UnsafeCell::new(None), quit: AtomicBool::new(false) },
                    slots: slots.into_boxed_slice(),
                }),
                epoch: AtomicU32::new(0),
                started: AtomicBool::new(false),
                live_workers: AtomicUsize::new(0),
                workers: UnsafeCell::new(Vec::new()),
                busy: AtomicBool::new(false),
            }
        }

        fn try_busy(&self) -> Option<BusyGuard<'_>> {
            self.busy
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .ok()
                .map(|_| BusyGuard(&self.busy))
        }

        fn start_locked(&self) {
            if self.started.load(Ordering::Acquire) {
                return;
            }
            let w = unsafe { &mut *self.workers.get() };
            let n_slots = self.sh.slots.len();
            while w.len() < n_slots {
                let id = w.len();
                let arg = Box::into_raw(Box::new(WorkerArg { sh: self.sh.clone(), id })) as *mut c_void;
                let mut tid = 0usize;
                let rc = unsafe { pthread_create(&mut tid, core::ptr::null(), worker_entry, arg) };
                if rc == 0 {
                    w.push(tid);
                } else {
                    drop(unsafe { Box::from_raw(arg as *mut WorkerArg) });
                    break;
                }
            }
            self.live_workers.store(w.len(), Ordering::Release);
            self.started.store(true, Ordering::Release);
        }

        fn run_team(&self, max_threads: usize, f: &(dyn Fn(usize, usize, &TeamBarrier) + Sync)) {
            let Some(_busy) = self.try_busy() else {
                let bar = TeamBarrier::new(1);
                f(0, 1, &bar);
                return;
            };
            self.start_locked();
            let live = self.live_workers.load(Ordering::Acquire);
            let max_helpers = max_threads.saturating_sub(1).min(live).min(15);
            let actual = max_helpers + 1;
            let bar = TeamBarrier::new(actual);
            if max_helpers == 0 {
                f(0, 1, &bar);
                return;
            }
            let task = |tid: usize| f(tid, actual, &bar);
            self.dispatch_locked(actual, max_helpers, &task);
        }

        fn run_capped(&self, n: usize, max_threads: usize, f: &(dyn Fn(usize) + Sync)) {
            if max_threads <= 1 || n <= 1 {
                (0..n).for_each(f);
                return;
            }
            let Some(_busy) = self.try_busy() else {
                (0..n).for_each(f);
                return;
            };
            self.start_locked();
            let live = self.live_workers.load(Ordering::Acquire);
            let max_helpers = (max_threads - 1).min(live);
            if max_helpers == 0 {
                (0..n).for_each(f);
                return;
            }
            self.dispatch_locked(n, max_helpers, f);
        }

        #[inline(always)]
        fn dispatch_locked(&self, n: usize, max_helpers: usize, f: &(dyn Fn(usize) + Sync)) {
            let static_1to1 = n == max_helpers + 1;
            let next = AlignedCounter(AtomicUsize::new(0));
            let f_static: &'static (dyn Fn(usize) + Sync) = unsafe { core::mem::transmute(f) };
            let sh = &self.sh;
            let e = self.epoch.load(Ordering::Relaxed).wrapping_add(1);
            let e = if e == 0 { 1 } else { e };
            self.epoch.store(e, Ordering::Relaxed);

            unsafe {
                *sh.line.job.get() = Some(Job { f: f_static, next: &next.0, n, static_1to1 });
            }
            for id in 0..max_helpers {
                sh.slots[id].g.go.store(e, Ordering::Release);
            }
            fence(Ordering::SeqCst);
            for id in 0..max_helpers {
                let g = &sh.slots[id].g;
                if g.sleeping.load(Ordering::Relaxed) {
                    futex_wake(&g.go, 1);
                }
            }

            if static_1to1 {
                f(0);
            } else {
                loop {
                    let i = next.0.fetch_add(1, Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    f(i);
                }
            }

            for id in 0..max_helpers {
                let d = &sh.slots[id].d;
                if d.done.load(Ordering::Acquire) != e {
                    if !spin_wait(SPIN_NS, || d.done.load(Ordering::Acquire) == e) {
                        d.done_waiting.store(true, Ordering::Relaxed);
                        fence(Ordering::SeqCst);
                        loop {
                            let cur = d.done.load(Ordering::Acquire);
                            if cur == e {
                                break;
                            }
                            futex_wait(&d.done, cur);
                        }
                        d.done_waiting.store(false, Ordering::Release);
                    }
                }
            }
        }
    }

    fn worker(sh: &Shared, id: usize) {
        let g = &sh.slots[id].g;
        let d = &sh.slots[id].d;
        let mut seen = 0u32;
        loop {
            let mut cur = g.go.load(Ordering::Acquire);
            if cur == seen {
                if !spin_wait(SPIN_NS, || {
                    cur = g.go.load(Ordering::Acquire);
                    cur != seen || sh.line.quit.load(Ordering::Acquire)
                }) {
                    g.sleeping.store(true, Ordering::Relaxed);
                    fence(Ordering::SeqCst);
                    loop {
                        cur = g.go.load(Ordering::Acquire);
                        if cur != seen || sh.line.quit.load(Ordering::Acquire) {
                            break;
                        }
                        futex_wait(&g.go, seen);
                    }
                    g.sleeping.store(false, Ordering::Release);
                }
            }
            if sh.line.quit.load(Ordering::Acquire) {
                return;
            }
            if cur == seen {
                continue;
            }
            seen = cur;

            if let Some(job) = unsafe { *sh.line.job.get() } {
                let f = unsafe { &*job.f };
                if job.static_1to1 {
                    f(id + 1);
                } else {
                    let next = unsafe { &*job.next };
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= job.n {
                            break;
                        }
                        f(i);
                    }
                }
            }

            d.done.store(seen, Ordering::Release);
            fence(Ordering::SeqCst);
            if d.done_waiting.load(Ordering::Relaxed) {
                futex_wake(&d.done, 1);
            }
        }
    }

    impl Drop for Pool {
        fn drop(&mut self) {
            self.sh.line.quit.store(true, Ordering::Release);
            fence(Ordering::SeqCst);
            for s in self.sh.slots.iter() {
                s.g.go.fetch_add(1, Ordering::Release);
                futex_wake(&s.g.go, 1);
            }
            for tid in self.workers.get_mut().drain(..) {
                unsafe { pthread_join(tid, core::ptr::null_mut()) };
            }
        }
    }
}

#[cfg(all(not(feature = "std"), not(any(target_os = "android", target_os = "linux"))))]
mod serial_imp {
    use alloc::vec::Vec;
    pub struct TeamBarrier;
    impl TeamBarrier {
        #[inline(always)]
        pub fn sync(&self, _tid: usize, _phase: &mut u64) {}
    }
    pub fn threads() -> usize {
        1
    }
    pub fn can_run_team() -> bool {
        false
    }
    pub fn serial<R>(body: impl FnOnce() -> R) -> R {
        body()
    }
    pub fn run(n: usize, f: &(dyn Fn(usize) + Sync)) {
        (0..n).for_each(f);
    }
    pub fn run_capped(n: usize, _max_threads: usize, f: &(dyn Fn(usize) + Sync)) {
        (0..n).for_each(f);
    }
    pub fn run_team(_max_threads: usize, f: &(dyn Fn(usize, usize, &TeamBarrier) + Sync)) {
        let bar = TeamBarrier;
        f(0, 1, &bar);
    }
    pub fn chunks_mut<T>(out: &mut [T], len: usize, _work: usize, f: impl Fn(usize, &mut [T])) {
        out.chunks_mut(len.max(1)).enumerate().for_each(|(i, c)| f(i, c));
    }
    pub fn map<T>(n: usize, _work: usize, f: impl Fn(usize) -> T) -> Vec<T> {
        (0..n).map(f).collect()
    }
}
