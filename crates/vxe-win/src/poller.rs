//! 后台通道轮询的启停控制：需要时拉起，配置不再需要时停止并唤醒退出。

use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

struct State {
    desired: bool,
    running: bool,
}

pub struct Poller {
    control: OnceLock<(Mutex<State>, Condvar)>,
}

impl Poller {
    pub const fn new() -> Self {
        Self {
            control: OnceLock::new(),
        }
    }

    fn control(&self) -> &(Mutex<State>, Condvar) {
        self.control.get_or_init(|| {
            (
                Mutex::new(State {
                    desired: false,
                    running: false,
                }),
                Condvar::new(),
            )
        })
    }

    /// 启动轮询线程；已在运行时只更新意愿，不会重复起线程。
    pub fn start(&'static self, name: &'static str, interval: Duration, tick: impl Fn() + Send + 'static) {
        let (lock, _) = self.control();
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.desired = true;
        if state.running {
            return;
        }
        state.running = true;
        let spawned = std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                let (lock, cv) = self.control();
                loop {
                    tick();
                    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if !state.desired {
                        state.running = false;
                        break;
                    }
                    let (mut state, _) = cv
                        .wait_timeout(state, interval)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if !state.desired {
                        state.running = false;
                        break;
                    }
                }
            });
        if spawned.is_err() {
            state.running = false;
        }
    }

    /// 停止轮询线程；正在等待的线程会被立即唤醒并在当前轮后退出。
    pub fn stop(&'static self) {
        let (lock, cv) = self.control();
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.desired = false;
        cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    #[test]
    fn poller_runs_stops_wakes_and_restarts() {
        static POLLER: Poller = Poller::new();
        static TICKS: AtomicUsize = AtomicUsize::new(0);
        let wait_ticks = |want: usize| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while TICKS.load(Ordering::SeqCst) < want && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        POLLER.start("poller-test", Duration::from_millis(5), || {
            TICKS.fetch_add(1, Ordering::SeqCst);
        });
        wait_ticks(2);
        assert!(TICKS.load(Ordering::SeqCst) >= 2, "tick 循环应运行");
        // 重复 start 不启动第二个线程。
        POLLER.start("poller-test", Duration::from_millis(5), || {
            panic!("重复 start 不应起第二个轮询线程");
        });
        POLLER.stop();
        std::thread::sleep(Duration::from_millis(30));
        let stopped = TICKS.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(TICKS.load(Ordering::SeqCst), stopped, "stop 后循环退出");
        POLLER.start("poller-test", Duration::from_millis(5), || {
            TICKS.fetch_add(1, Ordering::SeqCst);
        });
        wait_ticks(stopped + 2);
        assert!(TICKS.load(Ordering::SeqCst) >= stopped + 2, "stop 后可重新启动");
        POLLER.stop();
        std::thread::sleep(Duration::from_millis(20));
    }
}
