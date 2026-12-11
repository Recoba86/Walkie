// SPDX-License-Identifier: GPL-3.0-or-later
//
// Process memory (working set / RSS) and physical core count across platforms.

#[cfg(windows)]
mod imp {
    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
    }

    #[link(name = "psapi")]
    unsafe extern "system" {
        fn GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    unsafe extern "system" {
        fn GetLogicalProcessorInformationEx(
            relationship: u32,
            buffer: *mut u8,
            len: *mut u32,
        ) -> i32;
    }

    pub fn working_set_bytes() -> u64 {
        let mut c: ProcessMemoryCounters = unsafe { std::mem::zeroed() };
        c.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
        let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
        if ok == 0 { 0 } else { c.working_set_size as u64 }
    }

    pub fn peak_working_set_bytes() -> u64 {
        let mut c: ProcessMemoryCounters = unsafe { std::mem::zeroed() };
        c.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
        let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
        if ok == 0 { 0 } else { c.peak_working_set_size as u64 }
    }

    pub fn physical_cores() -> usize {
        const RELATION_PROCESSOR_CORE: u32 = 0;
        let mut len = 0u32;
        unsafe {
            GetLogicalProcessorInformationEx(
                RELATION_PROCESSOR_CORE,
                std::ptr::null_mut(),
                &mut len,
            );
        }
        if len == 0 {
            return 0;
        }
        // 8-byte aligned storage for SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX structs.
        let words = (len as usize).div_ceil(std::mem::size_of::<u64>());
        let mut buf = vec![0u64; words];
        let mut capacity = (buf.len() * std::mem::size_of::<u64>()) as u32;
        let ok = unsafe {
            GetLogicalProcessorInformationEx(
                RELATION_PROCESSOR_CORE,
                buf.as_mut_ptr() as *mut u8,
                &mut capacity,
            )
        };
        if ok == 0 {
            return 0;
        }
        let used = (capacity as usize).min(buf.len() * std::mem::size_of::<u64>());
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, used) };
        let mut off = 0usize;
        let mut n = 0usize;
        while off + 8 <= bytes.len() {
            let size =
                u32::from_le_bytes([bytes[off + 4], bytes[off + 5], bytes[off + 6], bytes[off + 7]])
                    as usize;
            if size == 0 {
                break;
            }
            n += 1;
            let Some(next) = off.checked_add(size) else {
                break;
            };
            off = next;
        }
        n
    }
}

#[cfg(target_os = "macos")]
mod imp {
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const core::ffi::c_char,
            oldp: *mut core::ffi::c_void,
            oldlenp: *mut usize,
            newp: *mut core::ffi::c_void,
            newlen: usize,
        ) -> core::ffi::c_int;
    }

    pub fn working_set_bytes() -> u64 {
        peak_working_set_bytes()
    }

    pub fn peak_working_set_bytes() -> u64 {
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        // On macOS, `ru_maxrss` is reported directly in bytes.
        let ok = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
        if ok == 0 && usage.ru_maxrss > 0 { usage.ru_maxrss as u64 } else { 0 }
    }

    pub fn physical_cores() -> usize {
        let mut cores: i32 = 0;
        let mut len = std::mem::size_of::<i32>();
        let ok = unsafe {
            sysctlbyname(
                c"hw.physicalcpu".as_ptr(),
                (&mut cores) as *mut i32 as *mut core::ffi::c_void,
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if ok == 0 && cores > 0 {
            cores as usize
        } else {
            std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    pub fn working_set_bytes() -> u64 {
        0
    }

    pub fn peak_working_set_bytes() -> u64 {
        0
    }

    pub fn physical_cores() -> usize {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
    }
}

pub fn working_set_bytes() -> u64 {
    imp::working_set_bytes()
}

pub fn peak_working_set_bytes() -> u64 {
    imp::peak_working_set_bytes()
}

/// Physical cores (preferring physical over logical cores on hybrid CPUs).
pub fn physical_cores() -> usize {
    imp::physical_cores()
}
