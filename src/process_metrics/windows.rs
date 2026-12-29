use super::GpuMetrics;
use std::mem::MaybeUninit;
use std::ptr::null_mut;
use std::time::Duration;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Performance::*;
use windows_sys::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    PROCESS_MEMORY_COUNTERS_EX2,
};
use windows_sys::Win32::System::Threading::{
    ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetCurrentProcess, GetProcessTimes,
};

pub(super) fn logical_cpu_count() -> Option<u32> {
    // SAFETY: no pointers; the special group requests the count for the entire machine.
    let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
    (count > 0).then_some(count)
}

pub(super) fn process_cpu_time() -> Option<Duration> {
    let (mut created, mut exited, mut kernel, mut user) =
        <(FILETIME, FILETIME, FILETIME, FILETIME)>::default();
    // SAFETY: the current process pseudo-handle is valid and all outputs are writable FILETIMEs.
    if unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    } == 0
    {
        return None;
    }
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Some(Duration::from_nanos((ticks(kernel) + ticks(user)) * 100))
}

pub(super) fn resident_bytes() -> Option<u64> {
    // Prefer PrivateWorkingSetSize (matches Task Manager's Memory column,
    // excluding shared OS DLLs). Supported on Windows 10 22H2+ / Windows 11.
    let ex2_size = size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
    let mut ex2 = PROCESS_MEMORY_COUNTERS_EX2 {
        cb: ex2_size,
        ..Default::default()
    };
    // SAFETY: the pseudo-handle is valid and `ex2` is laid out with `cb` set to its exact size.
    // GetProcessMemoryInfo accepts PROCESS_MEMORY_COUNTERS_EX2* cast to PROCESS_MEMORY_COUNTERS*.
    if unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut ex2 as *mut PROCESS_MEMORY_COUNTERS_EX2).cast(),
            ex2_size,
        )
    } != 0
    {
        return Some(ex2.PrivateWorkingSetSize as u64);
    }

    // Fallback on older Windows 10 builds: private committed bytes.
    let ex_size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let mut ex = PROCESS_MEMORY_COUNTERS_EX {
        cb: ex_size,
        ..Default::default()
    };
    // SAFETY: the pseudo-handle is valid and `ex` is laid out with `cb` set to its exact size.
    if unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut ex as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            ex_size,
        )
    } != 0
    {
        return Some(ex.PrivateUsage as u64);
    }

    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mut memory = PROCESS_MEMORY_COUNTERS {
        cb: size,
        ..Default::default()
    };
    // SAFETY: the pseudo-handle is valid and memory has exactly the specified size.
    (unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut memory, size) } != 0)
        .then_some(memory.WorkingSetSize as u64)
}

type CounterItem = PDH_FMT_COUNTERVALUE_ITEM_W;
// Defined in the Windows SDK's pdh.h but not exported by windows-sys.
const PDH_FMT_NOSCALE: PDH_FMT = 0x0000_1000;

pub(super) struct GpuQuery {
    query: PDH_HQUERY,
    engine: PDH_HCOUNTER,
    dedicated: PDH_HCOUNTER,
    shared: PDH_HCOUNTER,
    pid_prefix: Vec<u16>,
    buffer: Vec<MaybeUninit<CounterItem>>,
}

// SAFETY: an owned PDH query and its counters are not thread-affine. The only
// access is through this owner, never concurrently. Buffer pointers are used
// within one synchronous sample and are not retained between samples.
unsafe impl Send for GpuQuery {}

impl GpuQuery {
    pub(super) fn open() -> Option<Self> {
        let mut query = null_mut();
        // SAFETY: null source selects local real-time counters; query is a writable out parameter.
        if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 {
            return None;
        }
        let mut gpu = Self {
            query,
            engine: null_mut(),
            dedicated: null_mut(),
            shared: null_mut(),
            pid_prefix: format!("pid_{}_", std::process::id())
                .encode_utf16()
                .collect(),
            buffer: Vec::new(),
        };
        gpu.engine = gpu.add(r"\GPU Engine(*)\Utilization Percentage");
        gpu.dedicated = gpu.add(r"\GPU Process Memory(*)\Dedicated Usage");
        gpu.shared = gpu.add(r"\GPU Process Memory(*)\Shared Usage");
        (!gpu.engine.is_null() || !gpu.dedicated.is_null() || !gpu.shared.is_null()).then_some(gpu)
    }

