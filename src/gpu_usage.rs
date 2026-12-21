/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Windows GPU Engine performance counters. Group by adapter and engine,
//! sum the browser processes on each engine, and report the busiest one.

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Engine {
    luid: (u32, u32),
    physical_adapter: u32,
    index: u32,
}

fn instance(name: &str) -> Option<(u32, Engine)> {
    let mut parts = name.splitn(9, '_');
    if parts.next()? != "pid" {
        return None;
    }
    let pid = parts.next()?.parse().ok()?;
    if parts.next()? != "luid" {
        return None;
    }
    let hex = |s: &str| u32::from_str_radix(s.strip_prefix("0x")?, 16).ok();
    let luid = (hex(parts.next()?)?, hex(parts.next()?)?);
    if parts.next()? != "phys" {
        return None;
    }
    let physical_adapter = parts.next()?.parse().ok()?;
    if parts.next()? != "eng" {
        return None;
    }
    // The final field also includes the engine type and, optionally, #N.
    let (index, _) = parts.next()?.split_once("_engtype_")?;
    Some((
        pid,
        Engine {
            luid,
            physical_adapter,
            index: index.parse().ok()?,
        },
    ))
}

fn browser_utilization<'a>(
    counters: impl IntoIterator<Item = (&'a str, Option<f64>)>,
    is_browser: impl Fn(u32) -> bool,
) -> Option<f32> {
    let mut valid = false;
    let mut missing_browser_values = false;
    let mut engines = HashMap::<Engine, f64>::new();
    for (name, value) in counters {
        let Some((pid, engine)) = instance(name) else {
            continue;
        };
        let value = value.filter(|v| v.is_finite() && *v >= 0.);
        valid |= value.is_some();
        if is_browser(pid) {
            if let Some(value) = value {
                *engines.entry(engine).or_default() += value;
            } else {
                missing_browser_values = true;
            }
        }
    }
    if let Some(busiest) = engines.into_values().reduce(f64::max) {
        Some(busiest.clamp(0., 100.) as f32)
    } else if valid && !missing_browser_values {
        Some(0.)
    } else {
        None
    }
}

#[cfg(windows)]
pub(crate) use pdh::Sampler;

#[cfg(windows)]
mod pdh {
    use super::browser_utilization;
    use std::{
        ffi::c_void,
        mem::size_of,
        ptr::{null, null_mut},
        slice,
        time::{Duration, Instant},
    };

    const MORE_DATA: u32 = 0x8000_07d2;
    const FMT_DOUBLE: u32 = 0x200;
    const MAX_BUFFER_BYTES: usize = 16 * 1024 * 1024;

    #[repr(C)]
    struct Item {
        name: *const u16,
        status: u32,
        value: f64,
    }

    #[link(name = "pdh")]
    unsafe extern "system" {
        fn PdhOpenQueryW(source: *const u16, data: usize, query: *mut usize) -> u32;
        fn PdhAddEnglishCounterW(
            query: usize,
            path: *const u16,
            data: usize,
            counter: *mut usize,
        ) -> u32;
        fn PdhCollectQueryData(query: usize) -> u32;
        fn PdhGetFormattedCounterArrayW(
            counter: usize,
            format: u32,
            bytes: *mut u32,
            len: *mut u32,
            items: *mut c_void,
        ) -> u32;
        fn PdhCloseQuery(query: usize) -> u32;
    }

    // PDH handles are opaque and owned by this sampler. Access to the query is
    // serialized; no callbacks or thread-local handles are involved.
    struct Query {
        handle: usize,
        counter: usize,
        primed: bool,
        buffer: Vec<u64>,
    }

    impl Drop for Query {
        fn drop(&mut self) {
            // Also releases the counter owned by the query.
            unsafe {
                PdhCloseQuery(self.handle);
            }
        }
    }

    impl Query {
        fn open(path: &str) -> Option<Self> {
            let mut handle = 0;
            if unsafe { PdhOpenQueryW(null(), 0, &mut handle) } != 0 {
                return None;
            }
            let mut query = Self {
                handle,
                counter: 0,
                primed: false,
                buffer: Vec::new(),
            };
            let path: Vec<_> = path.encode_utf16().chain([0]).collect();
            if unsafe { PdhAddEnglishCounterW(handle, path.as_ptr(), 0, &mut query.counter) } != 0 {
                return None;
            }
            Some(query)
        }

