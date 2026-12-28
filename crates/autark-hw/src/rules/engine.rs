//! The rules as a state machine: from what the machine reads now, what to change. It touches nothing and reads no clock,
//! so it decides the same on a fake machine as on a real one.
//!
//! The daemon calls [`Engine::step`] every 5 seconds and on every change (a lock, the charger, an edited file), carries
//! the actions out before it takes the next readings, and calls [`Engine::release`] before sleep and on the way out. A
//! rule whose action failed goes in [`Readings::unavailable`] until it can be tried again. What it has been told to
//! change it keeps renewing until it is told to put it back, or to let go of it ([`Action::LetGo`]).
//!
//! What wins, highest first: a rule that can't run or whose switch is off; the person changing by hand what a rule had
//! set (the rule is paused until its reason has passed, or its switch is turned off and on; the CPU cap's reason never
//! passes, so only its switch); the rule's own condition. No two rules write the same setting.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use super::config::Config;
use super::{Rule, State, Status};

/// What the machine reads now. `None` is something that can't be read.
#[derive(Clone, Debug, Default)]
pub struct Readings {
    /// The processor package's temperature, in degrees.
    pub temperature: Option<f64>,
    pub plugged_in: bool,
    pub locked: bool,
    /// Nothing has been typed or moved for [`Config::idle_minutes`].
    pub idle: bool,
    /// `some avg10` of `/proc/pressure/memory`.
    pub pressure: Option<f64>,
    pub cooler_boost: Option<bool>,
    /// The long-term package power limit in force, in watts: the lowest, where there are several.
    pub cpu_cap: Option<u32>,
    /// Whether the keyboard backlight the kernel offers reads off.
    pub keyboard_dark: Option<bool>,
    /// Rules that can't run, and why, as the page says it.
    pub unavailable: Vec<(Rule, String)>,
}

/// Something for the daemon to change. `false` or `None` puts back what was there before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    CoolerBoost(bool),
    /// The long-term package power limit, in watts.
    CpuCap(Option<u32>),
    /// Both keyboard lights: the kernel's backlight and the RGB one.
    KeyboardDark(bool),
    /// The background slices' share of the processor, and a ceiling on the memory they may take (`MemoryHigh`).
    SlowBackground(bool),
    /// The person changed by hand what this rule had set: stop holding it, and put nothing back over what they chose.
    /// Of the keyboard only the backlight can be changed so as to be seen, so its RGB light is still to be put back.
    LetGo(Rule),
}

/// Cooler Boost goes by the average temperature over this long, and goes off after this long cool.
const BOOST_AVERAGE: Duration = Duration::from_secs(30);
const BOOST_COOL: Duration = Duration::from_secs(3 * 60);

/// The CPU cap's steps, in watts: it rests at the first, the chip's base power.
const CAPS: [u32; 3] = [45, 35, 25];
/// A step down after this long at the ceiling; a step up after this long this many degrees under it.
const STEP_DOWN: Duration = Duration::from_secs(60);
const STEP_UP: Duration = Duration::from_secs(5 * 60);
const UNDER_CEILING: f64 = 10.0;

/// Memory pressure that slows background work once it has lasted, and the lower one that lets it go.
const PRESSED_AT: f64 = 20.0;
const PRESSED_FOR: Duration = Duration::from_secs(10);
const EASED_AT: f64 = 10.0;
const EASED_FOR: Duration = Duration::from_secs(2 * 60);

/// Since when something has held without a break.
#[derive(Default)]
struct Timer(Option<Instant>);

impl Timer {
    /// Whether it has held for `long`, told whether it `holds` at `now`.
    fn passed(&mut self, holds: bool, now: Instant, long: Duration) -> bool {
        if !holds {
            self.0 = None;
            return false;
        }
        now.duration_since(*self.0.get_or_insert(now)) >= long
    }
}

/// A condition with a way in and a way out of its own, so that it doesn't flicker between them.
#[derive(Default)]
struct Latch {
    set: bool,
    turning: Timer,
}

impl Latch {
    /// Turns over once `turns` (the reason to be other than it is) has held for `long`.
    fn update(&mut self, now: Instant, turns: bool, long: Duration) -> bool {
        if self.turning.passed(turns, now, long) {
            self.set = !self.set;
            self.turning = Timer::default();
        }
        self.set
    }
}

