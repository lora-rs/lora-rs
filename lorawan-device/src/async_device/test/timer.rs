use crate::async_device::radio::Timer;
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, mpsc, watch};

/// The kind of the most recently armed timer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerKind {
    /// Armed by `Timer::at`: a receive window is about to open, so the
    /// device will next read a radio event.
    Window,
    /// Armed by `Timer::delay_ms`: a retransmission wait; the device will
    /// not read a radio event after this fire (it retransmits, or `send`
    /// returns).
    Delay,
}

impl TestTimer {
    pub fn new(pending: Arc<AtomicUsize>) -> (TimerChannel, Self) {
        let tx = Arc::new(Mutex::new(HashMap::new()));
        let (armed_count, armed_count_rx) = watch::channel(0);
        let kind = Arc::new(AtomicBool::new(true));
        let clock = Arc::new(AtomicU64::new(0));
        let clocked = Arc::new(AtomicBool::new(true));
        let durations = Arc::new(Mutex::new(Vec::new()));
        (
            TimerChannel {
                tx: tx.clone(),
                armed_count: armed_count_rx,
                pending,
                kind: kind.clone(),
                clock: clock.clone(),
                durations: durations.clone(),
            },
            Self { tx, armed_count, kind, clock, clocked, durations },
        )
    }

    /// Make `now_ms` report no clock, as a timer without one does.
    pub fn without_clock(self) -> Self {
        self.clocked.store(false, Ordering::SeqCst);
        self
    }
}

pub struct TestTimer {
    armed_count: watch::Sender<usize>,
    kind: Arc<AtomicBool>,
    tx: Arc<Mutex<HashMap<usize, mpsc::Sender<()>>>>,
    /// The armed timers, by kind and duration (ms), in arming order.
    durations: Arc<Mutex<Vec<(TimerKind, u64)>>>,
    /// The virtual monotonic clock (ms).
    clock: Arc<AtomicU64>,
    /// Whether `now_ms` reports a clock, as a timer without one does not.
    clocked: Arc<AtomicBool>,
}

impl TestTimer {
    async fn create_channel_and_await(&self, kind: TimerKind, millis: u64) {
        self.kind.store(kind == TimerKind::Window, Ordering::SeqCst);
        self.durations.lock().await.push((kind, millis));
        let (tx, mut rx) = mpsc::channel(1);
        {
            let mut tx_map = self.tx.lock().await;
            // The map holds the timer before the count announces it.
            self.armed_count.send_modify(|count| {
                *count += 1;
                tx_map.insert(*count, tx);
            });
        }
        rx.recv().await;
    }
}

impl Timer for TestTimer {
    fn reset(&mut self) {}

    async fn at(&self, millis: u64) {
        self.create_channel_and_await(TimerKind::Window, millis).await;
    }

    async fn delay_ms(&self, millis: u64) {
        self.create_channel_and_await(TimerKind::Delay, millis).await;
    }

    async fn now_ms(&self) -> Option<u64> {
        if !self.clocked.load(Ordering::SeqCst) {
            return None;
        }
        Some(self.clock.load(Ordering::SeqCst))
    }
}

/// A channel for the test fixture to trigger fires and to check calls.
pub struct TimerChannel {
    armed_count: watch::Receiver<usize>,
    kind: Arc<AtomicBool>,
    pending: Arc<AtomicUsize>,
    tx: Arc<Mutex<HashMap<usize, mpsc::Sender<()>>>>,
    /// The virtual monotonic clock (ms).
    clock: Arc<AtomicU64>,
    /// The armed timers, by kind and duration (ms), in arming order.
    durations: Arc<Mutex<Vec<(TimerKind, u64)>>>,
}

impl TimerChannel {
    /// Advance the virtual monotonic clock by `millis` ms.
    pub fn advance_ms(&self, millis: u64) {
        self.clock.fetch_add(millis, Ordering::SeqCst);
    }
    pub async fn fire_most_recent(&self) -> usize {
        // Don't let the timeout overtake an injected frame.
        let start = Instant::now();
        while self.pending.load(Ordering::SeqCst) != 0 {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "injected frame was not consumed before the timer fired"
            );
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        tokio::time::sleep(tokio::time::Duration::from_millis(5)).await;
        let mut tx_map = self.tx.lock().await;
        let armed_count = *self.armed_count.borrow();
        let tx = tx_map.remove(&armed_count).unwrap();
        // The latest arm is the last one recorded. A fired Delay credits
        // the clock with its duration, the way wall time would pass.
        // Window fires are harness-scheduled and leave it alone.
        let (kind, ms) = self.durations.lock().await[armed_count - 1];
        if kind == TimerKind::Delay {
            self.clock.fetch_add(ms, Ordering::SeqCst);
        }
        tx.send(()).await.unwrap();
        armed_count
    }

    /// The armed timers, by kind and duration (ms), in arming order.
    pub async fn timers(&self) -> Vec<(TimerKind, u64)> {
        self.durations.lock().await.clone()
    }

    /// Wait until at least `count` timers have been armed; returns the
    /// count at that point.
    pub async fn wait_armed(&self, count: usize) -> usize {
        let mut armed_count = self.armed_count.clone();
        *armed_count.wait_for(|c| *c >= count).await.expect("test timer dropped")
    }

    #[allow(unused)]
    pub async fn confirm_dropped_timer(&self, index: usize) {
        tokio::time::sleep(tokio::time::Duration::from_millis(5)).await;
        let mut tx_map = self.tx.lock().await;
        let tx = tx_map.remove(&index).unwrap();
        if tx.try_send(()).is_ok() {
            panic!("Timer was not dropped");
        }
    }

    pub async fn get_armed_count(&self) -> usize {
        *self.armed_count.borrow()
    }

    /// The kind of the most recently armed timer (see [`TimerKind`]).
    pub fn last_timer_kind(&self) -> TimerKind {
        if self.kind.load(Ordering::SeqCst) {
            TimerKind::Window
        } else {
            TimerKind::Delay
        }
    }
}
