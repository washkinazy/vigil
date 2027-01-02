//! Deterministic idle policy, configuration, and local control protocol.
mod config;
mod steps;

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub use steps::{StepPolicy, StepState, StepStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Display,
    Lock,
    Suspend,
}
pub const ACTIONS: [Action; 3] = [Action::Display, Action::Lock, Action::Suspend];

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub timeouts: Timeouts,
    pub activity: ActivityConfig,
    pub commands: Commands,
    pub session: SessionConfig,
    pub steps: Vec<IdleStep>,
    ac_timeouts: BTreeMap<Action, u64>,
    battery_timeouts: BTreeMap<Action, u64>,
}

#[derive(Debug, Clone)]
pub struct IdleStep {
    pub name: String,
    pub at_seconds: u64,
    pub run: Vec<String>,
    pub resume: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerSource {
    #[default]
    Unknown,
    Ac,
    Battery,
}

#[derive(Debug, Clone, Default)]
pub struct SessionConfig {
    /// Zero disables logind IdleHint export.
    pub idle_hint_seconds: u64,
}
impl SessionConfig {
    pub fn idle_hint(&self, elapsed: u64, observed: bool, inhibited: bool) -> Option<bool> {
        (self.idle_hint_seconds > 0)
            .then_some(observed && !inhibited && elapsed >= self.idle_hint_seconds)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    pub display_seconds: u64,
    pub lock_seconds: u64,
    pub suspend_seconds: u64,
    pub retry_seconds: u64,
}
#[derive(Debug, Clone)]
pub struct ActivityConfig {
    pub poll_seconds: u64,
    pub audio: bool,
    pub recording: bool,
    pub media: bool,
    pub fullscreen: Fullscreen,
    pub audio_scope: Vec<Action>,
    pub recording_scope: Vec<Action>,
    pub media_scope: Vec<Action>,
    app_rules: BTreeMap<String, Vec<Action>>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fullscreen {
    Disabled,
    Geometry,
}
#[derive(Debug, Clone)]
pub struct Commands {
    pub locker: Option<Locker>,
    pub lock_timeout_seconds: u64,
    pub display_off: Vec<String>,
    pub display_on: Vec<String>,
    pub suspend: Vec<String>,
}
#[derive(Debug, Clone)]
pub enum Locker {
    Command(Vec<String>),
    NotifyUnit(String),
}
impl Default for Timeouts {
    fn default() -> Self {
        Self {
            display_seconds: 900,
            lock_seconds: 1200,
            suspend_seconds: 1800,
            retry_seconds: 30,
        }
    }
}
impl Default for ActivityConfig {
    fn default() -> Self {
        Self {
            poll_seconds: 2,
            audio: true,
            recording: true,
            media: true,
            fullscreen: Fullscreen::Disabled,
            audio_scope: ACTIONS.to_vec(),
            recording_scope: ACTIONS.to_vec(),
            media_scope: vec![Action::Display, Action::Suspend],
            app_rules: BTreeMap::new(),
        }
    }
}
impl ActivityConfig {
    pub fn app_scope(&self, selector: &str) -> Option<&[Action]> {
        if self.app_rules.is_empty() {
            return None;
        }
        self.app_rules
            .get(&selector.to_ascii_lowercase())
            .map(Vec::as_slice)
    }

    pub fn app_scopes(&self) -> impl Iterator<Item = &[Action]> {
        self.app_rules.values().map(Vec::as_slice)
    }
}
impl Default for Commands {
    fn default() -> Self {
        Self {
            locker: None,
            lock_timeout_seconds: 10,
            display_off: Vec::new(),
            display_on: Vec::new(),
            suspend: Vec::new(),
        }
    }
}
impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=60).contains(&self.activity.poll_seconds) {
            return Err("activity poll must be between 1s and 60s".into());
        }
        if !(1..=60).contains(&self.commands.lock_timeout_seconds) {
            return Err("general lock-timeout must be between 1s and 60s".into());
        }
        if self.timeouts.retry_seconds == 0 {
            return Err("retry must be positive".into());
        }
        let lock_argv = match self.commands.locker.as_ref() {
            Some(Locker::Command(argv)) => Some(argv),
            Some(Locker::NotifyUnit(unit)) => {
                if unit.starts_with('-') || !unit.ends_with(".service") {
                    return Err("lock-unit must name a systemd notify service".into());
                }
                None
            }
            None => return Err("general must specify a `locker` or `lock-unit`".into()),
        };
        let mut names = BTreeSet::new();
        for step in &self.steps {
            if step.name.is_empty() {
                return Err("step names must be nonempty".into());
            }
            if !names.insert(&step.name) {
                return Err(format!("duplicate step `{}`", step.name));
            }
        }
        let display_off = &self.commands.display_off;
        let display_on = &self.commands.display_on;
        if display_off.is_empty() != display_on.is_empty()
            || [display_off, display_on]
                .into_iter()
                .any(|argv| argv.first().is_some_and(String::is_empty))
        {
            return Err("`screen-off` must set both `run` and `resume` or omit both for automatic display power".into());
        }
        if self.commands.suspend.first().is_none_or(String::is_empty) {
            return Err("`suspend` `run` must reference a command defined in `general`".into());
        }
        let step_commands = self
            .steps
            .iter()
            .flat_map(|step| std::iter::once(&step.run).chain(&step.resume));
        for argv in lock_argv.into_iter().chain(step_commands) {
            if argv.is_empty() || argv[0].is_empty() {
                return Err("action commands must have a nonempty executable".into());
            }
        }
        Ok(())
    }