/// What to do about a setting that is on or off.
#[derive(Clone, Copy)]
enum Turn {
    On,
    PutBack,
    LetGo,
}

impl Turn {
    fn action(self, rule: Rule, set: fn(bool) -> Action) -> Action {
        match self {
            Self::On => set(true),
            Self::PutBack => set(false),
            Self::LetGo => Action::LetGo(rule),
        }
    }
}

/// What the engine has done about a setting that is on or off.
#[derive(Default)]
struct Hold {
    /// Since when the engine has had it changed.
    since: Option<Instant>,
    /// The person changed it by hand: left alone until the reason for the rule has passed.
    paused: bool,
}

impl Hold {
    fn turn(&mut self, now: Instant, allowed: bool, wanted: bool, by_hand: bool) -> Option<Turn> {
        if by_hand {
            // It is theirs now: nothing is put back, even if the rule stops at the same moment.
            let held = self.since.take().is_some();
            self.paused = allowed && wanted;
            return held.then_some(Turn::LetGo);
        }
        if !allowed || !wanted {
            self.paused = false;
            return self.since.take().map(|_| Turn::PutBack);
        }
        if self.paused || self.since.is_some() {
            return None;
        }
        self.since = Some(now);
        Some(Turn::On)
    }
}

/// What the engine has done about the CPU cap.
#[derive(Default)]
struct Cap {
    /// Which of [`CAPS`] the temperature has brought it to.
    step: usize,
    /// What the engine has it set to.
    held: Option<u32>,
    /// The limit that was in force when the engine first set it. It never asks for that much or more.
    before: Option<u32>,
    paused: bool,
    at_ceiling: Timer,
    under_it: Timer,
    /// Since when it has been below its resting step.
    lowered: Option<Instant>,
}

impl Cap {
    fn turn(
        &mut self,
        now: Instant,
        allowed: bool,
        config: &Config,
        readings: &Readings,
    ) -> Option<Action> {
        // Theirs now, whether or not the rule may still run.
        if self.held.is_some() && readings.cpu_cap.is_some() && readings.cpu_cap != self.held {
            *self = Self {
                paused: allowed,
                ..Self::default()
            };
            return Some(Action::LetGo(Rule::Cooler));
        }
        if !allowed {
            return std::mem::take(self).held.map(|_| Action::CpuCap(None));
        }
        if self.paused {
            return None;
        }
        let ceiling = f64::from(config.ceiling);
        let hot = readings.temperature.is_some_and(|t| t >= ceiling);
        let cool = readings
            .temperature
            .is_some_and(|t| t <= ceiling - UNDER_CEILING);
        if self.at_ceiling.passed(hot, now, STEP_DOWN) && self.step + 1 < CAPS.len() {
            self.step += 1;
            self.at_ceiling = Timer(Some(now));
        }
        if self.under_it.passed(cool, now, STEP_UP) && self.step > 0 {
            self.step -= 1;
            self.under_it = Timer(Some(now));
        }
        self.lowered = (self.step > 0).then(|| self.lowered.unwrap_or(now));
        let cap = CAPS[self.step];
        // A lower limit that someone else set stays: a step that reaches it gives back what was there.
        let limit = if self.held.is_some() {
            self.before
        } else {
            readings.cpu_cap
        };
        let want = limit.is_none_or(|limit| cap < limit).then_some(cap);
        if want == self.held {
            return None;
        }
        if self.held.is_none() {
            self.before = readings.cpu_cap;
        }
        self.held = want;
        Some(Action::CpuCap(want))
    }
}

/// How a rule stood at a step, on the engine's clock.
enum Standing {
    Off,
    Waiting,
    On(Instant),
    Paused,
    Unavailable(String),
}

fn standing(why: Option<&str>, switch: bool, paused: bool, since: Option<Instant>) -> Standing {
    match why {
        Some(why) => Standing::Unavailable(why.to_owned()),
        None if !switch => Standing::Off,
        None if paused => Standing::Paused,
        None => since.map_or(Standing::Waiting, Standing::On),
    }
}

#[derive(Default)]
pub struct Engine {
    /// The last half minute of temperatures, oldest first.
    temperatures: VecDeque<(Instant, f64)>,
    hot: Latch,
    boost: Hold,
    cap: Cap,
    keyboard: Hold,
    pressed: Latch,
    background: Hold,
    standings: Vec<(Rule, Standing)>,
    /// Each rule's "on since" on the wall clock as first said, with the moment it is about.
    said: BTreeMap<Rule, (Instant, u64)>,
}

