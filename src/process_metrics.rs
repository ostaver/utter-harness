//! On-demand counters for this process only (no child processes or provider data).

use std::time::{Duration, Instant};

#[cfg(windows)]
mod windows;

#[derive(Default, PartialEq)]
pub(crate) struct ProcessMetrics {
    pub cpu_percent: Option<f64>,
    pub resident_bytes: Option<u64>,
    pub gpu: GpuMetrics,
    pub warming_up: bool,
}

#[derive(Default, PartialEq)]
pub(crate) struct GpuMetrics {
    pub engine_percent: Option<f64>,
    pub dedicated_bytes: Option<u64>,
    pub shared_bytes: Option<u64>,
}

pub(crate) struct ProcessSampler {
    cpu: CpuDelta,
    logical_cpus: Option<u32>,
    first: bool,
    #[cfg(windows)]
    gpu: Option<windows::GpuQuery>,
}

impl ProcessSampler {
    pub fn new() -> Self {
        Self {
            cpu: CpuDelta::default(),
            logical_cpus: logical_cpu_count(),
            first: true,
            #[cfg(windows)]
            gpu: windows::GpuQuery::open(),
        }
    }

    pub fn sample(&mut self) -> ProcessMetrics {
        let warming_up = std::mem::replace(&mut self.first, false);
        let cpu_percent = self.cpu.observe(
            process_cpu_time().map(|cpu| (Instant::now(), cpu)),
            self.logical_cpus,
        );
        ProcessMetrics {
            cpu_percent,
            resident_bytes: resident_bytes(),
            #[cfg(windows)]
            gpu: self
                .gpu
                .as_mut()
                .map(|gpu| gpu.sample(warming_up))
                .unwrap_or_default(),
            #[cfg(not(windows))]
            gpu: GpuMetrics::default(),
            warming_up,
        }
    }
}

#[derive(Default)]
struct CpuDelta(Option<(Instant, Duration)>);

impl CpuDelta {
    fn observe(
        &mut self,
        sample: Option<(Instant, Duration)>,
        logical_cpus: Option<u32>,
    ) -> Option<f64> {
        let previous = std::mem::replace(&mut self.0, sample);
        let (at, cpu) = sample?;
        let (previous_at, previous_cpu) = previous?;
        let interval = at.checked_duration_since(previous_at)?.as_secs_f64();
        let cpus = logical_cpus.filter(|&count| count > 0)?;
        let process_seconds = cpu.checked_sub(previous_cpu)?.as_secs_f64();
        (interval > 0.0).then(|| 100.0 * process_seconds / (interval * f64::from(cpus)))
    }
}

#[cfg(windows)]
use windows::{logical_cpu_count, process_cpu_time, resident_bytes};

#[cfg(unix)]
fn logical_cpu_count() -> Option<u32> {
    // SAFETY: sysconf takes no pointers and reports failure as a negative value.
    u32::try_from(unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) }).ok()
}

#[cfg(unix)]
fn process_cpu_time() -> Option<Duration> {
    let mut time = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: `time` points to writable storage of the right layout and is read only on success.
    if unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, time.as_mut_ptr()) } != 0 {
        return None;
    }
    let time = unsafe { time.assume_init() };
    Some(Duration::new(
        time.tv_sec.try_into().ok()?,
        time.tv_nsec.try_into().ok()?,
    ))
}

#[cfg(target_os = "linux")]
fn resident_bytes() -> Option<u64> {
    use std::io::Read as _;

    // Unlike statm, smaps_rollup reports RSS without the kernel's batched accounting.
    // Rss is the second line; read only the head without failing on shorter files.
    let mut head = String::new();
    std::fs::File::open("/proc/self/smaps_rollup")
        .ok()?
        .take(512)
        .read_to_string(&mut head)
        .ok()?;
    let rss = head.lines().find_map(|line| line.strip_prefix("Rss:"))?;
    rss.split_ascii_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?
        .checked_mul(1024)
}

#[cfg(target_os = "macos")]
fn resident_bytes() -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = size_of::<libc::proc_taskinfo>() as i32;
    // SAFETY: PROC_PIDTASKINFO writes a proc_taskinfo; only read a complete result.
    let written = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    (written == size).then(|| unsafe { info.assume_init() }.pti_resident_size)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn resident_bytes() -> Option<u64> {
    None
}

#[cfg(not(any(windows, unix)))]
fn logical_cpu_count() -> Option<u32> {
    None
}

#[cfg(not(any(windows, unix)))]
fn process_cpu_time() -> Option<Duration> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_metrics_cpu_uses_real_interval_and_machine_capacity() {
        let mut delta = CpuDelta::default();
        let at = Instant::now();
        assert_eq!(
            delta.observe(Some((at, Duration::from_secs(10))), Some(8)),
            None
        );
        let later = at + Duration::from_secs(2);
        assert_eq!(
            delta.observe(Some((later, Duration::from_secs(14))), Some(8)),
            Some(25.0)
        );
        assert_eq!(
            delta.observe(
                Some((later + Duration::from_secs(1), Duration::from_secs(14))),
                Some(8)
            ),
            Some(0.0)
        );
    }

    #[test]
    fn process_metrics_cpu_does_not_bridge_missing_or_reset_counters() {
        let mut delta = CpuDelta::default();
        let mut at = Instant::now();
        let mut observe = |time: Option<u64>| {
            at += Duration::from_secs(1);
            delta.observe(
                time.map(|seconds| (at, Duration::from_secs(seconds))),
                Some(4),
            )
        };
        assert_eq!(observe(Some(10)), None);
        assert_eq!(observe(None), None);
        assert_eq!(observe(Some(20)), None);
        assert_eq!(observe(Some(1)), None);
        assert_eq!(observe(Some(2)), Some(25.0));
    }

    #[cfg(windows)]
    #[test]
    fn windows_resident_bytes_reports_private_working_set() {
        let private_ws = resident_bytes().expect("resident_bytes should succeed on Windows");
        assert!(private_ws > 0);
        let size =
            size_of::<windows_sys::Win32::System::ProcessStatus::PROCESS_MEMORY_COUNTERS>() as u32;
        let mut total = windows_sys::Win32::System::ProcessStatus::PROCESS_MEMORY_COUNTERS {
            cb: size,
            ..Default::default()
        };
        let ok = unsafe {
            windows_sys::Win32::System::ProcessStatus::GetProcessMemoryInfo(
                windows_sys::Win32::System::Threading::GetCurrentProcess(),
                &mut total,
                size,
            )
        };
        assert_ne!(ok, 0);
        assert!(
            private_ws <= total.WorkingSetSize as u64,
            "private working set ({private_ws}) should not exceed total working set ({})",
            total.WorkingSetSize
        );
    }
}
