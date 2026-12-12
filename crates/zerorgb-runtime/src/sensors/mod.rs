//! System sensor layer: one background thread (`zerorgb-sensors`, 1 Hz by default) polls every
//! [`SensorSource`] and publishes the merged result as an immutable `Arc<SensorSnapshot>`.
//! Readers (fan workers, API, future display widgets) clone the `Arc` and never contend with
//! the poller beyond a pointer swap.
//!
//! All providers are in-process (Win32 / NVML / HWiNFO shared memory); nothing spawns a process.

mod hwinfo;
mod nvml;
mod system;

pub use hwinfo::HwinfoSource;
pub use nvml::NvmlSource;
pub use system::SystemSource;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use parking_lot::{Mutex, RwLock};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use zerorgb_core::sensor::{SensorInfo, SensorSnapshot, SensorSource};

pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// The providers enabled by default: Win32 system load, NVML GPUs and HWiNFO shared memory.
/// Each one stays silent when its backend is not present.
pub fn default_sources() -> Vec<Box<dyn SensorSource>> {
    vec![
        Box::new(SystemSource::new()),
        Box::new(NvmlSource::new()),
        Box::new(HwinfoSource::new()),
    ]
}

struct Published {
    snapshot: Arc<SensorSnapshot>,
    list: Vec<SensorInfo>,
}

struct Shared {
    published: RwLock<Arc<Published>>,
    paused: AtomicBool,
}

pub struct SensorHub {
    shared: Arc<Shared>,
    stop_tx: Sender<()>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl SensorHub {
    /// Start polling `sources` every `interval`. With no sources no thread is started and
    /// the snapshot stays empty.
    pub fn start(sources: Vec<Box<dyn SensorSource>>, interval: Duration) -> Self {
        let shared = Arc::new(Shared {
            published: RwLock::new(Arc::new(Published {
                snapshot: Arc::new(SensorSnapshot::default()),
                list: vec![],
            })),
            paused: AtomicBool::new(false),
        });
        let (stop_tx, stop_rx) = crossbeam_channel::bounded(1);
        let thread = if sources.is_empty() {
            None
        } else {
            let sh = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("zerorgb-sensors".into())
                .spawn(move || run(sh, sources, interval, stop_rx))
                .map_err(|e| tracing::error!("cannot spawn sensor thread: {e}"))
                .ok()
        };
        Self {
            shared,
            stop_tx,
            thread: Mutex::new(thread),
        }
    }

    /// Latest merged readings (cheap `Arc` clone).
    pub fn snapshot(&self) -> Arc<SensorSnapshot> {
        Arc::clone(&self.shared.published.read().snapshot)
    }

    /// Latest readings as a sorted list with labels and sources.
    pub fn list(&self) -> Vec<SensorInfo> {
        self.shared.published.read().list.clone()
    }

    /// Stop polling (the last snapshot is kept and goes stale).
    pub fn pause(&self) {
        self.shared.paused.store(true, Ordering::Relaxed);
    }

    pub fn resume(&self) {
        self.shared.paused.store(false, Ordering::Relaxed);
    }

    /// Stop and join the thread. Idempotent.
    pub fn shutdown(&self) {
        let _ = self.stop_tx.try_send(());
        if let Some(h) = self.thread.lock().take() {
            if h.join().is_err() {
                tracing::error!("sensor thread panicked");
            }
        }
    }
}

impl Drop for SensorHub {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run(
    shared: Arc<Shared>,
    mut sources: Vec<Box<dyn SensorSource>>,
    interval: Duration,
    stop: Receiver<()>,
) {
    loop {
        if !shared.paused.load(Ordering::Relaxed) {
            let mut snapshot = SensorSnapshot::default();
            let mut list = Vec::new();
            for src in sources.iter_mut() {
                let mut part = SensorSnapshot::default();
                if catch_unwind(AssertUnwindSafe(|| src.poll(&mut part))).is_err() {
                    tracing::error!("sensor source {} panicked", src.id());
                    continue;
                }
                for (key, r) in part.readings {
                    list.push(SensorInfo {
                        label: src.label(&key),
                        source: src.id().to_owned(),
                        unit: r.unit,
                        value: r.value,
                        key: key.clone(),
                    });
                    snapshot.readings.insert(key, r);
                }
            }
            list.sort_by(|a, b| a.key.cmp(&b.key));
            *shared.published.write() = Arc::new(Published {
                snapshot: Arc::new(snapshot),
                list,
            });
        }
        match stop.recv_timeout(interval) {
            Err(RecvTimeoutError::Timeout) => {}
            _ => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use zerorgb_core::sensor::{SensorReading, SensorUnit};

    struct One(f32);
    impl SensorSource for One {
        fn id(&self) -> &str {
            "fake"
        }
        fn poll(&mut self, out: &mut SensorSnapshot) {
            out.readings.insert(
                "fake:x".into(),
                SensorReading {
                    value: self.0,
                    unit: SensorUnit::Celsius,
                    at: Instant::now(),
                },
            );
        }
    }

    #[test]
    fn publishes_and_shuts_down() {
        let hub = SensorHub::start(vec![Box::new(One(42.0))], Duration::from_millis(20));
        let end = Instant::now() + Duration::from_secs(3);
        while hub.list().is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(hub.snapshot().readings["fake:x"].value, 42.0);
        let l = hub.list();
        assert_eq!(
            (l[0].key.as_str(), l[0].source.as_str()),
            ("fake:x", "fake")
        );
        hub.shutdown();
        hub.shutdown();
    }

    #[test]
    fn empty_hub_has_no_thread() {
        let hub = SensorHub::start(vec![], Duration::from_millis(20));
        assert!(hub.snapshot().readings.is_empty());
        hub.shutdown();
    }
}
