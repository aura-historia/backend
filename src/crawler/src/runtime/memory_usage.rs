//! The crawler process's memory and glibc malloc's account of it, logged every five minutes
//! ([operations](../../../../docs/crawler/operations.md#memory-usage)).
//!
//! Resident memory alone cannot tell live data from memory the allocator holds free in its
//! arenas; the two need opposite fixes (#3317). The report puts the kernel's view of the process
//! beside malloc's own, so production can tell them apart without a profiler.
//!
//! After each sample the crawler returns the free pages inside malloc's arenas to the system
//! (#3406): glibc gives back only the top of a heap, so free space between live chunks otherwise
//! stays resident for good.

use std::time::{Duration, Instant};
use tokio::task::JoinHandle;
use tracing::{info, warn};

const REPORT_INTERVAL: Duration = Duration::from_mins(5);
const BYTES_PER_MIB: u64 = 1024 * 1024;
const KIB_PER_MIB: u64 = 1024;

/// Starts logging the process's memory every five minutes, until the handle is aborted. Only Linux
/// with glibc has the sources the report reads, so elsewhere nothing starts.
pub(super) fn start_reporting() -> Option<JoinHandle<()>> {
    cfg!(all(target_os = "linux", target_env = "gnu")).then(|| tokio::spawn(report_periodically()))
}

async fn report_periodically() {
    let mut ticker = tokio::time::interval(REPORT_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        // Sampling and trimming the heap take as long as the arenas have free chunks, so they
        // keep no worker thread from the runtime's tasks.
        match tokio::task::spawn_blocking(|| (MemoryUsage::sample(), HeapTrim::run())).await {
            Ok((usage, trim)) => usage.report(trim),
            Err(error) => warn!(error = %error, "Crawler memory usage could not be sampled"),
        }
    }
}

/// One sample of the process's memory. A source that cannot be read leaves its part out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MemoryUsage {
    process: Option<ProcessMemory>,
    heap: Option<HeapUsage>,
    /// How long the heap sample took: `mallinfo2` locks each arena in turn while it walks that
    /// arena's free chunks, so allocation in the arena waits that long.
    heap_sample_ms: Option<u64>,
}

impl MemoryUsage {
    fn sample() -> Self {
        let process = ProcessMemory::read();
        let started = Instant::now();
        let heap = HeapUsage::sample();
        let heap_sample_ms = heap.map(|_| millis_since(started));
        Self {
            process,
            heap,
            heap_sample_ms,
        }
    }

    /// Logs the sample in MiB at INFO, with the trim that followed it and the anonymous resident
    /// memory around that trim. It is a log event and no metric, because every metric is billed
    /// (`crate::metrics`).
    fn report(&self, trim: Option<HeapTrim>) {
        let process = self.process;
        let heap = self.heap;
        info!(
            rss_mib = process.map(|p| kib_to_mib(p.rss_kib)),
            rss_anon_mib = process.map(|p| kib_to_mib(p.rss_anon_kib)),
            rss_file_mib = process.map(|p| kib_to_mib(p.rss_file_kib)),
            threads = process.map(|p| p.threads),
            heap_live_mib = heap.map(|h| bytes_to_mib(h.live_bytes())),
            heap_in_use_mib = heap.map(|h| bytes_to_mib(h.in_use_bytes)),
            heap_mmapped_mib = heap.map(|h| bytes_to_mib(h.mmapped_bytes)),
            heap_mmapped_chunks = heap.map(|h| h.mmapped_chunks),
            heap_free_mib = heap.map(|h| bytes_to_mib(h.free_bytes)),
            heap_arena_mib = heap.map(|h| bytes_to_mib(h.arena_bytes)),
            heap_sample_ms = self.heap_sample_ms,
            heap_trim_ms = trim.map(|t| t.duration_ms),
            rss_anon_before_trim_mib = trim.and_then(|t| t.rss_anon_before_kib).map(kib_to_mib),
            rss_anon_after_trim_mib = trim.and_then(|t| t.rss_anon_after_kib).map(kib_to_mib),
            "Crawler memory usage"
        );
    }
}

/// What the kernel reports of the process in `/proc/self/status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProcessMemory {
    rss_kib: u64,
    rss_anon_kib: u64,
    rss_file_kib: u64,
    threads: u64,
}

impl ProcessMemory {
    fn read() -> Option<Self> {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .as_deref()
            .and_then(Self::parse)
    }

