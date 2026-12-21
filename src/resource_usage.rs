/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Samples the FastBrowser process tree. Call on a background worker, about
//! once a second. CPU is a percentage of total machine capacity. Memory is
//! the sum of process working sets (shared pages can be counted twice).

#[derive(Clone, Copy, Debug)]
pub(crate) struct Usage {
    pub(crate) cpu_percent: Option<f32>,
    pub(crate) gpu_percent: Option<f32>,
    #[cfg(all(windows, any(debug_assertions, feature = "diagnostic")))]
    pub(crate) dedicated_gpu_bytes: Option<u64>,
    pub(crate) working_set_bytes: u64,
    pub(crate) total_physical_bytes: Option<u64>,
    pub(crate) process_count: usize,
    /// A process disappeared during the sample or access was denied.
    pub(crate) incomplete: bool,
}

#[cfg(any(windows, test))]
fn cpu_percent(ticks: u64, elapsed: std::time::Duration, processors: u32) -> Option<f32> {
    let capacity = elapsed.as_secs_f64() * f64::from(processors) * 10_000_000.;
    (capacity > 0.).then(|| (100. * ticks as f64 / capacity).clamp(0., 100.) as f32)
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug)]
struct CpuCounter {
    created: u64,
    ticks: u64,
}

#[cfg(any(windows, test))]
fn delta(
    current: CpuCounter,
    previous: Option<CpuCounter>,
    previous_wall: u64,
    current_wall: u64,
) -> u64 {
    if let Some(old) = previous.filter(|old| old.created == current.created) {
        return current.ticks.saturating_sub(old.ticks);
    }
    if (previous_wall..=current_wall).contains(&current.created) {
        // This PID (or its new generation) started within the interval.
        return current.ticks;
    }
    // No baseline for a process that already existed. Do not count lifetime CPU.
    0
}

#[cfg(not(windows))]
#[derive(Default)]
pub(crate) struct Sampler;

#[cfg(not(windows))]
impl Sampler {
    pub(crate) fn sample(&mut self) -> Option<Usage> {
        None
    }
}

#[cfg(windows)]
pub(crate) use windows::{Sampler, watch_browser_exit, working_set_for_pid};

#[cfg(windows)]
mod windows {
    use super::{CpuCounter, Usage, cpu_percent, delta};
    use std::{
        collections::{HashMap, VecDeque},
        ffi::c_void,
        mem::{size_of, zeroed},
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
        time::Instant,
    };

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const ERROR_NO_MORE_FILES: u32 = 18;
    const ALL_PROCESSOR_GROUPS: u16 = 0xffff;

    #[repr(C)]
    struct ProcessEntry32W {
        size: u32,
        usage_count: u32,
        pid: u32,
        heap_id: usize,
        module_id: u32,
        thread_count: u32,
        parent_pid: u32,
        priority_base: i32,
        flags: u32,
        exe_file: [u16; 260],
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime(u32, u32);

    impl FileTime {
        fn ticks(self) -> u64 {
            (u64::from(self.1) << 32) | u64::from(self.0)
        }
    }