    fn add(&self, path: &str) -> PDH_HCOUNTER {
        let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let mut counter = null_mut();
        // SAFETY: the query is open and the path is null-terminated. A single
        // wildcard counter is used with GetFormattedCounterArray, not expanded
        // into fixed instances (engines can come and go while the pane is open).
        if unsafe { PdhAddEnglishCounterW(self.query, path.as_ptr(), 0, &mut counter) } != 0 {
            return null_mut();
        }
        counter
    }

    pub(super) fn sample(&mut self, warming_up: bool) -> GpuMetrics {
        // SAFETY: self owns the open query and serializes all access.
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return GpuMetrics::default();
        }
        GpuMetrics {
            engine_percent: (!warming_up).then(|| self.engine_percent()).flatten(),
            dedicated_bytes: self.memory_bytes(self.dedicated),
            shared_bytes: self.memory_bytes(self.shared),
        }
    }

    fn engine_percent(&mut self) -> Option<f64> {
        self.reduce(self.engine, PDH_FMT_DOUBLE, |peak: f64, value| {
            // SAFETY: PdhGetFormattedCounterArrayW was called with PDH_FMT_DOUBLE.
            let percent = unsafe { value.Anonymous.doubleValue };
            (percent.is_finite() && percent >= 0.0).then(|| peak.max(percent))
        })
    }

    fn memory_bytes(&mut self, counter: PDH_HCOUNTER) -> Option<u64> {
        self.reduce(counter, PDH_FMT_LARGE, |total: u64, value| {
            // SAFETY: PdhGetFormattedCounterArrayW was called with PDH_FMT_LARGE.
            total.checked_add(u64::try_from(unsafe { value.Anonymous.largeValue }).ok()?)
        })
    }

    fn reduce<T: Default>(
        &mut self,
        counter: PDH_HCOUNTER,
        format: u32,
        mut combine: impl FnMut(T, &PDH_FMT_COUNTERVALUE) -> Option<T>,
    ) -> Option<T> {
        let items = counter_items(counter, format, &mut self.buffer)?;
        let mut total = None;
        for item in items {
            // SAFETY: on success PDH supplies null-terminated instance names in
            // the live buffer. The prefix has no null, so matching stops before
            // reading past any terminator, including shorter names.
            if !item.szName.is_null()
                && self
                    .pid_prefix
                    .iter()
                    .enumerate()
                    .all(|(i, ch)| unsafe { *item.szName.add(i) } == *ch)
            {
                if !matches!(
                    item.FmtValue.CStatus,
                    PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
                ) {
                    return None;
                }
                total = Some(combine(total.unwrap_or_default(), &item.FmtValue)?);
            }
        }
        total
    }
}

impl Drop for GpuQuery {
    fn drop(&mut self) {
        // SAFETY: the query was opened successfully and this is its sole owner.
        // Closing it also releases all the counters added to it.
        unsafe { PdhCloseQuery(self.query) };
    }
}

fn counter_items(
    counter: PDH_HCOUNTER,
    format: u32,
    buffer: &mut Vec<MaybeUninit<CounterItem>>,
) -> Option<&[CounterItem]> {
    if counter.is_null() {
        return None;
    }
    let mut size = u32::try_from(buffer.len() * size_of::<CounterItem>()).ok()?;
    let mut count = 0;
    let read = |size: &mut u32, count: &mut u32, items| {
        // SAFETY: the counter is live; callers supply either null with size
        // zero or aligned storage with at least `size` bytes. PDH owns the layout.
        unsafe {
            PdhGetFormattedCounterArrayW(counter, format | PDH_FMT_NOSCALE, size, count, items)
        }
    };
    let mut status = read(
        &mut size,
        &mut count,
        if buffer.is_empty() {
            null_mut()
        } else {
            buffer.as_mut_ptr().cast()
        },
    );
    if status == PDH_MORE_DATA {
        if !buffer.is_empty() {
            // A nonzero undersized read does not guarantee a valid required size.
            size = 0;
            if read(&mut size, &mut count, null_mut()) != PDH_MORE_DATA {
                return None;
            }
        }
        buffer.resize_with(
            (size as usize).div_ceil(size_of::<CounterItem>()),
            MaybeUninit::uninit,
        );
        status = read(&mut size, &mut count, buffer.as_mut_ptr().cast());
    }
    if status != 0 || count as usize > buffer.len() {
        return None;
    }
    // SAFETY: success initializes `count` items in this aligned buffer. Names
    // point into the same buffer, which is borrowed for the entire iteration.
    Some(unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast(), count as usize) })
}
