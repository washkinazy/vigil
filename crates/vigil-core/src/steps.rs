use crate::IdleStep;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Disabled,
    Waiting,
    Running,
    Active,
    RestorePending,
    Restoring,
    Completed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepStatus {
    pub name: String,
    pub blocked: bool,
    pub remaining_seconds: u64,
    pub state: StepState,
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Waiting,
    Running { stale: bool, has_resume: bool },
    Active,
    RestorePending { retry_at: u64 },
    Restoring,
    Completed,
}

impl Phase {
    fn needs_cleanup(self) -> bool {
        matches!(
            self,
            Self::RestorePending { .. }
                | Self::Restoring
                | Self::Running {
                    stale: true,
                    has_resume: true
                }
        )
    }
}

#[derive(Debug, Clone)]
struct Step {
    phase: Phase,
    retry_at: u64,
}

#[derive(Debug, Clone)]
pub struct StepPolicy {
    steps: Vec<Step>,
    owned: Vec<usize>,
    last_activity: u64,
    unblocked_at: u64,
    blocked: bool,
}

impl StepPolicy {
    pub fn new(steps: &[IdleStep], now: u64) -> Self {
        Self {
            steps: vec![
                Step {
                    phase: Phase::Waiting,
                    retry_at: now
                };
                steps.len()
            ],
            owned: Vec::new(),
            last_activity: now,
            unblocked_at: now,
            blocked: false,
        }
    }

    pub fn activity(&mut self, now: u64) {
        self.refresh_activity(now);
        self.invalidate(now);
    }

    // Continuous input postpones future runs without invalidating cleanup or retries.
    pub fn refresh_activity(&mut self, now: u64) {
        self.last_activity = now;
    }

    pub fn observe_blocked(&mut self, blocked: bool, now: u64) {
        if self.blocked == blocked {
            return;
        }
        self.blocked = blocked;
        if blocked {
            self.invalidate(now);
        } else {
            self.unblocked_at = now;
        }
    }

    fn invalidate(&mut self, now: u64) {
        for step in &mut self.steps {
            step.phase = match step.phase {
                Phase::Running { has_resume, .. } => Phase::Running {
                    stale: true,
                    has_resume,
                },
                Phase::Active => Phase::RestorePending { retry_at: now },
                Phase::Completed => Phase::Waiting,
                phase => phase,
            };
        }
    }

    fn deadline(&self, step: &Step, config: &IdleStep) -> u64 {
        self.last_activity
            .max(self.unblocked_at)
            .saturating_add(config.at_seconds)
            .max(step.retry_at)
    }

    pub fn next_run(&self, now: u64, steps: &[IdleStep]) -> Option<usize> {
        if self.blocked
            || self.cleanup_pending()
            || self
                .steps
                .iter()
                .any(|step| matches!(step.phase, Phase::Running { .. }))
        {
            return None;
        }
        self.steps
            .iter()
            .zip(steps)
            .enumerate()
            .filter(|(_, (step, config))| {
                matches!(step.phase, Phase::Waiting) && config.at_seconds != 0
            })
            .map(|(index, (step, config))| (self.deadline(step, config), index))
            .filter(|&(deadline, _)| deadline <= now)
            .min()
            .map(|(_, index)| index)
    }

    pub fn start_run(&mut self, index: usize, has_resume: bool) {
        let step = &mut self.steps[index];
        debug_assert!(matches!(step.phase, Phase::Waiting));
        step.phase = Phase::Running {
            stale: false,
            has_resume,
        };
        // The command can modify state before returning or being interrupted.
        if has_resume {
            self.owned.push(index);
        }
    }

    pub fn finish_run(&mut self, index: usize, success: bool, now: u64, retry_seconds: u64) {
        let step = &mut self.steps[index];
        let Phase::Running { stale, has_resume } = step.phase else {
            return;
        };
        if !success {
            step.retry_at = now.saturating_add(retry_seconds);
        }
        step.phase = match (success && !stale, has_resume) {
            (true, true) => Phase::Active,
            (true, false) => Phase::Completed,
            (false, true) => Phase::RestorePending { retry_at: now },
            (false, false) => Phase::Waiting,
        };
    }

    pub fn cleanup_pending(&self) -> bool {
        self.owned()
            .any(|index| self.steps[index].phase.needs_cleanup())
    }

    pub fn next_restore(&self, now: u64) -> Option<usize> {
        let index = self
            .owned()
            .find(|&index| self.steps[index].phase.needs_cleanup())?;
        match self.steps[index].phase {
            Phase::RestorePending { retry_at } if retry_at <= now => Some(index),
            _ => None,
        }
    }

    pub fn start_restore(&mut self, index: usize) {
        let step = &mut self.steps[index];
        debug_assert!(matches!(step.phase, Phase::RestorePending { .. }));
        step.phase = Phase::Restoring;
    }

