//! Whether the laptop slept while something was being checked. A password or finger accepted just before it went to sleep
//! must not open the screen for whoever wakes it up.

use std::sync::Arc;
use std::time::Duration;

/// Two clocks are read one after the other, so they may seem to part by a little without a sleep.
const JITTER: Duration = Duration::from_millis(250);

/// How long the laptop has slept in all since it was started. `None` if its clocks can't be read.
pub type Slept = Arc<dyn Fn() -> Option<Duration> + Send + Sync>;

/// A moment to look back to.
#[derive(Clone)]
pub struct Nap {
    slept: Slept,
    then: Option<Duration>,
}

impl Nap {
    pub fn since_now(slept: Slept) -> Nap {
        let then = slept();
        Nap { slept, then }
    }

    /// Whether the laptop has slept since that moment.
    pub fn taken(&self) -> bool {
        match (self.then, (self.slept)()) {
            (Some(then), Some(now)) => now.saturating_sub(then) > JITTER,
            // They could be read before, so something is wrong: better to ask once more.
            (Some(_), None) => true,
            // They never could: if that counted, no password would unlock the laptop.
            (None, _) => false,
        }
    }
}

/// How long this laptop has slept, by its own clocks.
pub fn slept() -> Slept {
    Arc::new(|| clocks().map(|(all, awake)| all.saturating_sub(awake)))
}

/// The time since the laptop was started, with the time asleep (CLOCK_BOOTTIME) and without it (CLOCK_MONOTONIC).
fn clocks() -> Option<(Duration, Duration)> {
    let awake = Duration::from_micros(gtk::glib::monotonic_time().try_into().ok()?);
    let all = uptime(&std::fs::read_to_string("/proc/uptime").ok()?)?;
    Some((all, awake))
}

/// The first number of `/proc/uptime`, which counts the time asleep.
fn uptime(text: &str) -> Option<Duration> {
    let seconds: f64 = text.split_whitespace().next()?.parse().ok()?;
    Duration::try_from_secs_f64(seconds).ok()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A laptop that sleeps when it's told to.
    #[derive(Clone, Default)]
    pub struct Laptop(Arc<AtomicU64>);

    impl Laptop {
        pub fn sleep(&self, time: Duration) {
            self.0.fetch_add(time.as_millis() as u64, Ordering::SeqCst);
        }

        pub fn slept(&self) -> Slept {
            let slept = self.0.clone();
            Arc::new(move || Some(Duration::from_millis(slept.load(Ordering::SeqCst))))
        }
    }

    #[test]
    fn a_sleep_counts_from_the_moment_looked_back_to() {
        let laptop = Laptop::default();
        laptop.sleep(Duration::from_secs(3600));
        let nap = Nap::since_now(laptop.slept());
        assert!(!nap.taken());
        laptop.sleep(Duration::from_millis(100));
        assert!(!nap.taken());
        laptop.sleep(Duration::from_secs(2));
        assert!(nap.taken());
        assert!(!Nap::since_now(laptop.slept()).taken());
    }

    #[test]
    fn clocks_that_can_no_longer_be_read_count_as_a_sleep() {
        let readable = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let slept: Slept = Arc::new({
            let readable = readable.clone();
            move || readable.load(Ordering::SeqCst).then_some(Duration::ZERO)
        });
        let nap = Nap::since_now(slept.clone());
        readable.store(false, Ordering::SeqCst);
        assert!(nap.taken());
        // Never readable: no password would unlock the laptop if that counted too.
        assert!(!Nap::since_now(slept).taken());
    }

    #[test]
    fn the_uptime_is_read_as_the_kernel_writes_it() {
        assert_eq!(
            uptime("20409.64 134198.60\n"),
            Some(Duration::from_millis(20_409_640))
        );
        for text in ["", "\n", "soon 1.0\n", "-1.0 2.0\n", "nan 1\n"] {
            assert_eq!(uptime(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_laptop_that_is_awake_has_not_slept() {
        let nap = Nap::since_now(slept());
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(10));
            assert!(!nap.taken());
        }
        // Both clocks were read: the kernel's own count of the sleeps can't be less than nothing.
        assert!(clocks().is_some());
    }
}
