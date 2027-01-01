//! Lightweight built-in Browser Task Manager process metrics collector.
//! Zero extra crates: on Windows calls kernel32.dll directly (Toolhelp32 + K32GetProcessMemoryInfo + GetProcessTimes).

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ProcessMetric {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    pub role: String,
    pub memory_bytes: u64,
    pub cpu_percent: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskManagerSnapshot {
    pub total_memory_bytes: u64,
    pub total_cpu_percent: f32,
    pub process_count: usize,
    pub processes: Vec<ProcessMetric>,
}

#[cfg(target_os = "windows")]
mod imp {
    use super::{ProcessMetric, TaskManagerSnapshot};
    use std::collections::{HashMap, HashSet};
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_VM_READ: u32 = 0x0010;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    impl FileTime {
        fn to_u64(self) -> u64 {
            ((self.high as u64) << 32) | (self.low as u64)
        }
    }

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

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

    extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> isize;
        fn Process32FirstW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> isize;
        fn GetProcessTimes(
            h_process: isize,
            lp_creation_time: *mut FileTime,
            lp_exit_time: *mut FileTime,
            lp_kernel_time: *mut FileTime,
            lp_user_time: *mut FileTime,
        ) -> i32;
        fn K32GetProcessMemoryInfo(
            h_process: isize,
            ppsmem_counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    struct PrevCpuState {
        last_at: Instant,
        times: HashMap<u32, u64>,
    }

    static PREV_CPU: OnceLock<Mutex<PrevCpuState>> = OnceLock::new();

    fn utf16_cstr_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    pub fn collect_snapshot() -> TaskManagerSnapshot {
        let self_pid = unsafe { GetCurrentProcessId() };
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE || snap == 0 {
            return TaskManagerSnapshot {
                total_memory_bytes: 0,
                total_cpu_percent: 0.0,
                process_count: 0,
                processes: Vec::new(),
            };
        }

        let mut raw: Vec<(u32, u32, String)> = Vec::new();
        let mut entry: ProcessEntry32W = unsafe { std::mem::zeroed() };
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        unsafe {
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    raw.push((
                        entry.th32_process_id,
                        entry.th32_parent_process_id,
                        utf16_cstr_to_string(&entry.sz_exe_file),
                    ));
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }

        // Gather the full Aurora process tree (current PID + descendants).
        let mut tree: HashSet<u32> = HashSet::new();
        tree.insert(self_pid);
        loop {
            let mut added = false;
            for &(pid, ppid, _) in &raw {
                if !tree.contains(&pid) && tree.contains(&ppid) {
                    tree.insert(pid);
                    added = true;
                }
            }
            if !added {
                break;
            }
        }

        let now = Instant::now();
        let num_cpus = std::thread::available_parallelism()
            .map(|n| n.get() as f32)
            .unwrap_or(1.0)
            .max(1.0);
        let state_mutex = PREV_CPU.get_or_init(|| {
            Mutex::new(PrevCpuState {
                last_at: now,
                times: HashMap::new(),
            })
        });
        let mut prev = state_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let dt_100ns = now
            .duration_since(prev.last_at)
            .as_secs_f64()
            .max(0.05)
            * 10_000_000.0;
        let mut next_times: HashMap<u32, u64> = HashMap::new();

        let mut processes = Vec::new();
        let mut total_mem = 0u64;
        let mut total_cpu = 0.0f32;

        for (pid, ppid, name) in raw {
            if !tree.contains(&pid) {
                continue;
            }
            let mut mem_bytes = 0u64;
            let mut cpu_pct = 0.0f32;
            let handle = unsafe {
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid);
                if h == 0 {
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
                } else {
                    h
                }
            };
            if handle != 0 {
                unsafe {
                    let mut pmc: ProcessMemoryCounters = std::mem::zeroed();
                    pmc.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
                    if K32GetProcessMemoryInfo(handle, &mut pmc, pmc.cb) != 0 {
                        mem_bytes = pmc.working_set_size as u64;
                    }
                    let mut c = FileTime { low: 0, high: 0 };
                    let mut e = FileTime { low: 0, high: 0 };
                    let mut k = FileTime { low: 0, high: 0 };
                    let mut u = FileTime { low: 0, high: 0 };
                    if GetProcessTimes(handle, &mut c, &mut e, &mut k, &mut u) != 0 {
                        let total_t = k.to_u64().saturating_add(u.to_u64());
                        next_times.insert(pid, total_t);
                        if let Some(&old_t) = prev.times.get(&pid) {
                            let delta = total_t.saturating_sub(old_t) as f64;
                            cpu_pct = ((delta / dt_100ns) * 100.0 / (num_cpus as f64))
                                .clamp(0.0, 100.0) as f32;
                        }
                    }
                    CloseHandle(handle);
                }
            }
            let role = if pid == self_pid {
                "Browser (Main)".to_string()
            } else {
                let lower = name.to_ascii_lowercase();
                if lower.contains("crash") {
                    "Crash Reporter".to_string()
                } else if mem_bytes > 120 * 1024 * 1024 {
                    "Renderer / GPU".to_string()
                } else {
                    "Utility / Subprocess".to_string()
                }
            };
            total_mem = total_mem.saturating_add(mem_bytes);
            total_cpu += cpu_pct;
            processes.push(ProcessMetric {
                pid,
                parent_pid: ppid,
                name,
                role,
                memory_bytes: mem_bytes,
                cpu_percent: (cpu_pct * 10.0).round() / 10.0,
            });
        }

        prev.last_at = now;
        prev.times = next_times;

        processes.sort_by(|a, b| b.memory_bytes.cmp(&a.memory_bytes));
        TaskManagerSnapshot {
            total_memory_bytes: total_mem,
            total_cpu_percent: (total_cpu * 10.0).round() / 10.0,
            process_count: processes.len(),
            processes,
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::TaskManagerSnapshot;

    pub fn collect_snapshot() -> TaskManagerSnapshot {
        TaskManagerSnapshot {
            total_memory_bytes: 0,
            total_cpu_percent: 0.0,
            process_count: 1,
            processes: Vec::new(),
        }
    }
}

pub fn collect_snapshot() -> TaskManagerSnapshot {
    imp::collect_snapshot()
}
