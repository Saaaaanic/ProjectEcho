use super::*;
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::System::ProcessStatus::*;
#[derive(Default)]
pub(super) struct Metrics {
    previous: Option<CpuSample>,
    gpu: std::sync::OnceLock<Option<gpu_memory::Query>>,
}
#[derive(Clone, Copy)]
struct CpuSample {
    total: u64,
    idle: u64,
    process: u64,
    encoder: Option<u32>,
}
impl CpuSample {
    fn usage(self, prev: Self) -> (Option<f64>, Option<f64>) {
        let total = self.total.saturating_sub(prev.total);
        if total == 0 {
            return (None, None);
        }
        let percent = |ticks: u64| 100. * ticks.min(total) as f64 / total as f64;
        let busy = total.saturating_sub(self.idle.saturating_sub(prev.idle));
        let recorder = (self.encoder == prev.encoder)
            .then(|| percent(self.process.saturating_sub(prev.process)));
        (recorder, Some(percent(busy)))
    }
}
fn ticks(t: FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}
impl Metrics {
    pub fn sample(&mut self, rec: Option<&Recorder>, root: &Path) -> Value {
        unsafe {
            let mut ram = 0;
            let mut private = 0;
            let mut resident = 0;
            let mut process = 0;
            let mut memory_ok = true;
            let mut times_ok = true;
            for h in
                std::iter::once(GetCurrentProcess()).chain(rec.map(|r| r.process().as_raw_handle()))
            {
                let mut info = PROCESS_MEMORY_COUNTERS_EX2::default();
                // Windows selects the extended counters from the supplied buffer size.
                memory_ok &=
                    GetProcessMemoryInfo(h, (&raw mut info).cast(), size_of_val(&info) as _) != 0;
                ram += info.WorkingSetSize;
                private += info.PrivateUsage;
                resident += info.PrivateWorkingSetSize;
                let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
                times_ok &= GetProcessTimes(h, &mut start, &mut end, &mut kernel, &mut user) != 0;
                process += ticks(kernel) + ticks(user);
            }
            let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
            times_ok &= GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0;
            let current = times_ok.then_some(CpuSample {
                total: ticks(kernel) + ticks(user),
                idle: ticks(idle),
                process,
                encoder: rec.map(|r| r.process().id()),
            });
            let (cpu, system_cpu) = current
                .zip(self.previous)
                .map(|(now, last)| now.usage(last))
                .unwrap_or_default();
            self.previous = current;
            let mut sys = PERFORMANCE_INFORMATION::default();
            let valid = GetPerformanceInfo(&mut sys, size_of_val(&sys) as _) != 0;
            let bytes = |pages: usize| valid.then_some(pages * sys.PageSize);
            let mut free = 0;
            let available = root.ancestors().find_map(|dir| {
                (windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                    wide(&dir.to_string_lossy()).as_ptr(),
                    &mut free,
                    null_mut(),
                    null_mut(),
                ) != 0)
                    .then_some(free)
            });
            let gpu = self
                .gpu
                .get_or_init(gpu_memory::Query::open)
                .as_ref()
                .and_then(|q| q.sample(rec.map(|r| r.process().id())));
            json!({
                "vram":gpu.map(|m|m[0]),"sharedGpu":gpu.map(|m|m[1]),"resident":memory_ok.then_some(resident),
                "repeats":rec.filter(|r|r.native).map(|r|r.repeats.load(Relaxed)),
                "cpu":cpu,"systemCpu":system_cpu,
                "memory":memory_ok.then_some(ram),"private":memory_ok.then_some(private),
                "ramUsed":bytes(sys.PhysicalTotal.saturating_sub(sys.PhysicalAvailable)),
                "ramTotal":bytes(sys.PhysicalTotal),
                "commitUsed":bytes(sys.CommitTotal),"commitLimit":bytes(sys.CommitLimit),
                "free":available,"replay":rec.map_or(0,Recorder::replay_bytes)
            })
        }
    }
}

#[test]
fn cpu_uses_intervals_and_handles_capture_restarts() {
    let prev = CpuSample {
        total: 500,
        idle: 300,
        process: 10,
        encoder: Some(1),
    };
    let now = CpuSample {
        total: 700,
        idle: 450,
        process: 14,
        ..prev
    };
    assert_eq!(now.usage(prev), (Some(2.), Some(25.)));
    assert_eq!(prev.usage(prev), (None, None));
    assert_eq!(
        CpuSample {
            encoder: None,
            ..now
        }
        .usage(prev),
        (None, Some(25.))
    );
}
#[test]
fn windows_memory_counters_report_bytes() {
    let sample = Metrics::default().sample(None, &std::env::current_dir().unwrap());
    println!("{sample}");
    for (used, total) in [("ramUsed", "ramTotal"), ("commitUsed", "commitLimit")] {
        let value = sample[used].as_u64().unwrap();
        assert!(value > 1024 * 1024 && value <= sample[total].as_u64().unwrap());
    }
    for key in ["memory", "private"] {
        assert!(sample[key].as_u64().unwrap() > 0);
    }
    assert_eq!(sample["replay"], 0);
}
