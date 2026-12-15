//! Starts, stops and supervises the audio route.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::backend;
use crate::config::Settings;
use crate::shared::{Shared, Status};

/// How long to wait before trying again after the route failed (device
/// unplugged, audio server restarted, ...).
const RETRY_DELAY: Duration = Duration::from_secs(2);

type Waker = Box<dyn Fn() + Send>;

/// Tells a running backend to shut down.
///
/// Backends either poll [`Stop::wait`] or register a callback with
/// [`Stop::on_stop`] to be woken from their own event loop.
#[derive(Default)]
pub struct Stop {
    requested: AtomicBool,
    lock: Mutex<Vec<Waker>>,
    cond: Condvar,
}

impl Stop {
    pub fn is_requested(&self) -> bool {
        self.requested.load(Relaxed)
    }

    /// Sleeps for up to `timeout`; returns true once a stop was requested.
    pub fn wait(&self, timeout: Duration) -> bool {
        let guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_requested() {
            return true;
        }
        let _ = self.cond.wait_timeout(guard, timeout);
        self.is_requested()
    }

    /// Registers a function to call when a stop is requested. It is called
    /// immediately if that already happened.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn on_stop(&self, waker: impl Fn() + Send + 'static) {
        let mut wakers = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_requested() {
            waker();
        } else {
            wakers.push(Box::new(waker));
        }
    }

    /// Forgets registered callbacks (their targets are about to go away).
    pub fn clear_wakers(&self) {
        self.lock.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    fn request(&self) {
        let wakers = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.requested.store(true, Relaxed);
        for w in wakers.iter() {
            w();
        }
        self.cond.notify_all();
    }
}

/// Owns the thread that runs the audio route.
pub struct Engine {
    shared: Arc<Shared>,
    worker: Option<(Arc<Stop>, JoinHandle<()>)>,
}

impl Engine {
    pub fn new(shared: Arc<Shared>) -> Self {
        Self { shared, worker: None }
    }

    pub fn is_running(&self) -> bool {
        self.worker.is_some()
    }

    /// Starts routing with the given settings, replacing any running route.
    /// Returns immediately; progress shows up in [`Shared::status`].
    pub fn start(&mut self, settings: Settings) {
        self.stop();
        let stop = Arc::new(Stop::default());
        let shared = self.shared.clone();
        shared.set_status(Status::Starting);
        let thread_stop = stop.clone();
        let handle = std::thread::Builder::new()
            .name("sounds-good-engine".into())
            .spawn(move || supervise(settings, shared, thread_stop))
            .expect("failed to spawn engine thread");
        self.worker = Some((stop, handle));
    }

    /// Stops routing and waits until the devices are released.
    pub fn stop(&mut self) {
        if let Some((stop, handle)) = self.worker.take() {
            stop.request();
            let _ = handle.join();
        }
        self.shared.clear_stream();
        self.shared.set_playing_apps(None);
        self.shared.set_status(Status::Stopped);
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A failure that trying again will not cure: the user has to do something
/// first (grant a permission, say). The route is not restarted after one.
#[derive(Debug)]
pub struct NeedsUser(pub String);

impl std::fmt::Display for NeedsUser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NeedsUser {}

fn supervise(settings: Settings, shared: Arc<Shared>, stop: Arc<Stop>) {
    supervise_with(|| backend::run(&settings, &shared, &stop), &shared, &stop, RETRY_DELAY);
}

/// Runs `run` until it ends without error or a stop is requested, starting
/// it again after `retry_delay` whenever it fails for a reason that may pass.
fn supervise_with(mut run: impl FnMut() -> anyhow::Result<()>, shared: &Shared, stop: &Stop, retry_delay: Duration) {
    loop {
        shared.set_status(Status::Starting);
        let result = run();
        stop.clear_wakers();
        shared.clear_stream();
        shared.set_playing_apps(None);
        match result {
            Ok(()) => break,
            Err(e) => {
                log::warn!("audio route failed: {e:#}");
                if let Some(needs) = e.downcast_ref::<NeedsUser>() {
                    shared.set_status(Status::NeedsUser(needs.0.clone()));
                    // Stay stopped, with the explanation up, until told
                    // otherwise.
                    while !stop.wait(Duration::from_secs(3600)) {}
                    break;
                }
                shared.set_status(Status::Error(format!("{e:#}")));
                if stop.wait(retry_delay) {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::time::Instant;

    #[test]
    fn stop_wakes_waiters_and_callbacks() {
        let stop = Arc::new(Stop::default());
        let called = Arc::new(AtomicU32::new(0));
        let c = called.clone();
        stop.on_stop(move || {
            c.fetch_add(1, Relaxed);
        });
        assert!(!stop.wait(Duration::from_millis(5)));

        let s = stop.clone();
        let waiter = std::thread::spawn(move || {
            let t = Instant::now();
            assert!(s.wait(Duration::from_secs(30)));
            t.elapsed()
        });
        std::thread::sleep(Duration::from_millis(50));
        stop.request();
        assert!(waiter.join().unwrap() < Duration::from_secs(5));
        assert_eq!(called.load(Relaxed), 1);

        // Registering after the fact fires at once.
        let c = called.clone();
        stop.on_stop(move || {
            c.fetch_add(1, Relaxed);
        });
        assert_eq!(called.load(Relaxed), 2);
        assert!(stop.wait(Duration::from_secs(30)));
    }

    fn supervised(
        retry: Duration,
        run: impl FnMut() -> anyhow::Result<()> + Send + 'static,
    ) -> (Arc<Shared>, Arc<Stop>, JoinHandle<()>) {
        let shared = Arc::new(Shared::new(&sounds_good_dsp::Params::default(), 0.0));
        let stop = Arc::new(Stop::default());
        let (s, st) = (shared.clone(), stop.clone());
        let handle = std::thread::spawn(move || supervise_with(run, &s, &st, retry));
        (shared, stop, handle)
    }

    #[test]
    fn passing_failures_are_retried() {
        let runs = Arc::new(AtomicU32::new(0));
        let r = runs.clone();
        let (shared, _stop, handle) = supervised(Duration::from_millis(5), move || {
            if r.fetch_add(1, Relaxed) < 3 {
                anyhow::bail!("device busy");
            }
            Ok(())
        });
        handle.join().unwrap();
        assert_eq!(runs.load(Relaxed), 4);
        // The last attempt ended cleanly, leaving its "starting" status.
        assert_eq!(shared.status(), Status::Starting);
    }

    #[test]
    fn failures_that_need_the_user_are_not_retried() {
        let runs = Arc::new(AtomicU32::new(0));
        let r = runs.clone();
        let (shared, stop, handle) = supervised(Duration::from_millis(5), move || {
            r.fetch_add(1, Relaxed);
            Err(NeedsUser("allow it in the settings".into()).into())
        });
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(runs.load(Relaxed), 1);
        assert_eq!(shared.status(), Status::NeedsUser("allow it in the settings".into()));
        stop.request();
        handle.join().unwrap();
        assert_eq!(runs.load(Relaxed), 1);
    }
}