    /// Reads the fields from `status`; `None` unless every one is present and numeric.
    fn parse(status: &str) -> Option<Self> {
        let field = |name: &str| {
            status.lines().find_map(|line| {
                let value = line.strip_prefix(name)?.strip_prefix(':')?;
                value.split_whitespace().next()?.parse::<u64>().ok()
            })
        };
        Some(Self {
            rss_kib: field("VmRSS")?,
            rss_anon_kib: field("RssAnon")?,
            rss_file_kib: field("RssFile")?,
            threads: field("Threads")?,
        })
    }
}

/// glibc malloc's account of its memory, summed over every arena (`mallinfo2(3)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HeapUsage {
    /// Bytes the arenas obtained from the system, in use or free (`arena`).
    arena_bytes: u64,
    /// Bytes of arena chunks the program holds, with their headers and the chunks threads cache
    /// for reuse (`uordblks`).
    in_use_bytes: u64,
    /// Bytes of free arena chunks malloc keeps for reuse (`fordblks`).
    free_bytes: u64,
    /// Bytes of allocations mapped on their own, above the mmap threshold (`hblkhd`); `free`
    /// unmaps them at once.
    mmapped_bytes: u64,
    /// Allocations mapped on their own (`hblks`).
    mmapped_chunks: u64,
}

impl HeapUsage {
    /// Bytes the program holds through malloc: arena chunks in use and own mappings.
    fn live_bytes(&self) -> u64 {
        self.in_use_bytes.saturating_add(self.mmapped_bytes)
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    fn sample() -> Option<Self> {
        // SAFETY: `mallinfo2` takes no arguments, only reads malloc's state under its locks and
        // returns the struct by value.
        let info = unsafe { libc::mallinfo2() };
        let to_u64 = |value: usize| u64::try_from(value).unwrap_or(u64::MAX);
        Some(Self {
            arena_bytes: to_u64(info.arena),
            in_use_bytes: to_u64(info.uordblks),
            free_bytes: to_u64(info.fordblks),
            mmapped_bytes: to_u64(info.hblkhd),
            mmapped_chunks: to_u64(info.hblks),
        })
    }

    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    fn sample() -> Option<Self> {
        None
    }
}

/// One return of the arenas' free pages to the system (`malloc_trim(3)`).
///
/// What it released is the drop in anonymous resident memory from just before to just after the
/// trim, read on both sides so the heap sample's walk stays out of it. `malloc_trim`'s own result
/// cannot tell: it reports success whenever it advises the kernel about a free page, even one no
/// longer resident.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HeapTrim {
    /// How long the trim took: like the heap sample it locks each arena in turn while it walks
    /// that arena, so allocation in the arena waits that long.
    duration_ms: u64,
    /// The process's anonymous resident memory just before the trim, unless it could not be read.
    rss_anon_before_kib: Option<u64>,
    /// The same just after the trim.
    rss_anon_after_kib: Option<u64>,
}

impl HeapTrim {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    fn run() -> Option<Self> {
        let rss_anon_before_kib = ProcessMemory::read().map(|p| p.rss_anon_kib);
        let started = Instant::now();
        // SAFETY: `malloc_trim` only changes malloc's own state under its locks. A padding of zero
        // keeps nothing spare at the top of the main heap. Its result is ignored (see the type).
        unsafe { libc::malloc_trim(0) };
        let duration_ms = millis_since(started);
        Some(Self {
            duration_ms,
            rss_anon_before_kib,
            rss_anon_after_kib: ProcessMemory::read().map(|p| p.rss_anon_kib),
        })
    }

    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    fn run() -> Option<Self> {
        None
    }
}