    pub fn has_power_overrides(&self) -> bool {
        !self.ac_timeouts.is_empty() || !self.battery_timeouts.is_empty()
    }

    pub fn timeouts_for(&self, source: PowerSource) -> Timeouts {
        let overrides = match source {
            PowerSource::Unknown => return self.timeouts,
            PowerSource::Ac => &self.ac_timeouts,
            PowerSource::Battery => &self.battery_timeouts,
        };
        let mut timeouts = self.timeouts;
        for (&action, &seconds) in overrides {
            timeouts.set(action, seconds);
        }
        timeouts
    }
}

impl Timeouts {
    pub fn timeout(&self, a: Action) -> u64 {
        match a {
            Action::Display => self.display_seconds,
            Action::Lock => self.lock_seconds,
            Action::Suspend => self.suspend_seconds,
        }
    }

    fn set(&mut self, action: Action, seconds: u64) {
        match action {
            Action::Display => self.display_seconds = seconds,
            Action::Lock => self.lock_seconds = seconds,
            Action::Suspend => self.suspend_seconds = seconds,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Inhibitor {
    pub id: String,
    pub reason: String,
    pub scope: Vec<Action>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Timer {
    pub action: Action,
    pub enabled: bool,
    pub blocked: bool,
    pub completed: bool,
    pub remaining_seconds: u64,
    pub delay: Option<TimerDelay>,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TimerDelay {
    Retry,
}
#[derive(Debug, Clone)]
struct ActionState {
    completed: bool,
    blocked: bool,
    not_before: u64,
    delay: Option<TimerDelay>,
}
#[derive(Debug, Clone)]
pub struct Policy {
    last_activity: u64,
    states: BTreeMap<Action, ActionState>,
}
impl Policy {
    pub fn new(now: u64) -> Self {
        Self {
            last_activity: now,
            states: ACTIONS
                .into_iter()
                .map(|a| {
                    (
                        a,
                        ActionState {
                            completed: false,
                            blocked: false,
                            not_before: now,
                            delay: None,
                        },
                    )
                })
                .collect(),
        }
    }
    pub fn activity(&mut self, now: u64) {
        self.last_activity = now;
        for s in self.states.values_mut() {
            s.completed = false;
            s.not_before = now;
            s.delay = None;
        }
    }
    pub fn elapsed(&self, now: u64) -> u64 {
        now.saturating_sub(self.last_activity)
    }
    pub fn observe_inhibitors(&mut self, now: u64, timeouts: &Timeouts, inhibitors: &[Inhibitor]) {
        for (&action, state) in &mut self.states {
            let blocked = inhibitors.iter().any(|i| i.scope.contains(&action));
            if state.blocked && !blocked {
                state.not_before = now.saturating_add(timeouts.timeout(action));
                state.delay = None;
            }
            if blocked {
                state.completed = false;
            }
            state.blocked = blocked;
        }
    }

    pub fn power_changed(&mut self, now: u64, old: &Timeouts, new: &Timeouts) {
        for (&action, state) in &mut self.states {
            let timeout = new.timeout(action);
            if state.completed || old.timeout(action) == timeout {
                continue;
            }
            let deadline = now.saturating_add(timeout);
            if state.delay != Some(TimerDelay::Retry) || state.not_before <= deadline {
                state.not_before = deadline;
                state.delay = None;
            }
        }
    }

    pub fn timers(&self, now: u64, timeouts: &Timeouts) -> Vec<Timer> {
        ACTIONS
            .into_iter()
            .map(|a| {
                let s = &self.states[&a];
                let timeout = timeouts.timeout(a);
                let idle_deadline = self.last_activity.saturating_add(timeout);
                let deadline = idle_deadline.max(s.not_before);
                Timer {
                    action: a,
                    enabled: timeout > 0,
                    blocked: s.blocked,
                    completed: s.completed,
                    remaining_seconds: deadline.saturating_sub(now),
                    delay: if s.not_before > now && s.not_before >= idle_deadline {
                        s.delay
                    } else {
                        None
                    },
                }
            })
            .collect()
    }
    pub fn complete(&mut self, a: Action) {
        self.states.get_mut(&a).expect("action exists").completed = true;
    }
    pub fn failed(&mut self, a: Action, now: u64, timeouts: &Timeouts) {
        let state = self.states.get_mut(&a).expect("action exists");
        let retry_at = now.saturating_add(timeouts.retry_seconds);
        if retry_at > state.not_before {
            state.not_before = retry_at;
            state.delay = Some(TimerDelay::Retry);
        }
    }
}

/// A single session-scoped manual idle pause, using monotonic deadlines.
#[derive(Debug, Default, Clone)]
pub struct IdlePause {
    until: Option<Option<u64>>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PauseStatus {
    pub remaining_seconds: Option<u64>,
}
impl IdlePause {
    pub fn set(&mut self, now: u64, seconds: Option<u64>) -> Result<(), String> {
        if seconds == Some(0) {
            return Err("duration must be positive".into());
        }
        let until = seconds
            .map(|n| now.checked_add(n).ok_or("duration is too large"))
            .transpose()?;
        self.until = Some(until);
        Ok(())
    }
    pub fn clear(&mut self) {
        self.until = None;
    }
    pub fn toggle(&mut self, now: u64) {
        if self.status(now).is_some() {
            self.clear();
        } else {
            self.until = Some(None);
        }
    }
    pub fn status(&self, now: u64) -> Option<PauseStatus> {
        self.until
            .filter(|until| until.is_none_or(|until| now < until))
            .map(|until| PauseStatus {
                remaining_seconds: until.map(|until| until - now),
            })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    Status,
    Explain { action: Action },
    Pause { seconds: Option<u64> },
    Automatic,
    Toggle,
    Reload,
    Lock,
    Suspend,
    Wake,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    pub idle_hint: Option<bool>,
    pub dry_run: bool,
    pub idle_seconds: u64,
    pub inhibitors: Vec<Inhibitor>,
    pub timers: Vec<Timer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<StepStatus>,
    pub health: BTreeMap<String, String>,
    pub last_action: Option<String>,
    pub pause: Option<PauseStatus>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    pub message: String,
    pub status: Option<Status>,
}

pub fn duration(value: &str) -> Result<u64, String> {
    let (digits, factor) = match value.chars().last() {
        Some('s') => (&value[..value.len() - 1], 1),
        Some('m') => (&value[..value.len() - 1], 60),
        Some('h') => (&value[..value.len() - 1], 3600),
        Some('d') => (&value[..value.len() - 1], 86400),
        _ => (value, 1),
    };
    let n = digits
        .parse::<u64>()
        .map_err(|_| "duration must be a positive integer with optional s/m/h/d suffix")?;
    n.checked_mul(factor)
        .filter(|n| *n > 0)
        .ok_or_else(|| "duration is zero or too large".into())
}
pub fn markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn blocker(id: &str, scope: Vec<Action>) -> Inhibitor {
        Inhibitor {
            id: id.into(),
            reason: id.into(),
            scope,
        }
    }
    fn due(t: &Timer) -> bool {
        t.enabled && !t.blocked && !t.completed && t.remaining_seconds == 0
    }
    #[test]
    fn timeouts_and_activity() {
        let c = Timeouts::default();
        let mut p = Policy::new(100);
        assert!(!due(&p.timers(999, &c)[0]));
        assert!(due(&p.timers(1000, &c)[0]));
        p.complete(Action::Display);
        assert!(!due(&p.timers(1001, &c)[0]));
        p.activity(1002);
        assert_eq!(p.timers(1002, &c)[0].remaining_seconds, 900);
    }
    #[test]
    fn overlapping_inhibitors_restart_only_released_timers() {
        let c = Timeouts::default();
        let mut p = Policy::new(0);
        let a = blocker("audio", vec![Action::Suspend]);
        let b = blocker("manual", ACTIONS.to_vec());
        p.observe_inhibitors(2000, &c, &[a.clone(), b]);
        assert!(p.timers(2000, &c)[2].blocked);
        p.observe_inhibitors(2001, &c, &[a]);
        assert!(p.timers(2001, &c)[2].blocked);
        p.observe_inhibitors(2002, &c, &[]);
        assert_eq!(p.timers(2002, &c)[2].remaining_seconds, 1800);
        assert!(!due(&p.timers(3801, &c)[2]));
        assert!(due(&p.timers(3802, &c)[2]));
    }
    #[test]
    fn action_scopes_and_failures() {
        let c = Timeouts::default();
        let mut p = Policy::new(0);
        p.observe_inhibitors(2000, &c, &[blocker("audio", vec![Action::Suspend])]);
        let t = p.timers(2000, &c);
        assert!(due(&t[0]) && due(&t[1]) && !due(&t[2]));
        p.failed(Action::Lock, 2000, &c);
        assert_eq!(p.timers(2001, &c)[1].remaining_seconds, 29);
    }
    #[test]
    fn disabled_and_clock_regression() {
        let c = Timeouts {
            display_seconds: 0,
            ..Timeouts::default()
        };
        let p = Policy::new(100);
        assert_eq!(p.elapsed(1), 0);
        assert!(!due(&p.timers(9999, &c)[0]));
    }
    #[test]
    fn duration_rejects_zero_and_overflow() {
        assert_eq!(duration("2h"), Ok(7200));
        assert!(duration("0").is_err());
        assert!(duration("18446744073709551615d").is_err());
    }
    #[test]
    fn power_changes_preserve_completed_actions_blocks_and_later_deadlines() {
        let old = Timeouts {
            display_seconds: 10,
            lock_seconds: 20,
            suspend_seconds: 30,
            retry_seconds: 40,
        };
        let new = Timeouts {
            display_seconds: 0,
            lock_seconds: 25,
            suspend_seconds: 80,
            ..old
        };
        let mut policy = Policy::new(0);
        policy.complete(Action::Display);
        policy.failed(Action::Lock, 100, &old);
        policy.observe_inhibitors(100, &old, &[blocker("audio", vec![Action::Suspend])]);

        policy.power_changed(110, &old, &new);
        policy.failed(Action::Suspend, 111, &new);
        let timers = policy.timers(111, &new);
        assert!(timers[0].completed);
        assert!(!timers[0].enabled);
        assert_eq!(timers[1].remaining_seconds, 29);
        assert_eq!(timers[1].delay, Some(TimerDelay::Retry));
        assert!(timers[2].blocked);
        assert_eq!(timers[2].remaining_seconds, 79);
        assert_eq!(timers[2].delay, None);

        policy.observe_inhibitors(120, &new, &[]);
        assert_eq!(policy.timers(120, &new)[2].remaining_seconds, 80);
        assert!(due(&policy.timers(200, &new)[2]));
    }
}

#[cfg(test)]
mod idle_hint_tests {
    use super::*;
    #[test]
    fn opt_in_hint_requires_observed_uninhibited_idle() {
        let mut c = SessionConfig::default();
        assert_eq!(c.idle_hint(1000, true, false), None);
        c.idle_hint_seconds = 60;
        assert_eq!(c.idle_hint(59, true, false), Some(false));
        assert_eq!(c.idle_hint(60, true, false), Some(true));
        assert_eq!(c.idle_hint(60, false, false), Some(false));
        assert_eq!(c.idle_hint(60, true, true), Some(false));
        assert_eq!(c.idle_hint(0, true, false), Some(false));
    }
}

#[cfg(test)]
mod pause_tests {
    use super::*;

    #[test]
    fn replaces_deadline_expires_and_rejects_invalid_updates() {
        let mut c = IdlePause::default();
        c.set(10, Some(20)).unwrap();
        assert_eq!(c.status(15).unwrap().remaining_seconds, Some(15));
        c.set(15, Some(40)).unwrap();
        assert!(c.set(15, Some(0)).is_err());
        assert!(c.set(15, Some(u64::MAX)).is_err());
        assert_eq!(c.status(30).unwrap().remaining_seconds, Some(25));
        assert!(c.status(55).is_none());
        c.toggle(55);
        assert_eq!(c.status(100).unwrap().remaining_seconds, None);
        c.toggle(100);
        assert!(c.status(100).is_none());
    }
}