impl Engine {
    pub fn new() -> Self {
        Self::default()
    }

    /// What to change, given what the machine reads at `now`.
    pub fn step(&mut self, now: Instant, config: &Config, readings: &Readings) -> Vec<Action> {
        let why = |rule| {
            readings
                .unavailable
                .iter()
                .find(|(of, _)| *of == rule)
                .map(|(_, why)| why.as_str())
        };
        let allowed = |switch: bool, rule| switch && why(rule).is_none();
        let mut actions = Vec::new();

        let hot = self.too_hot(now, config, readings);
        // On already when the rule wants it is the person's doing too.
        let by_hand = if self.boost.since.is_some() {
            readings.cooler_boost == Some(false)
        } else {
            hot && readings.cooler_boost == Some(true)
        };
        let turn = self
            .boost
            .turn(now, allowed(config.boost, Rule::Boost), hot, by_hand);
        actions.extend(turn.map(|turn| turn.action(Rule::Boost, Action::CoolerBoost)));

        let may = allowed(config.cooler, Rule::Cooler);
        actions.extend(self.cap.turn(now, may, config, readings));

        // No `theirs` here: the backlight can read off while the RGB light is on.
        let by_hand = self.keyboard.since.is_some() && readings.keyboard_dark == Some(false);
        let turn = self.keyboard.turn(
            now,
            allowed(config.keyboard_idle, Rule::KeyboardIdle),
            readings.locked || readings.idle,
            by_hand,
        );
        actions.extend(turn.map(|turn| turn.action(Rule::KeyboardIdle, Action::KeyboardDark)));

        let pressed = self.under_pressure(now, readings.pressure);
        let may = allowed(config.background, Rule::Background);
        let turn = self.background.turn(now, may, pressed, false);
        actions.extend(turn.map(|turn| turn.action(Rule::Background, Action::SlowBackground)));

        let hold = |rule, switch, hold: &Hold| {
            (rule, standing(why(rule), switch, hold.paused, hold.since))
        };
        let lowered = self.cap.lowered.filter(|_| self.cap.held.is_some());
        self.standings = vec![
            hold(Rule::Boost, config.boost, &self.boost),
            (
                Rule::Cooler,
                standing(why(Rule::Cooler), config.cooler, self.cap.paused, lowered),
            ),
            hold(Rule::KeyboardIdle, config.keyboard_idle, &self.keyboard),
            hold(Rule::Background, config.background, &self.background),
        ];
        actions
    }

    /// Whether the processor is hot enough, on the charger, for Cooler Boost.
    fn too_hot(&mut self, now: Instant, config: &Config, readings: &Readings) -> bool {
        let Some(temperature) = readings.temperature else {
            self.temperatures.clear();
            self.hot = Latch::default();
            return false;
        };
        self.temperatures.push_back((now, temperature));
        let old = |at: Instant| now.duration_since(at) >= BOOST_AVERAGE;
        while self.temperatures.get(1).is_some_and(|&(at, _)| old(at)) {
            self.temperatures.pop_front();
        }
        if !readings.plugged_in {
            self.hot = Latch::default();
            return false;
        }
        // Not until there is half a minute to average.
        if !self.temperatures.front().is_some_and(|&(at, _)| old(at)) {
            return self.hot.set;
        }
        // Each reading counts for the time since the one before it, as far back as half a minute.
        let age = |at: Instant| now.duration_since(at).min(BOOST_AVERAGE).as_secs_f64();
        let pairs = self.temperatures.iter().zip(self.temperatures.iter().skip(1));
        let sum: f64 = pairs
            .map(|(&(before, _), &(at, t))| t * (age(before) - age(at)))
            .sum();
        let average = sum / BOOST_AVERAGE.as_secs_f64();
        let (turns, long) = if self.hot.set {
            (average <= f64::from(config.boost_off), BOOST_COOL)
        } else {
            (average >= f64::from(config.boost_on), Duration::ZERO)
        };
        self.hot.update(now, turns, long)
    }

    /// Whether memory is short enough to slow background work.
    fn under_pressure(&mut self, now: Instant, pressure: Option<f64>) -> bool {
        let Some(pressure) = pressure else {
            self.pressed = Latch::default();
            return false;
        };
        let (turns, long) = if self.pressed.set {
            (pressure < EASED_AT, EASED_FOR)
        } else {
            (pressure >= PRESSED_AT, PRESSED_FOR)
        };
        self.pressed.update(now, turns, long)
    }

