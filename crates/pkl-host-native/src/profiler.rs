//! Cooperative native CPU profiler matching Apple Pkl 0.33.0 `CpuProfilerImpl` & `PProfOutput`
//! (`#1823`, `#1931`).
//!
//! Zero overhead when disabled (fast-path `AtomicBool` check). When started after evaluator
//! creation, samples active Pkl VM call stacks at the requested millisecond interval and writes
//! a gzip-compressed Google pprof protobuf profile on stop (even if evaluation fails).

use pkl_runtime::profiler::{CpuProfileData, ProfileFrame, encode_pprof_gzip};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Default sample period in milliseconds (`ProfilerOptions.Cpu.DEFAULT`).
pub const DEFAULT_CPU_SAMPLE_PERIOD_MS: i64 = 10;

struct CpuProfilerInner {
    output_path: Option<PathBuf>,
    sample_period_ms: i64,
    start_time_nanos: i64,
    next_sample: Option<Instant>,
    samples: BTreeMap<Vec<ProfileFrame>, i64>,
}

/// Thread-safe cooperative CPU profiler shared between CLI lifecycle guards and [`crate::NativeHost`].
pub struct CpuProfiler {
    active: AtomicBool,
    inner: Mutex<CpuProfilerInner>,
}

impl Default for CpuProfiler {
    fn default() -> Self {
        Self::new_inner()
    }
}

impl CpuProfiler {
    fn new_inner() -> Self {
        Self {
            active: AtomicBool::new(false),
            inner: Mutex::new(CpuProfilerInner {
                output_path: None,
                sample_period_ms: DEFAULT_CPU_SAMPLE_PERIOD_MS,
                start_time_nanos: 0,
                next_sample: None,
                samples: BTreeMap::new(),
            }),
        }
    }

    pub fn new() -> Arc<Self> {
        Arc::new(Self::new_inner())
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    /// Starts collecting samples for `output_path` at `sample_period_ms`.
    /// Must be called after evaluator creation (`#1931`).
    pub fn start(
        self: &Arc<Self>,
        output_path: PathBuf,
        sample_period_ms: i64,
    ) -> Result<CpuProfilerGuard, String> {
        if sample_period_ms <= 0 {
            return Err(format!(
                "An unexpected error has occurred. Would you mind filing a bug report?\n\ncom.oracle.truffle.tools.profiler.ProfilerException: Invalid sample period {sample_period_ms}."
            ));
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let start_time_nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
            .unwrap_or(0);
        inner.output_path = Some(output_path);
        inner.sample_period_ms = sample_period_ms;
        inner.start_time_nanos = start_time_nanos;
        inner.next_sample =
            Instant::now().checked_add(Duration::from_millis(sample_period_ms as u64));
        inner.samples.clear();
        self.active.store(true, Ordering::Release);
        Ok(CpuProfilerGuard {
            profiler: Arc::clone(self),
        })
    }

    /// Records a stack sample if `sample_period_ms` has elapsed since the previous sample.
    #[inline]
    pub fn maybe_sample(&self, collect: impl FnOnce() -> Vec<ProfileFrame>) {
        if !self.is_active() {
            return;
        }
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(next) = inner.next_sample else {
            return;
        };
        if now < next {
            return;
        }
        let period = Duration::from_millis(inner.sample_period_ms.max(1) as u64);
        // `Instant + Duration` panics on overflow (e.g. Windows QPC with a huge period);
        // an unrepresentable next deadline simply means no further samples.
        inner.next_sample = now.checked_add(period);
        let frames = collect();
        if !frames.is_empty() {
            *inner.samples.entry(frames).or_insert(0) += 1;
        }
    }

    /// Stops profiling and writes the gzipped pprof file to disk if profiling was started.
    ///
    /// Mirrors `ProfilerOutput.write()` (`ProfilerOutput.java:31-39`): I/O errors are logged
    /// as a warning to `stderr` and never crash the command.
    pub fn stop_and_write(&self) {
        if !self.active.swap(false, Ordering::AcqRel) {
            return;
        }
        let (output_path, data) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(output_path) = inner.output_path.take() else {
                return;
            };
            inner.next_sample = None;
            let samples = std::mem::take(&mut inner.samples).into_iter().collect();
            let thread_name = std::thread::current().name().unwrap_or("main").to_string();
            (
                output_path,
                CpuProfileData {
                    start_time_nanos: inner.start_time_nanos,
                    sample_period_ms: inner.sample_period_ms,
                    thread_name,
                    samples,
                },
            )
        };

        let write_result = (|| -> io::Result<()> {
            if let Some(parent) = output_path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            let gz = encode_pprof_gzip(&data);
            crate::fs::write_file_nofollow(&output_path, &gz)
        })();

        let mut stderr = io::stderr().lock();
        match write_result {
            Ok(()) => {
                let _ = writeln!(
                    stderr,
                    "[pkl-profiler] Wrote profiler output to {}",
                    output_path.display()
                );
            }
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "[pkl-profiler] WARN: failed to write profile to {}: {err}",
                    output_path.display()
                );
            }
        }
        let _ = stderr.flush();
    }
}

/// RAII guard that flushes the CPU profile when dropped (normal or error exit).
pub struct CpuProfilerGuard {
    profiler: Arc<CpuProfiler>,
}

impl Drop for CpuProfilerGuard {
    fn drop(&mut self) {
        self.profiler.stop_and_write();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn huge_sample_period_does_not_overflow_instant() {
        let dir = std::env::temp_dir().join(format!("pkl-profiler-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let profiler = CpuProfiler::new();
        let guard = profiler
            .start(dir.join("cpu.pprof"), i64::MAX)
            .expect("positive period accepted");
        profiler.maybe_sample(Vec::new);
        drop(guard);
        let _ = fs::remove_dir_all(&dir);
    }
}