    pub fn finish_restore(&mut self, index: usize, success: bool, now: u64, retry_seconds: u64) {
        let step = &mut self.steps[index];
        debug_assert!(matches!(step.phase, Phase::Restoring));
        if success {
            step.phase = Phase::Waiting;
            self.owned.retain(|&active| active != index);
        } else {
            step.phase = Phase::RestorePending {
                retry_at: now.saturating_add(retry_seconds),
            };
        }
    }

    /// Steps whose effects may need reversing, most recently started first.
    pub fn owned(&self) -> impl Iterator<Item = usize> + '_ {
        self.owned.iter().rev().copied()
    }

    pub fn status(&self, now: u64, steps: &[IdleStep]) -> Vec<StepStatus> {
        self.steps
            .iter()
            .zip(steps)
            .map(|(step, config)| {
                let (state, remaining_seconds) = match step.phase {
                    Phase::Waiting if config.at_seconds == 0 => (StepState::Disabled, 0),
                    Phase::Waiting => (
                        StepState::Waiting,
                        self.deadline(step, config).saturating_sub(now),
                    ),
                    Phase::Running { .. } => (StepState::Running, 0),
                    Phase::Active => (StepState::Active, 0),
                    Phase::RestorePending { retry_at } => {
                        (StepState::RestorePending, retry_at.saturating_sub(now))
                    }
                    Phase::Restoring => (StepState::Restoring, 0),
                    Phase::Completed => (StepState::Completed, 0),
                };
                StepStatus {
                    name: config.name.clone(),
                    blocked: self.blocked,
                    remaining_seconds,
                    state,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(at_seconds: u64) -> IdleStep {
        IdleStep {
            name: format!("at-{at_seconds}"),
            at_seconds,
            run: vec!["run".into()],
            resume: Some(vec!["restore".into()]),
        }
    }

    #[test]
    fn selects_due_steps_then_restores_in_reverse_application_order() {
        let configs = [step(10), step(5), step(5), step(0)];
        let mut policy = StepPolicy::new(&configs, 0);
        assert_eq!(policy.next_run(4, &configs), None);
        for index in [1, 2, 0] {
            assert_eq!(policy.next_run(10, &configs), Some(index));
            policy.start_run(index, true);
            assert_eq!(policy.next_run(10, &configs), None);
            policy.finish_run(index, true, 10, 30);
        }
        assert_eq!(policy.next_run(100, &configs), None);
        assert_eq!(policy.status(100, &configs)[3].state, StepState::Disabled);
        assert_eq!(policy.next_restore(100), None);
        assert_eq!(policy.owned().collect::<Vec<_>>(), [0, 2, 1]);

        policy.activity(101);
        policy.start_restore(0);
        policy.finish_restore(0, false, 102, 5);
        policy.refresh_activity(103);
        assert!(policy.cleanup_pending());
        assert_eq!(policy.next_restore(106), None);
        assert_eq!(policy.next_run(106, &configs), None);
        for index in [0, 2, 1] {
            assert_eq!(policy.next_restore(107), Some(index));
            policy.start_restore(index);
            policy.finish_restore(index, true, 107, 5);
        }
        assert!(!policy.cleanup_pending());
        assert_eq!(policy.owned().next(), None);
        assert_eq!(policy.next_run(107, &configs), None);
        assert_eq!(policy.next_run(108, &configs), Some(1));
    }

    #[test]
    fn reconciles_stale_or_failed_runs_before_reapplying() {
        let configs = [step(10)];
        for success in [false, true] {
            let mut policy = StepPolicy::new(&configs, 0);
            assert_eq!(policy.next_run(10, &configs), Some(0));
            policy.start_run(0, true);
            assert_eq!(policy.owned().next(), Some(0));
            policy.observe_blocked(true, 11);
            policy.observe_blocked(false, 12);
            assert_eq!(policy.next_restore(12), None);
            policy.finish_run(0, success, 13, 30);
            assert_eq!(policy.next_restore(13), Some(0));
            policy.start_restore(0);
            policy.finish_restore(0, true, 14, 30);
            let ready = if success { 22 } else { 43 };
            assert_eq!(policy.next_run(ready - 1, &configs), None);
            assert_eq!(policy.next_run(ready, &configs), Some(0));
        }
    }

    #[test]
    fn a_run_without_resume_completes_once_per_idle_period() {
        let configs = [step(10)];
        let mut policy = StepPolicy::new(&configs, 0);
        policy.start_run(0, false);
        policy.finish_run(0, true, 12, 30);
        assert_eq!(policy.status(100, &configs)[0].state, StepState::Completed);
        assert_eq!(policy.next_run(100, &configs), None);
        assert_eq!(policy.owned().next(), None);
        policy.activity(101);
        assert_eq!(policy.next_run(110, &configs), None);
        assert_eq!(policy.next_run(111, &configs), Some(0));
    }
}