    /// Puts everything back and forgets every timer and pause.
    pub fn release(&mut self) -> Vec<Action> {
        let was = std::mem::take(self);
        [
            was.boost.since.map(|_| Action::CoolerBoost(false)),
            was.cap.held.map(|_| Action::CpuCap(None)),
            was.keyboard.since.map(|_| Action::KeyboardDark(false)),
            was.background.since.map(|_| Action::SlowBackground(false)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// How each rule stood at the last step. `now` and `unix` are the same moment on the two clocks.
    pub fn state(&mut self, now: Instant, unix: u64) -> State {
        let said = &mut self.said;
        let mut status = |rule: Rule, standing: &Standing| match standing {
            Standing::Off => Status::Off,
            Standing::Waiting => Status::Waiting,
            Standing::On(at) => {
                let since = match said.get(&rule) {
                    Some(&(same, since)) if same == *at => since,
                    _ => unix.saturating_sub(now.duration_since(*at).as_secs()),
                };
                said.insert(rule, (*at, since));
                Status::On { since }
            }
            Standing::Paused => Status::Paused,
            Standing::Unavailable(why) => Status::Unavailable(why.clone()),
        };
        State(
            self.standings
                .iter()
                .map(|(rule, standing)| (*rule, status(*rule, standing)))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Action::{CoolerBoost, CpuCap, KeyboardDark, LetGo, SlowBackground};
    use super::*;

    const UNIX: u64 = 1_766_934_000;
    /// What the machine's cap reads when nobody holds it.
    const FIRMWARE_CAP: u32 = 120;

    /// The engine on a fake machine and a fake clock, which does what it is told.
    struct Fake {
        engine: Engine,
        config: Config,
        readings: Readings,
        start: Instant,
        seconds: u64,
        /// The cap that was there when it was first held, as the helper keeps it.
        prior: Option<u32>,
    }

    impl Fake {
        /// A cool laptop on the charger, in use, with only `rule` switched on.
        fn with(rule: Rule) -> Self {
            Self {
                engine: Engine::new(),
                config: Config {
                    boost: rule == Rule::Boost,
                    cooler: rule == Rule::Cooler,
                    keyboard_idle: rule == Rule::KeyboardIdle,
                    background: rule == Rule::Background,
                    ..Config::default()
                },
                readings: Readings {
                    temperature: Some(60.0),
                    plugged_in: true,
                    pressure: Some(0.0),
                    cooler_boost: Some(false),
                    cpu_cap: Some(FIRMWARE_CAP),
                    keyboard_dark: Some(false),
                    ..Readings::default()
                },
                start: Instant::now(),
                seconds: 0,
                prior: None,
            }
        }

        fn now(&self) -> Instant {
            self.start + Duration::from_secs(self.seconds)
        }

        fn carry_out(&mut self, actions: &[Action]) {
            for action in actions {
                match *action {
                    CoolerBoost(on) => self.readings.cooler_boost = Some(on),
                    CpuCap(Some(cap)) => {
                        let there = self.readings.cpu_cap.unwrap_or(FIRMWARE_CAP);
                        let prior = *self.prior.get_or_insert(there);
                        assert!(cap <= prior, "the helper refuses {cap} W over {prior} W");
                        self.readings.cpu_cap = Some(cap);
                    }
                    CpuCap(None) => {
                        self.readings.cpu_cap = Some(self.prior.take().unwrap_or(FIRMWARE_CAP));
                    }
                    KeyboardDark(dark) => self.readings.keyboard_dark = Some(dark),
                    LetGo(Rule::Cooler) => self.prior = None,
                    SlowBackground(_) | LetGo(_) => {}
                }
            }
        }

        fn step(&mut self) -> Vec<Action> {
            let actions = self
                .engine
                .step(self.now(), &self.config, &self.readings);
            self.carry_out(&actions);
            actions
        }

        /// A step every 5 seconds for this long: what was done, and how long after now.
        fn run(&mut self, seconds: u64) -> Vec<(u64, Action)> {
            let mut done = Vec::new();
            for after in (5..=seconds).step_by(5) {
                self.seconds += 5;
                done.extend(self.step().into_iter().map(|action| (after, action)));
            }
            done
        }

        fn at_temperature(&mut self, degrees: f64, seconds: u64) -> Vec<(u64, Action)> {
            self.readings.temperature = Some(degrees);
            self.run(seconds)
        }

        fn status(&mut self, rule: Rule) -> Status {
            self.engine.state(self.now(), UNIX + self.seconds).0[&rule].clone()
        }

        fn since(&self, after: u64) -> Status {
            Status::On { since: UNIX + after }
        }
    }

    /// Boost on: after the first step and 30 seconds of 92 degrees.
    fn boosting() -> Fake {
        let mut fake = Fake::with(Rule::Boost);
        fake.readings.temperature = Some(92.0);
        assert_eq!(fake.step(), []);
        assert_eq!(fake.run(30), [(30, CoolerBoost(true))]);
        fake
    }

    #[test]
    fn cooler_boost_comes_on_when_half_a_minute_has_averaged_hot() {
        let mut fake = Fake::with(Rule::Boost);
        fake.step();
        assert_eq!(fake.status(Rule::Boost), Status::Waiting);
        // A spike is not half a minute of heat.
        assert_eq!(fake.at_temperature(99.0, 5), []);
        assert_eq!(fake.at_temperature(60.0, 60), []);
        // Just under, for as long as you like.
        assert_eq!(fake.at_temperature(87.0, 300), []);
        // 87 and 90 average 88 once a third of the half minute is at 90.
        assert_eq!(fake.at_temperature(90.0, 60), [(10, CoolerBoost(true))]);
        let since = fake.since(375);
        assert_eq!(fake.status(Rule::Boost), since);
    }

    #[test]
    fn readings_taken_close_together_do_not_weigh_more() {
        let mut fake = Fake::with(Rule::Boost);
        fake.step();
        assert_eq!(fake.at_temperature(87.0, 60), []);
        // A burst of events: many readings, no time.
        fake.readings.temperature = Some(99.0);
        for _ in 0..20 {
            assert_eq!(fake.step(), []);
        }
    }

    #[test]
    fn a_rule_keeps_the_time_it_first_said_it_came_on() {
        let mut fake = boosting();
        let since = fake.since(30);
        assert_eq!(fake.status(Rule::Boost), since);
        fake.run(5);
        // The two clocks round differently, or the wall clock is set.
        for unix in [UNIX + 36, UNIX + 3600] {
            let state = fake.engine.state(fake.now(), unix);
            assert_eq!(state.0[&Rule::Boost], since);
        }
        // Off and on again is a new time.
        fake.readings.plugged_in = false;
        fake.run(5);
        fake.readings.plugged_in = true;
        fake.run(5);
        let again = fake.since(45);
        assert_eq!(fake.status(Rule::Boost), again);
    }

    #[test]
    fn cooler_boost_waits_a_full_half_minute_after_a_start() {
        let mut fake = Fake::with(Rule::Boost);
        fake.readings.temperature = Some(95.0);
        assert_eq!(fake.step(), []);
        assert_eq!(fake.run(25), []);
        assert_eq!(fake.run(5), [(5, CoolerBoost(true))]);
    }

    #[test]
    fn cooler_boost_goes_off_after_three_minutes_cool_and_not_between() {
        let mut fake = boosting();
        // Between the two numbers nothing changes.
        assert_eq!(fake.at_temperature(80.0, 600), []);
        // Nearly three minutes cool, then warm again: the three minutes start over.
        assert_eq!(fake.at_temperature(70.0, 170), []);
        assert_eq!(fake.at_temperature(82.0, 60), []);
        // The average gets to 75 some seconds after the reading does.
        let done = fake.at_temperature(70.0, 300);
        assert_eq!(done, [(200, CoolerBoost(false))]);
        assert_eq!(fake.status(Rule::Boost), Status::Waiting);
    }

    #[test]
    fn the_charger_pulled_stops_cooler_boost_at_once() {
        let mut fake = boosting();
        fake.readings.plugged_in = false;
        assert_eq!(fake.step(), [CoolerBoost(false)]);
        assert_eq!(fake.run(600), []);
        // Back on the charger and still hot.
        fake.readings.plugged_in = true;
        assert_eq!(fake.run(5), [(5, CoolerBoost(true))]);
    }

    #[test]
    fn a_temperature_that_cannot_be_read_stops_cooler_boost() {
        let mut fake = boosting();
        fake.readings.temperature = None;
        assert_eq!(fake.step(), [CoolerBoost(false)]);
        // And it wants its half minute again.
        assert_eq!(fake.at_temperature(95.0, 30), []);
        assert_eq!(fake.run(5), [(5, CoolerBoost(true))]);
    }

    #[test]
    fn a_change_by_hand_pauses_the_rule_until_its_reason_has_passed() {
        let mut fake = boosting();
        fake.readings.cooler_boost = Some(false);
        assert_eq!(fake.run(600), [(5, LetGo(Rule::Boost))]);
        assert_eq!(fake.status(Rule::Boost), Status::Paused);
        assert_eq!(fake.engine.release(), []);
        let mut fake = boosting();
        fake.readings.cooler_boost = Some(false);
        fake.run(600);
        // It cools: the pause is over, and the next heat is the rule's again.
        assert_eq!(fake.at_temperature(60.0, 300), []);
        assert_eq!(fake.status(Rule::Boost), Status::Waiting);
        assert_eq!(fake.at_temperature(95.0, 60).len(), 1);
    }

    #[test]
    fn a_change_by_hand_is_let_go_even_when_the_rule_stops_at_the_same_moment() {
        let mut fake = boosting();
        fake.readings.cooler_boost = Some(false);
        fake.readings.plugged_in = false;
        assert_eq!(fake.step(), [LetGo(Rule::Boost)]);
        assert_eq!(fake.status(Rule::Boost), Status::Waiting);

        let mut fake = boosting();
        fake.readings.cooler_boost = Some(false);
        fake.config.boost = false;
        assert_eq!(fake.step(), [LetGo(Rule::Boost)]);

        let mut fake = Fake::with(Rule::Cooler);
        fake.step();
        fake.readings.cpu_cap = Some(100);
        fake.config.cooler = false;
        assert_eq!(fake.step(), [LetGo(Rule::Cooler)]);
        assert_eq!(fake.status(Rule::Cooler), Status::Off);

        let mut fake = Fake::with(Rule::KeyboardIdle);
        fake.readings.locked = true;
        fake.step();
        fake.readings.keyboard_dark = Some(false);
        fake.readings.locked = false;
        assert_eq!(fake.step(), [LetGo(Rule::KeyboardIdle)]);
    }

    #[test]
    fn a_switch_turned_off_and_on_ends_a_pause() {
        let mut fake = boosting();
        fake.readings.cooler_boost = Some(false);
        fake.run(5);
        fake.config.boost = false;
        assert_eq!(fake.step(), []);
        assert_eq!(fake.status(Rule::Boost), Status::Off);
        fake.config.boost = true;
        assert_eq!(fake.step(), [CoolerBoost(true)]);
    }

    #[test]
    fn what_the_person_switched_on_is_neither_taken_over_nor_switched_off() {
        let mut fake = Fake::with(Rule::Boost);
        fake.readings.cooler_boost = Some(true);
        assert_eq!(fake.at_temperature(95.0, 60), []);
        assert_eq!(fake.status(Rule::Boost), Status::Paused);
        assert_eq!(fake.at_temperature(60.0, 600), []);
        assert_eq!(fake.engine.release(), []);
    }

    #[test]
    fn a_rule_switched_off_or_unable_to_run_puts_back_what_it_set() {
        let mut fake = boosting();
        fake.config.boost = false;
        assert_eq!(fake.step(), [CoolerBoost(false)]);

        let mut fake = boosting();
        fake.readings.unavailable = vec![(Rule::Boost, "No helper.".into())];
        assert_eq!(fake.step(), [CoolerBoost(false)]);
        assert_eq!(fake.run(60), []);
        assert_eq!(
            fake.status(Rule::Boost),
            Status::Unavailable("No helper.".into())
        );
        // The page says why even of a rule that is switched off.
        fake.config.boost = false;
        fake.step();
        assert_eq!(
            fake.status(Rule::Boost),
            Status::Unavailable("No helper.".into())
        );
    }

    #[test]
    fn sleep_puts_everything_back_and_starts_the_timers_over() {
        let mut fake = boosting();
        fake.config = Config::default();
        fake.readings.locked = true;
        fake.readings.pressure = Some(50.0);
        fake.run(10);
        fake.run(5);
        assert_eq!(
            fake.engine.release(),
            [
                CoolerBoost(false),
                CpuCap(None),
                KeyboardDark(false),
                SlowBackground(false)
            ]
        );
        assert_eq!(fake.engine.release(), []);
        fake.carry_out(&[CoolerBoost(false), CpuCap(None), KeyboardDark(false)]);
        // Hours later, still hot: half a minute again, not at once.
        fake.seconds += 7200;
        let done = fake.step();
        assert_eq!(done, [CpuCap(Some(45)), KeyboardDark(true)]);
        assert_eq!(
            fake.run(30),
            [(10, SlowBackground(true)), (30, CoolerBoost(true))]
        );
    }

    #[test]
    fn the_cpu_cap_rests_at_45_watts_and_steps_down_while_at_the_ceiling() {
        let mut fake = Fake::with(Rule::Cooler);
        // Charger or not.
        fake.readings.plugged_in = false;
        assert_eq!(fake.step(), [CpuCap(Some(45))]);
        assert_eq!(fake.status(Rule::Cooler), Status::Waiting);
        assert_eq!(fake.at_temperature(89.0, 600), []);
        // A minute at the ceiling for each step, and there are two.
        assert_eq!(
            fake.at_temperature(90.0, 600),
            [(65, CpuCap(Some(35))), (125, CpuCap(Some(25)))]
        );
        let since = fake.since(665);
        assert_eq!(fake.status(Rule::Cooler), since);
        // Warm, but neither at the ceiling nor well under it: it stays.
        assert_eq!(fake.at_temperature(85.0, 900), []);
        // Five minutes well under it for each step back up.
        assert_eq!(
            fake.at_temperature(80.0, 900),
            [(305, CpuCap(Some(35))), (605, CpuCap(Some(45)))]
        );
        assert_eq!(fake.status(Rule::Cooler), Status::Waiting);
    }

    #[test]
    fn a_minute_at_the_ceiling_has_to_be_unbroken() {
        let mut fake = Fake::with(Rule::Cooler);
        fake.step();
        for _ in 0..5 {
            assert_eq!(fake.at_temperature(95.0, 55), []);
            assert_eq!(fake.at_temperature(88.0, 5), []);
        }
    }

    #[test]
    fn a_cap_the_person_set_lower_is_not_raised() {
        let mut fake = Fake::with(Rule::Cooler);
        fake.readings.cpu_cap = Some(30);
        assert_eq!(fake.step(), []);
        assert_eq!(fake.status(Rule::Cooler), Status::Waiting);
        // A minute at the ceiling: 35 would raise it, so nothing is done and the rule isn't acting.
        assert_eq!(fake.at_temperature(95.0, 90), []);
        assert_eq!(fake.status(Rule::Cooler), Status::Waiting);
        // Only the step that is lower still is taken.
        assert_eq!(fake.run(60), [(35, CpuCap(Some(25)))]);
        // On the way back the next step would pass their 30 W: what they had goes back instead.
        assert_eq!(fake.at_temperature(80.0, 900), [(305, CpuCap(None))]);
        assert_eq!(fake.readings.cpu_cap, Some(30));
        assert_eq!(fake.status(Rule::Cooler), Status::Waiting);
        assert_eq!(fake.engine.release(), []);
    }

    #[test]
    fn a_step_that_only_reaches_the_persons_limit_puts_it_back() {
        let mut fake = Fake::with(Rule::Cooler);
        fake.readings.cpu_cap = Some(35);
        assert_eq!(fake.step(), []);
        assert_eq!(fake.at_temperature(95.0, 200), [(125, CpuCap(Some(25)))]);
        assert_eq!(fake.at_temperature(80.0, 400), [(305, CpuCap(None))]);
    }

    #[test]
    fn a_cap_changed_by_hand_is_left_until_the_switch_is_turned_off_and_on() {
        let mut fake = Fake::with(Rule::Cooler);
        fake.step();
        fake.readings.cpu_cap = Some(100);
        assert_eq!(fake.at_temperature(95.0, 600), [(5, LetGo(Rule::Cooler))]);
        assert_eq!(fake.status(Rule::Cooler), Status::Paused);
        assert_eq!(fake.at_temperature(60.0, 600), []);
        assert_eq!(fake.status(Rule::Cooler), Status::Paused);
        fake.config.cooler = false;
        assert_eq!(fake.step(), []);
        fake.config.cooler = true;
        assert_eq!(fake.step(), [CpuCap(Some(45))]);
    }

    #[test]
    fn what_cannot_be_read_is_neither_a_change_by_hand_nor_heat() {
        let mut fake = Fake::with(Rule::Cooler);
        fake.step();
        fake.readings.cpu_cap = None;
        fake.readings.temperature = None;
        assert_eq!(fake.run(600), []);
        assert_eq!(fake.status(Rule::Cooler), Status::Waiting);
    }

    #[test]
    fn the_cap_goes_when_its_switch_does() {
        let mut fake = Fake::with(Rule::Cooler);
        fake.step();
        fake.config.cooler = false;
        assert_eq!(fake.step(), [CpuCap(None)]);
        assert_eq!(fake.step(), []);
        assert_eq!(fake.status(Rule::Cooler), Status::Off);
    }

    #[test]
    fn the_keyboard_is_dark_while_locked_or_idle() {
        let mut fake = Fake::with(Rule::KeyboardIdle);
        assert_eq!(fake.step(), []);
        fake.readings.idle = true;
        assert_eq!(fake.step(), [KeyboardDark(true)]);
        let since = fake.since(0);
        assert_eq!(fake.status(Rule::KeyboardIdle), since);
        // Locked as well, then back at the keys but not unlocked: it stays dark.
        fake.readings.locked = true;
        assert_eq!(fake.step(), []);
        fake.readings.idle = false;
        assert_eq!(fake.run(60), []);
        fake.readings.locked = false;
        assert_eq!(fake.step(), [KeyboardDark(false)]);
        assert_eq!(fake.status(Rule::KeyboardIdle), Status::Waiting);
    }

    #[test]
    fn a_keyboard_lit_by_hand_at_the_lock_screen_is_left_lit() {
        let mut fake = Fake::with(Rule::KeyboardIdle);
        fake.readings.locked = true;
        fake.step();
        fake.readings.keyboard_dark = Some(false);
        assert_eq!(fake.run(60), [(5, LetGo(Rule::KeyboardIdle))]);
        assert_eq!(fake.status(Rule::KeyboardIdle), Status::Paused);
        fake.readings.locked = false;
        assert_eq!(fake.step(), []);
        assert_eq!(fake.status(Rule::KeyboardIdle), Status::Waiting);
    }

    #[test]
    fn a_dark_backlight_does_not_keep_the_rgb_light_on() {
        // The kernel's backlight and the RGB light are two things: one reading off says nothing of the other.
        let mut fake = Fake::with(Rule::KeyboardIdle);
        fake.readings.keyboard_dark = Some(true);
        fake.readings.locked = true;
        assert_eq!(fake.step(), [KeyboardDark(true)]);
    }

    #[test]
    fn background_work_is_slowed_under_pressure_and_let_go_when_it_has_eased() {
        let mut fake = Fake::with(Rule::Background);
        fake.step();
        fake.readings.pressure = Some(20.0);
        assert_eq!(fake.run(10), []);
        fake.readings.pressure = Some(19.0);
        assert_eq!(fake.run(5), []);
        fake.readings.pressure = Some(35.0);
        assert_eq!(fake.run(60), [(15, SlowBackground(true))]);
        let since = fake.since(30);
        assert_eq!(fake.status(Rule::Background), since);
        // Between the two, and two minutes short of easing: still slowed.
        fake.readings.pressure = Some(10.0);
        assert_eq!(fake.run(600), []);
        fake.readings.pressure = Some(9.0);
        assert_eq!(fake.run(115), []);
        fake.readings.pressure = Some(12.0);
        assert_eq!(fake.run(5), []);
        fake.readings.pressure = Some(2.0);
        assert_eq!(fake.run(300), [(125, SlowBackground(false))]);
    }

    #[test]
    fn pressure_that_cannot_be_read_lets_background_work_go() {
        let mut fake = Fake::with(Rule::Background);
        fake.readings.pressure = Some(50.0);
        fake.step();
        fake.run(10);
        fake.readings.pressure = None;
        assert_eq!(fake.step(), [SlowBackground(false)]);
    }

    #[test]
    fn the_memory_warning_is_not_the_engines() {
        let mut fake = Fake::with(Rule::Background);
        fake.step();
        let state = fake.engine.state(fake.now(), UNIX);
        assert_eq!(
            state.0.keys().copied().collect::<Vec<_>>(),
            [Rule::Boost, Rule::Cooler, Rule::KeyboardIdle, Rule::Background]
        );
    }
}
