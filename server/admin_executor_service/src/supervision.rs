// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on aes_module.cpp, Copyright (C) 2010 Winch Gate Property Limited.

const COUNTER_SLOTS: usize = 10;
const SLOW_THRESHOLD: u32 = 60;
const CHAIN_THRESHOLD: u32 = 5;

#[derive(Default)]
struct RunnerCounter {
    slots: [u32; COUNTER_SLOTS],
    last_sample: Option<u32>,
    total: u32,
}

impl RunnerCounter {
    fn sample(&mut self, current: u32) {
        if let Some(delta) = self.last_sample.and_then(|last| current.checked_sub(last)) {
            self.slots[0] = self.slots[0].wrapping_add(delta);
            self.total = self.total.wrapping_add(delta);
        }
        self.last_sample = Some(current);
    }

    fn roll(&mut self) {
        self.total = self.total.wrapping_sub(self.slots[COUNTER_SLOTS - 1]);
        self.slots.rotate_right(1);
        self.slots[0] = 0;
    }

    fn reset(&mut self) {
        self.slots.fill(0);
        self.total = 0;
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Observation {
    now: u32,
    start_requested: u32,
    stop_requested: u32,
    stable_run: u32,
    backoff_base: u32,
    backoff_max: u32,
    runner_starts: u32,
    stopped: bool,
    online: bool,
    runner_running: bool,
    service_active: bool,
    service_inactive: bool,
    shard_autostart: bool,
    ignores_shard_orders: bool,
    patch_shutdown: bool,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    None,
    Start,
    Stop,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Unchanged,
    Stopped,
    Running,
}

#[repr(C)]
pub struct Decision {
    quick_exits: u32,
    backoff_delay: u32,
    action: Action,
    state: State,
    slow_to_start: bool,
    slow_to_stop: bool,
    chain_crashing: bool,
}

#[repr(C)]
pub struct Counters {
    one: u32,
    three: u32,
    total: u32,
}

#[derive(Default)]
pub struct Supervisor {
    counter: RunnerCounter,
    quick_exits: u32,
    backoff: Option<(u32, u32)>,
}

impl Supervisor {
    pub fn reset_backoff(&mut self) {
        self.quick_exits = 0;
        self.backoff = None;
    }

    pub fn observe(&mut self, input: Observation) -> Decision {
        let mut decision = Decision {
            quick_exits: 0,
            backoff_delay: 0,
            action: Action::None,
            state: State::Unchanged,
            slow_to_start: false,
            slow_to_stop: false,
            chain_crashing: self.counter.total > CHAIN_THRESHOLD,
        };
        let stopped = if input.runner_running {
            decision.slow_to_stop = input.stop_requested != 0
                && input.now.wrapping_sub(input.stop_requested) > SLOW_THRESHOLD;
            decision.slow_to_start =
                !input.online && input.now.wrapping_sub(input.start_requested) > SLOW_THRESHOLD;
            if !input.online && !decision.slow_to_start {
                decision.state = State::Running;
                false
            } else {
                input.stopped
            }
        } else {
            if !input.stopped {
                let expected_exit = input.stop_requested != 0
                    || input.patch_shutdown
                    || input.now.wrapping_sub(input.start_requested) >= input.stable_run;
                if expected_exit {
                    self.reset_backoff();
                } else {
                    self.quick_exits = self.quick_exits.saturating_add(1);
                    if self.quick_exits > 1 {
                        let factor = 1 << (self.quick_exits - 2).min(16);
                        let limit = input.backoff_max.max(input.backoff_base);
                        let delay = input.backoff_base.saturating_mul(factor).min(limit);
                        self.backoff = Some((input.now, delay));
                        decision.quick_exits = self.quick_exits;
                        decision.backoff_delay = delay;
                    }
                }
            }
            decision.state = State::Stopped;
            true
        };

        if stopped {
            let waiting = self
                .backoff
                .is_some_and(|(since, delay)| input.now.wrapping_sub(since) < delay);
            if input.service_active
                && input.shard_autostart
                && !input.ignores_shard_orders
                && !input.patch_shutdown
                && !waiting
            {
                decision.action = Action::Start;
            }
        } else if (input.service_inactive || input.patch_shutdown) && input.stop_requested == 0 {
            decision.action = Action::Stop;
        }
        self.counter.sample(input.runner_starts);
        decision
    }

    pub fn counters(&self) -> Counters {
        let [one, two, three, ..] = self.counter.slots;
        Counters {
            one,
            three: one.wrapping_add(two).wrapping_add(three),
            total: self.counter.total,
        }
    }

    pub fn roll_counter(&mut self) {
        self.counter.roll();
    }

    pub fn reset_counter(&mut self) {
        self.counter.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(now: u32, stopped: bool) -> Observation {
        Observation {
            now,
            start_requested: now.wrapping_sub(1),
            stop_requested: 0,
            stable_run: 60,
            backoff_base: 2,
            backoff_max: 5,
            runner_starts: 0,
            stopped,
            online: false,
            runner_running: false,
            service_active: true,
            service_inactive: false,
            shard_autostart: true,
            ignores_shard_orders: false,
            patch_shutdown: false,
        }
    }

    #[test]
    fn restart_delay_doubles_caps_and_resets() {
        let mut monitor = Supervisor::default();
        assert_eq!(
            monitor.observe(observation(100, false)).action,
            Action::Start
        );
        assert_eq!(monitor.observe(observation(101, false)).backoff_delay, 2);
        assert_eq!(monitor.observe(observation(102, true)).action, Action::None);
        assert_eq!(
            monitor.observe(observation(103, true)).action,
            Action::Start
        );
        assert_eq!(monitor.observe(observation(104, false)).backoff_delay, 4);
        assert_eq!(monitor.observe(observation(109, false)).backoff_delay, 5);
        let mut expected_stop = observation(115, false);
        expected_stop.stop_requested = 114;
        monitor.observe(expected_stop);
        assert_eq!(monitor.observe(observation(116, false)).quick_exits, 0);
    }

    #[test]
    fn supervises_start_stop_and_slow_runner() {
        let mut monitor = Supervisor::default();
        let mut input = observation(101, true);
        input.runner_running = true;
        input.service_active = false;
        input.service_inactive = true;
        let decision = monitor.observe(input);
        assert_eq!(decision.state, State::Running);
        assert_eq!(decision.action, Action::Stop);
        let mut input = observation(200, false);
        input.online = true;
        input.runner_running = true;
        input.stop_requested = 100;
        input.patch_shutdown = true;
        let decision = monitor.observe(input);
        assert!(decision.slow_to_stop);
        assert_eq!(decision.action, Action::None);
    }

    #[test]
    fn runner_counter_keeps_baseline_through_rolls_and_resets() {
        let mut monitor = Supervisor::default();
        monitor.counter.sample(10);
        monitor.counter.sample(16);
        assert_eq!(monitor.counters().total, 6);
        monitor.roll_counter();
        assert_eq!(monitor.counters().one, 0);
        assert_eq!(monitor.counters().three, 6);
        monitor.reset_counter();
        monitor.counter.sample(17);
        assert_eq!(monitor.counters().total, 1);
        monitor.counter.sample(1);
        assert_eq!(monitor.counters().total, 1);
        for _ in 0..COUNTER_SLOTS {
            monitor.roll_counter();
        }
        assert_eq!(monitor.counters().total, 0);
    }
}