fn millis_since(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn kib_to_mib(kib: u64) -> u64 {
    kib / KIB_PER_MIB
}

fn bytes_to_mib(bytes: u64) -> u64 {
    bytes / BYTES_PER_MIB
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::logged_events::LoggedEvents;
    use tracing::Level;

    const STATUS: &str = "Name:\tserver\n\
        Threads:\t151\n\
        VmRSS:\t 9046528 kB\n\
        RssAnon:\t 8901632 kB\n\
        RssFile:\t  144384 kB\n\
        RssShmem:\t     512 kB\n";

    #[test]
    fn should_read_resident_memory_and_threads_from_proc_status() {
        assert_eq!(
            ProcessMemory::parse(STATUS),
            Some(ProcessMemory {
                rss_kib: 9_046_528,
                rss_anon_kib: 8_901_632,
                rss_file_kib: 144_384,
                threads: 151,
            })
        );
    }

    #[test]
    fn should_read_nothing_when_a_field_is_missing_or_not_a_number() {
        let missing = STATUS.replace("RssAnon:\t 8901632 kB\n", "");
        let garbled = STATUS.replace("8901632", "lots");

        assert_eq!(ProcessMemory::parse(&missing), None);
        assert_eq!(ProcessMemory::parse(&garbled), None);
    }

    #[test]
    fn should_not_take_a_field_whose_name_only_starts_like_a_wanted_one() {
        let status =
            "VmRSSX:\t1 kB\nVmRSS:\t2048 kB\nRssAnon:\t1024 kB\nRssFile:\t0 kB\nThreads:\t3\n";

        assert_eq!(ProcessMemory::parse(status).map(|p| p.rss_kib), Some(2048));
    }

    #[test]
    fn should_log_the_process_and_heap_in_mib_with_live_heap_as_in_use_plus_mmapped() {
        let usage = MemoryUsage {
            process: ProcessMemory::parse(STATUS),
            heap: Some(HeapUsage {
                arena_bytes: 6_000 * BYTES_PER_MIB,
                in_use_bytes: 2_000 * BYTES_PER_MIB,
                free_bytes: 4_000 * BYTES_PER_MIB,
                mmapped_bytes: 3_000 * BYTES_PER_MIB + 5,
                mmapped_chunks: 12_000,
            }),
            heap_sample_ms: Some(87),
        };
        let trim = HeapTrim {
            duration_ms: 41,
            rss_anon_before_kib: Some(8_388_608),
            rss_anon_after_kib: Some(5_242_880),
        };
        let (events, _guard) = LoggedEvents::capture();

        usage.report(Some(trim));

        let [event] = events.all().try_into().expect("one memory report");
        assert_eq!(event.level, Level::INFO);
        assert_eq!(event.field("emf"), None, "a memory report is no metric");
        let fields = [
            ("rss_mib", "8834"),
            ("rss_anon_mib", "8693"),
            ("rss_file_mib", "141"),
            ("threads", "151"),
            ("heap_live_mib", "5000"),
            ("heap_in_use_mib", "2000"),
            ("heap_mmapped_mib", "3000"),
            ("heap_mmapped_chunks", "12000"),
            ("heap_free_mib", "4000"),
            ("heap_arena_mib", "6000"),
            ("heap_sample_ms", "87"),
            ("heap_trim_ms", "41"),
            ("rss_anon_before_trim_mib", "8192"),
            ("rss_anon_after_trim_mib", "5120"),
        ];
        for (name, value) in fields {
            assert_eq!(event.field(name), Some(value), "{name}");
        }
    }

    #[test]
    fn should_leave_out_a_source_that_could_not_be_read() {
        let usage = MemoryUsage {
            process: None,
            heap: None,
            heap_sample_ms: None,
        };
        let (events, _guard) = LoggedEvents::capture();

        usage.report(None);

        let [event] = events.all().try_into().expect("one memory report");
        assert_eq!(event.field("rss_anon_mib"), None);
        assert_eq!(event.field("heap_live_mib"), None);
        assert_eq!(event.field("heap_sample_ms"), None);
        assert_eq!(event.field("heap_trim_ms"), None);
        assert_eq!(event.field("rss_anon_after_trim_mib"), None);
    }

    #[test]
    fn should_log_the_trim_without_resident_memory_that_could_not_be_read() {
        let usage = MemoryUsage {
            process: None,
            heap: None,
            heap_sample_ms: None,
        };
        let trim = HeapTrim {
            duration_ms: 12,
            rss_anon_before_kib: None,
            rss_anon_after_kib: None,
        };
        let (events, _guard) = LoggedEvents::capture();

        usage.report(Some(trim));

        let [event] = events.all().try_into().expect("one memory report");
        assert_eq!(event.field("heap_trim_ms"), Some("12"));
        assert_eq!(event.field("rss_anon_before_trim_mib"), None);
        assert_eq!(event.field("rss_anon_after_trim_mib"), None);
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn should_sample_this_process_and_its_heap_on_linux_with_glibc() {
        let held = std::hint::black_box(vec![1_u8; 4 * BYTES_PER_MIB as usize]);

        let usage = MemoryUsage::sample();

        let process = usage.process.expect("this process's status");
        assert!(process.rss_kib > 0 && process.threads > 0);
        let heap = usage.heap.expect("glibc's heap account");
        assert!(heap.live_bytes() >= held.len() as u64);
        assert!(usage.heap_sample_ms.is_some(), "the heap sample is timed");
        drop(std::hint::black_box(held));
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn should_time_the_trim_and_read_anonymous_resident_memory_around_it_on_linux_with_glibc() {
        let trim = HeapTrim::run().expect("glibc trims its arenas");

        assert!(trim.rss_anon_before_kib.is_some(), "read before the trim");
        assert!(trim.rss_anon_after_kib.is_some(), "read after the trim");
    }
}