        fn read(&mut self) -> Option<Vec<(String, Option<f64>)>> {
            if unsafe { PdhCollectQueryData(self.handle) } != 0 {
                self.primed = false;
                return None;
            }
            if !std::mem::replace(&mut self.primed, true) {
                return None; // Utilization needs two samples.
            }
            let mut bytes = 0;
            let mut count = 0;
            if unsafe {
                PdhGetFormattedCounterArrayW(
                    self.counter,
                    FMT_DOUBLE,
                    &mut bytes,
                    &mut count,
                    null_mut(),
                )
            } != MORE_DATA
            {
                return None;
            }
            let needed = bytes as usize;
            if needed == 0 || needed > MAX_BUFFER_BYTES {
                return None;
            }
            self.buffer.resize(needed.div_ceil(size_of::<u64>()), 0);
            let base = self.buffer.as_mut_ptr();
            let capacity = self.buffer.len() * size_of::<u64>();
            if unsafe {
                PdhGetFormattedCounterArrayW(
                    self.counter,
                    FMT_DOUBLE,
                    &mut bytes,
                    &mut count,
                    base.cast(),
                )
            } != 0
                || bytes as usize > capacity
                || count as usize > bytes as usize / size_of::<Item>()
            {
                return None;
            }

            // The API stores the item array and its NUL-terminated UTF-16
            // names in our aligned buffer. Bound name reads to that buffer.
            let items = unsafe { slice::from_raw_parts(base.cast::<Item>(), count as usize) };
            Some(
                items
                    .iter()
                    .filter_map(|item| {
                        let offset = item.name.addr().checked_sub(base.addr())?;
                        if offset < size_of_val(items)
                            || offset % 2 != 0
                            || offset >= bytes as usize
                        {
                            return None;
                        }
                        let name = unsafe {
                            slice::from_raw_parts(
                                base.cast::<u8>().add(offset).cast::<u16>(),
                                (bytes as usize - offset) / 2,
                            )
                        };
                        let end = name.iter().position(|&unit| unit == 0)?;
                        // PDH_CSTATUS_VALID_DATA and PDH_CSTATUS_NEW_DATA.
                        let value = (item.status <= 1).then_some(item.value);
                        Some((String::from_utf16(&name[..end]).ok()?, value))
                    })
                    .collect(),
            )
        }
    }

    #[derive(Default)]
    struct Counter {
        query: Option<Query>,
        attempted: Option<Instant>,
    }

    impl Counter {
        fn read(&mut self, path: &str) -> Option<Vec<(String, Option<f64>)>> {
            if self.query.is_none()
                && self
                    .attempted
                    .is_none_or(|last| last.elapsed() >= Duration::from_secs(30))
            {
                self.attempted = Some(Instant::now());
                self.query = Query::open(path);
            }
            self.query.as_mut()?.read()
        }
    }

    #[derive(Default)]
    pub(crate) struct Sampler {
        utilization: Counter,
        #[cfg(any(debug_assertions, feature = "diagnostic"))]
        dedicated_memory: Counter,
    }

    impl Sampler {
        pub(crate) fn sample(&mut self, is_browser: impl Fn(u32) -> bool) -> Option<f32> {
            let readings = self
                .utilization
                .read(r"\GPU Engine(*)\Utilization Percentage")?;
            browser_utilization(
                readings.iter().map(|(name, value)| (name.as_str(), *value)),
                is_browser,
            )
        }

        #[cfg(any(debug_assertions, feature = "diagnostic"))]
        pub(crate) fn dedicated_memory(&mut self, is_browser: impl Fn(u32) -> bool) -> Option<u64> {
            let readings = self
                .dedicated_memory
                .read(r"\GPU Process Memory(*)\Dedicated Usage")?;
            let mut saw_valid = false;
            let mut bytes = 0u64;
            for (name, value) in readings {
                let Some(pid) = name
                    .strip_prefix("pid_")
                    .and_then(|instance| instance.split_once('_'))
                    .and_then(|(pid, _)| pid.parse().ok())
                else {
                    continue;
                };
                let value = value.filter(|value| value.is_finite() && *value >= 0.);
                saw_valid |= value.is_some();
                if is_browser(pid) {
                    bytes = bytes.saturating_add(value? as u64);
                }
            }
            saw_valid.then_some(bytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_browser_processes_per_engine_and_picks_the_busiest() {
        let counters = [
            ("pid_4_luid_0x0_0x101_phys_0_eng_0_engtype_3D", Some(12.)),
            ("pid_5_luid_0x0_0x101_phys_0_eng_0_engtype_3D#1", Some(5.)),
            ("pid_4_luid_0x0_0x101_phys_0_eng_1_engtype_Copy", Some(9.)),
            ("pid_2_luid_0x0_0x101_phys_0_eng_0_engtype_3D", Some(80.)),
            ("pid_4_luid_0x0_0x102_phys_0_eng_0_engtype_3D", Some(14.)),
        ];
        assert_eq!(
            browser_utilization(counters, |pid| matches!(pid, 4 | 5)),
            Some(17.)
        );
        assert_eq!(browser_utilization(counters, |_| false), Some(0.));
    }

    #[test]
    fn distinguishes_unavailable_counters_from_zero() {
        let counters = [
            ("pid_4_luid_0x0_0x1_phys_0_eng_0_engtype_3D", None),
            ("pid_5_luid_0x0_0x1_phys_0_eng_0_engtype_3D", Some(9.)),
        ];
        assert_eq!(browser_utilization(counters, |pid| pid == 4), None);
        assert_eq!(browser_utilization([], |_| true), None);
        assert_eq!(
            browser_utilization([("not_a_gpu_engine", Some(90.))], |_| true),
            None
        );
    }
}
