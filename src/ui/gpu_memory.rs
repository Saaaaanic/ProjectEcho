//! Windows counters include every adapter used by either recorder process.
use super::*;
use windows_sys::Win32::System::Performance::*;

pub(super) struct Query {
    handle: PDH_HQUERY,
    counters: [PDH_HCOUNTER; 2],
}
impl Drop for Query {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.handle);
        }
    }
}
impl Query {
    pub fn open() -> Option<Self> {
        unsafe {
            let mut handle = null_mut();
            if PdhOpenQueryW(null(), 0, &mut handle) != 0 {
                return None;
            }
            let mut q = Self {
                handle,
                counters: [null_mut(); 2],
            };
            for (counter, kind) in q.counters.iter_mut().zip(["Dedicated", "Shared"]) {
                let path = wide(&format!(r"\GPU Process Memory(*)\{kind} Usage"));
                if PdhAddEnglishCounterW(handle, path.as_ptr(), 0, counter) != 0 {
                    return None;
                }
            }
            Some(q)
        }
    }
    pub fn sample(&self, worker: Option<u32>) -> Option<[u64; 2]> {
        unsafe {
            if PdhCollectQueryData(self.handle) != 0 {
                return None;
            }
            let mut totals = [0; 2];
            for (counter, total) in self.counters.iter().zip(&mut totals) {
                let (mut bytes, mut count) = (0, 0);
                if PdhGetFormattedCounterArrayW(
                    *counter,
                    PDH_FMT_LARGE,
                    &mut bytes,
                    &mut count,
                    null_mut(),
                ) != PDH_MORE_DATA
                    || bytes > 8 * 1024 * 1024
                {
                    return None;
                }
                // PDH packs both the aligned item array and its UTF-16 names into this buffer.
                let mut data = vec![
                    PDH_FMT_COUNTERVALUE_ITEM_W::default();
                    (bytes as usize)
                        .div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>())
                ];
                if PdhGetFormattedCounterArrayW(
                    *counter,
                    PDH_FMT_LARGE,
                    &mut bytes,
                    &mut count,
                    data.as_mut_ptr(),
                ) != 0
                {
                    return None;
                }
                for item in data.get(..count as usize)? {
                    if item.szName.is_null() || item.FmtValue.CStatus > 1 {
                        continue;
                    }
                    let ptr = windows::core::PCWSTR::from_raw(item.szName);
                    let name = ptr.as_wide();
                    let Some(pid) = parse_pid(name) else { continue };
                    if pid == std::process::id() || Some(pid) == worker {
                        *total += item.FmtValue.Anonymous.largeValue.max(0) as u64;
                    }
                }
            }
            Some(totals)
        }
    }
}
fn parse_pid(s: &[u16]) -> Option<u32> {
    let rest = s.strip_prefix(&[112, 105, 100, 95])?;
    let n = rest.iter().position(|&x| x == 95)?;
    if n == 0 {
        return None;
    }
    rest[..n].iter().try_fold(0u32, |a, &x| {
        let d = x.checked_sub(48)?;
        if d > 9 {
            return None;
        }
        a.checked_mul(10)?.checked_add(u32::from(d))
    })
}
#[test]
fn gpu_pids_are_exact() {
    for (name, pid) in [
        ("pid_42_luid_0x0000", Some(42)),
        ("pid_420_luid_0", Some(420)),
        ("_Total", None),
        ("pid_42949672960_", None),
    ] {
        assert_eq!(parse_pid(&wide(name)), pid);
    }
}
