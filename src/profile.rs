//! Where a task's time goes: wall-clock time, CPU time and memory, measured
//! between points in the task and sampled while gix works.
//!
//! CPU time and memory are the process's, not the task's. In Lambda the two
//! are the same, as an execution environment runs one invocation at a time.
//! On the command line, `repo` runs a repository's git and metadata tasks side
//! by side, and each one's figures then include the other's.

use {
    gix::progress::tree,
    std::{
        collections::HashMap,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread::JoinHandle,
        time::{Duration, Instant},
    },
};

/// How often [`ProgressSampler`] looks at gix's progress. Phase boundaries
/// are known to within this.
const SAMPLE_INTERVAL: Duration = Duration::from_millis(20);

/// The CPU time, user and system, used by every thread of the process so far.
pub fn cpu_time() -> Duration {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: getrusage writes only to the struct it is given, and
    // RUSAGE_SELF is always a valid target.
    let usage = unsafe {
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return Duration::ZERO;
        }
        usage.assume_init()
    };
    let duration = |t: libc::timeval| Duration::new(t.tv_sec as u64, t.tv_usec as u32 * 1000);
    duration(usage.ru_utime) + duration(usage.ru_stime)
}

/// The process's resident memory now. Known on Linux only, which is what
/// Lambda runs.
pub fn rss_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse::<u64>().ok().map(|kib| kib * 1024)
}

/// A point in a task: when it was, and how much CPU time had been used by then.
#[derive(Debug, Clone, Copy)]
pub struct Mark {
    at: Instant,
    cpu: Duration,
}

impl Mark {
    pub fn now() -> Self {
        Self {
            at: Instant::now(),
            cpu: cpu_time(),
        }
    }

    /// Wall-clock seconds from `self` to `later`, to the millisecond.
    pub fn seconds_to(&self, later: &Mark) -> f64 {
        round3(later.at.saturating_duration_since(self.at).as_secs_f64())
    }

    /// CPU seconds used from `self` to `later`, to the millisecond. More than
    /// [`seconds_to`](Self::seconds_to) means more than one core was busy.
    pub fn cpu_seconds_to(&self, later: &Mark) -> f64 {
        round3(later.cpu.saturating_sub(self.cpu).as_secs_f64())
    }
}

pub fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

/// How many CPUs the process may use: in Lambda, about one per 1,769 MB of
/// configured memory.
pub fn cpus() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// Watches a gix progress tree from a thread of its own, recording when each
/// task in it first and last moved, and the memory used meanwhile.
///
/// Sampling, rather than hooking each update, also sees the counters that gix
/// advances from its worker threads through shared atomics.
///
/// Only tasks initialized with a unit or a maximum show their progress; gix
/// gives one to each task that counts something.
pub struct ProgressSampler {
    root: Arc<tree::Root>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Samples>>,
}

/// What a [`ProgressSampler`] saw.
#[derive(Debug, Default)]
pub struct Samples {
    tasks: HashMap<String, TaskSamples>,
    /// The highest resident memory seen, where it is known.
    pub peak_rss_bytes: Option<u64>,
}

/// When a progress task moved, merged across tasks of the same name.
#[derive(Debug, Clone, Copy)]
pub struct TaskSamples {
    /// The first sample in which it had made progress.
    pub first: Mark,
    /// The last sample in which it had made more progress than before.
    pub last: Mark,
    /// How far it got (bytes, objects, ... depending on the task).
    pub value: usize,
}

impl Samples {
    /// The samples of the task named `name`, if it was seen making progress.
    pub fn task(&self, name: &str) -> Option<&TaskSamples> {
        self.tasks.get(name)
    }
}

impl ProgressSampler {
    pub fn start() -> Self {
        let root = tree::Root::new();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::Builder::new()
            .name("progress-sampler".into())
            .spawn({
                let (root, stop) = (root.clone(), stop.clone());
                move || sample(&root, &stop)
            })
            .ok();
        Self {
            root,
            stop,
            thread,
        }
    }

    /// A progress to hand to gix.
    pub fn progress(&self, name: &str) -> tree::Item {
        self.root.add_child(name)
    }

    /// Stops sampling, and returns what was seen.
    pub fn finish(mut self) -> Samples {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().and_then(|thread| thread.join().ok()).unwrap_or_default()
    }
}

impl Drop for ProgressSampler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn sample(root: &tree::Root, stop: &AtomicBool) -> Samples {
    // Tasks are tracked one by one, as several may share a name, and merged
    // by name at the end.
    let mut seen: HashMap<gix::progress::prodash::progress::Key, (String, TaskSamples)> = HashMap::new();
    let mut peak_rss_bytes = None;
    let mut snapshot = Vec::new();
    loop {
        // Checked before sampling, so that one last sample is always taken
        // after the work has finished.
        let stopping = stop.load(Ordering::Relaxed);
        root.sorted_snapshot(&mut snapshot);
        let mark = Mark::now();
        for (key, task) in &snapshot {
            let Some(progress) = &task.progress else {
                continue;
            };
            let value = progress.step.load(Ordering::Relaxed);
            if value == 0 {
                continue;
            }
            seen.entry(*key)
                .and_modify(|(_, samples)| {
                    if value > samples.value {
                        samples.last = mark;
                        samples.value = value;
                    }
                })
                .or_insert_with(|| {
                    (
                        task.name.clone(),
                        TaskSamples {
                            first: mark,
                            last: mark,
                            value,
                        },
                    )
                });
        }
        if let Some(rss) = rss_bytes() {
            peak_rss_bytes = Some(peak_rss_bytes.map_or(rss, |peak: u64| peak.max(rss)));
        }
        if stopping {
            break;
        }
        std::thread::sleep(SAMPLE_INTERVAL);
    }

    let mut tasks: HashMap<String, TaskSamples> = HashMap::new();
    for (name, samples) in seen.into_values() {
        tasks
            .entry(name)
            .and_modify(|merged| {
                if samples.first.at < merged.first.at {
                    merged.first = samples.first;
                }
                if samples.last.at > merged.last.at {
                    merged.last = samples.last;
                }
                merged.value += samples.value;
            })
            .or_insert(samples);
    }
    Samples {
        tasks,
        peak_rss_bytes,
    }
}

#[cfg(test)]
mod tests {
    use {
        super::{Mark, ProgressSampler, cpu_time},
        std::time::Duration,
    };

    #[test]
    fn cpu_time_advances_with_work() {
        let before = cpu_time();
        let mut x = 0u64;
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_millis(50) {
            x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
        }
        assert!(cpu_time() > before);
        let (a, b) = (Mark::now(), Mark::now());
        assert!(a.seconds_to(&b) >= 0.0 && a.cpu_seconds_to(&b) >= 0.0);
    }

    #[test]
    fn sampler_sees_when_tasks_move() {
        let sampler = ProgressSampler::start();
        let mut root = sampler.progress("fetch");
        {
            let read = root.add_child("read pack");
            // As gix does: a task with neither a unit nor a maximum shows no
            // progress at all.
            read.init(None, gix::progress::bytes());
            for _ in 0..3 {
                read.inc_by(1000);
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let idle = root.add_child("never moved");
        idle.init(None, gix::progress::bytes());
        let samples = sampler.finish();

        let read = samples.task("read pack").expect("read pack was sampled");
        assert_eq!(read.value, 3000);
        assert!(read.first.seconds_to(&read.last) >= 0.05, "{read:?}");
        assert!(samples.task("never moved").is_none());
        if cfg!(target_os = "linux") {
            assert!(samples.peak_rss_bytes.unwrap() > 0);
        }
    }
}