    #[repr(C)]
    struct ProcessMemoryCounters {
        size: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quota_peak_paged_pool: usize,
        quota_paged_pool: usize,
        quota_peak_non_paged_pool: usize,
        quota_non_paged_pool: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[repr(C)]
    struct MemoryStatusEx {
        length: u32,
        memory_load: u32,
        total_phys: u64,
        avail_phys: u64,
        total_page_file: u64,
        avail_page_file: u64,
        total_virtual: u64,
        avail_virtual: u64,
        avail_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> RawHandle;
        fn Process32FirstW(snapshot: RawHandle, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snapshot: RawHandle, entry: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(access: u32, inherit: i32, process_id: u32) -> RawHandle;
        fn WaitForSingleObject(handle: RawHandle, millis: u32) -> u32;
        fn GetExitCodeProcess(handle: RawHandle, exit_code: *mut u32) -> i32;
        fn GetLastError() -> u32;
        fn GetProcessTimes(
            process: RawHandle,
            created: *mut FileTime,
            exited: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn GetSystemTimePreciseAsFileTime(time: *mut FileTime);
        fn GetActiveProcessorCount(group: u16) -> u32;
        fn GlobalMemoryStatusEx(status: *mut MemoryStatusEx) -> i32;
        fn K32GetProcessMemoryInfo(process: RawHandle, info: *mut c_void, size: u32) -> i32;
    }

    fn open_process(pid: u32, access: u32) -> Option<OwnedHandle> {
        // SAFETY: OpenProcess returns an owned handle or null; no pointers are passed.
        let handle = unsafe { OpenProcess(access, 0, pid) };
        if handle.is_null() {
            return None;
        }
        Some(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    // Call only after the process is known to have exited, so code 259 is
    // not confused with the value Windows uses for a still-running process.
    fn record_process_exit(pid: u32, role: &'static str, handle: &OwnedHandle) {
        let mut code = 0;
        // SAFETY: the process handle is live and the output points to a u32.
        if unsafe { GetExitCodeProcess(handle.as_raw_handle(), &mut code) } != 0 {
            crate::diagnostics::record(
                "process_exit_observed",
                format_args!("target={role} target_pid={pid} code=0x{code:08X}"),
            );
        } else {
            crate::diagnostics::record(
                "process_exit_observed",
                format_args!("target={role} target_pid={pid} code=unavailable"),
            );
        }
    }

    /// Only called in a Servo content process. A driver crash or a fast GPUI
    /// shutdown can leave IPC workers blocked after the browser has exited.
    /// Wait on the original parent handle so PID reuse cannot prolong the wait.
    pub(crate) fn watch_browser_exit() {
        const SYNCHRONIZE: u32 = 0x0010_0000;
        let me = std::process::id();
        let Some(parent_pid) = snapshot_children().and_then(|tree| {
            tree.into_iter()
                .find_map(|(pid, children)| children.contains(&me).then_some(pid))
        }) else {
            return;
        };
        let Some(parent) =
            open_process(parent_pid, SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION)
                .or_else(|| open_process(parent_pid, SYNCHRONIZE))
        else {
            return;
        };
        let _ = std::thread::Builder::new()
            .name("browser-lifetime".into())
            .spawn(move || {
                // SAFETY: the owned process handle stays live until the wait completes.
                if unsafe { WaitForSingleObject(parent.as_raw_handle(), u32::MAX) } == 0 {
                    record_process_exit(parent_pid, "browser", &parent);
                    crate::diagnostics::record(
                        "content_exit",
                        format_args!("reason=browser_exited code=0x00000000"),
                    );
                    std::process::exit(0);
                }
            });
    }

    fn query_times(process: &OwnedHandle) -> Option<(CpuCounter, bool)> {
        let mut created = FileTime::default();
        let mut exited = FileTime::default();
        let mut kernel = FileTime::default();
        let mut user = FileTime::default();
        // SAFETY: Each out parameter points to a distinct, live FILETIME.
        let ok = unsafe {
            GetProcessTimes(
                process.as_raw_handle(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        };
        (ok != 0).then(|| {
            (
                CpuCounter {
                    created: created.ticks(),
                    ticks: kernel.ticks().saturating_add(user.ticks()),
                },
                exited.ticks() != 0,
            )
        })
    }

    fn query_working_set(process: &OwnedHandle) -> Option<u64> {
        // SAFETY: The data structures in this module contain only integers.
        let mut counters: ProcessMemoryCounters = unsafe { zeroed() };
        counters.size = size_of::<ProcessMemoryCounters>() as u32;
        let ok = unsafe {
            K32GetProcessMemoryInfo(
                process.as_raw_handle(),
                (&mut counters as *mut ProcessMemoryCounters).cast(),
                counters.size,
            )
        };
        (ok != 0).then_some(counters.working_set as u64)
    }

    pub(crate) fn working_set_for_pid(pid: u32) -> Option<u64> {
        let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        query_working_set(&process)
    }

    fn total_physical_memory() -> Option<u64> {
        let mut status: MemoryStatusEx = unsafe { zeroed() };
        status.length = size_of::<MemoryStatusEx>() as u32;
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        (ok != 0 && status.total_phys != 0).then_some(status.total_phys)
    }

    fn snapshot_children() -> Option<HashMap<u32, Vec<u32>>> {
        let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if raw.is_null() || raw as isize == -1 {
            return None;
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut entry: ProcessEntry32W = unsafe { zeroed() };
        entry.size = size_of::<ProcessEntry32W>() as u32;
        if unsafe { Process32FirstW(handle.as_raw_handle(), &mut entry) } == 0 {
            return None;
        }
        let mut children = HashMap::<u32, Vec<u32>>::new();
        loop {
            if entry.pid != 0 && entry.pid != entry.parent_pid {
                children
                    .entry(entry.parent_pid)
                    .or_default()
                    .push(entry.pid);
            }
            if unsafe { Process32NextW(handle.as_raw_handle(), &mut entry) } == 0 {
                return (unsafe { GetLastError() } == ERROR_NO_MORE_FILES).then_some(children);
            }
        }
    }

    struct Process {
        handle: OwnedHandle,
        cpu: CpuCounter,
        working_set: Option<u64>,
    }

    fn read_process(pid: u32) -> Option<Process> {
        let handle = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        let (cpu, exited) = query_times(&handle)?;
        if exited {
            return None;
        }
        let working_set = query_working_set(&handle);
        Some(Process {
            handle,
            cpu,
            working_set,
        })
    }

    struct Snapshot {
        timestamp: Instant,
        wall: u64,
        processes: HashMap<u32, Process>,
    }

    #[derive(Default)]
    pub(crate) struct Sampler {
        previous: Option<Snapshot>,
        gpu: crate::gpu_usage::Sampler,
    }

    impl Sampler {
        pub(crate) fn sample(&mut self) -> Option<Usage> {
            let root_pid = std::process::id();
            let children = snapshot_children()?;
            let root = read_process(root_pid)?;
            let root_memory = root.working_set?;
            let mut processes = HashMap::from([(root_pid, root)]);
            let mut queue = VecDeque::from([root_pid]);

            // Keep already verified descendants even if their parent exited.
            // An opened process handle cannot silently change to a reused PID.
            if let Some(old) = &self.previous {
                for (&pid, process) in &old.processes {
                    if pid != root_pid
                        && let Some((old_cpu, false)) = query_times(&process.handle)
                        && let Some(live) = read_process(pid)
                        && live.cpu.created == old_cpu.created
                    {
                        processes.insert(pid, live);
                        queue.push_back(pid);
                    }
                }
            }

            let mut incomplete = false;
            let mut working_set_bytes = root_memory;
            while let Some(parent_pid) = queue.pop_front() {
                let parent_created = processes[&parent_pid].cpu.created;
                for &pid in children.get(&parent_pid).into_iter().flatten() {
                    if processes.contains_key(&pid) {
                        continue;
                    }
                    match read_process(pid) {
                        Some(process) if process.cpu.created >= parent_created => {
                            processes.insert(pid, process);
                            queue.push_back(pid);
                        }
                        // A child older than this generation of its parent PID
                        // is not a descendant of the sampled process.
                        Some(_) => {}
                        None => incomplete = true,
                    }
                }
            }
            for (&pid, process) in &processes {
                if pid != root_pid {
                    match process.working_set {
                        Some(memory) => {
                            working_set_bytes = working_set_bytes.saturating_add(memory)
                        }
                        None => incomplete = true,
                    }
                }
            }

            let timestamp = Instant::now();
            let mut wall = FileTime::default();
            unsafe { GetSystemTimePreciseAsFileTime(&mut wall) };
            let wall = wall.ticks();
            let cpu_usage = self.previous.as_ref().and_then(|old| {
                let mut ticks = 0u64;
                for (&pid, process) in &processes {
                    ticks = ticks.saturating_add(delta(
                        process.cpu,
                        old.processes.get(&pid).map(|p| p.cpu),
                        old.wall,
                        wall,
                    ));
                }
                // An exited child may have accrued CPU since its last sample.
                // The prior handle still identifies that exact process.
                for (&pid, process) in &old.processes {
                    if processes
                        .get(&pid)
                        .is_some_and(|p| p.cpu.created == process.cpu.created)
                    {
                        continue;
                    }
                    if let Some((last, true)) = query_times(&process.handle) {
                        if pid != root_pid {
                            record_process_exit(pid, "descendant", &process.handle);
                        }
                        ticks = ticks.saturating_add(last.ticks.saturating_sub(process.cpu.ticks));
                    } else {
                        incomplete = true;
                    }
                }
                cpu_percent(
                    ticks,
                    timestamp.saturating_duration_since(old.timestamp),
                    unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) },
                )
            });

            let process_count = processes.len();
            let gpu_percent = self.gpu.sample(|pid| processes.contains_key(&pid));
            #[cfg(any(debug_assertions, feature = "diagnostic"))]
            let dedicated_gpu_bytes = self
                .gpu
                .dedicated_memory(|pid| processes.contains_key(&pid));
            self.previous = Some(Snapshot {
                timestamp,
                wall,
                processes,
            });
            Some(Usage {
                cpu_percent: cpu_usage,
                gpu_percent,
                #[cfg(any(debug_assertions, feature = "diagnostic"))]
                dedicated_gpu_bytes,
                working_set_bytes,
                total_physical_bytes: total_physical_memory(),
                process_count,
                incomplete,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn cpu_reports_fraction_of_entire_machine() {
        assert_eq!(
            cpu_percent(10_000_000, Duration::from_secs(1), 8),
            Some(12.5)
        );
        assert_eq!(
            cpu_percent(40_000_000, Duration::from_secs(2), 4),
            Some(50.)
        );
        assert_eq!(
            cpu_percent(20_000_000, Duration::from_secs(1), 1),
            Some(100.)
        );
        assert_eq!(cpu_percent(0, Duration::ZERO, 8), None);
        assert_eq!(cpu_percent(10_000, Duration::from_secs(1), 0), None);
    }

    #[test]
    fn cpu_deltas_never_treat_reused_pids_as_the_same_process() {
        let old = CpuCounter {
            created: 35,
            ticks: 1000,
        };
        assert_eq!(
            delta(
                CpuCounter {
                    created: 35,
                    ticks: 1100
                },
                Some(old),
                200,
                500
            ),
            100
        );
        assert_eq!(
            delta(
                CpuCounter {
                    created: 35,
                    ticks: 900
                },
                Some(old),
                200,
                500
            ),
            0
        );
        assert_eq!(
            delta(
                CpuCounter {
                    created: 300,
                    ticks: 30
                },
                Some(old),
                200,
                500
            ),
            30
        );
        assert_eq!(
            delta(
                CpuCounter {
                    created: 100,
                    ticks: 30
                },
                None,
                200,
                500
            ),
            0
        );
        assert_eq!(
            delta(
                CpuCounter {
                    created: 300,
                    ticks: 30
                },
                None,
                500,
                200
            ),
            0
        );
    }
}
