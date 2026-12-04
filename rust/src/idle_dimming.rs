const RETRY_DELAY_MS: u64 = 2_000;

#[derive(Clone, Copy, Debug, Default)]
pub struct IdleObservation {
    /// Raw 32-bit last-input tick. None means the input sample was unavailable.
    pub last_input_tick: Option<u32>,
    /// Effective threshold from the saved settings. None disables dimming.
    pub dim_after_ms: Option<u64>,
    pub ready: bool,
    pub fullscreen: bool,
    pub media_playing: bool,
    pub session_locked: bool,
    pub foreground_rule: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleAction {
    Enter,
    Restore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdleRequest {
    pub ticket: u64,
    pub action: IdleAction,
}

#[derive(Clone, Copy, Debug)]
pub struct IdleCompletion {
    pub succeeded: bool,
    /// Whether the worker still owes original values after this transaction.
    pub recovery_pending: bool,
}

#[derive(Default)]
pub struct IdleDimming {
    entered_input: Option<u32>,
    recovery_pending: bool,
    restore_required: bool,
    pending: Option<IdleRequest>,
    ticket: u64,
    failed_at_ms: Option<u64>,
}

pub fn elapsed_since_input(now_ms: u64, tick: u32) -> Option<u64> {
    // Subtract in the original 32-bit tick width so wrapping across 49.7 days
    // works, while rejecting slightly-future input timestamps even after uptime
    // exceeds 2^32 ms (max configured idle threshold is 86,400 s << 24.85 days).
    let diff = (now_ms as u32).wrapping_sub(tick);
    if (diff as i32) < 0 {
        return None;
    }
    let idle_ms = u64::from(diff);
    (idle_ms <= now_ms).then_some(idle_ms)
}

impl IdleDimming {
    /// Adopt any durable recovery left by a prior process before evaluating idle state.
    pub fn with_recovery(recovery_pending: bool) -> Self {
        Self {
            recovery_pending,
            restore_required: recovery_pending,
            ..Self::default()
        }
    }

    pub fn recovery_pending(&self) -> bool {
        self.recovery_pending
    }

    /// Defer other automatic brightness policies until this layer owns no
    /// pending request or unconfirmed recovery journal.
    pub fn blocks_brightness(&self) -> bool {
        self.recovery_pending || self.pending.is_some()
    }

    /// Reconcile idle state when another worker operation (e.g. physical off)
    /// already restored the idle journal out-of-band.
    pub fn sync_external_restore(&mut self, recovery_pending: bool) {
        self.recovery_pending = recovery_pending;
        if !recovery_pending && self.pending.is_none() {
            self.restore_required = false;
            self.entered_input = None;
            self.failed_at_ms = None;
        }
    }

    pub fn require_restore(&mut self) {
        self.restore_required |= self.blocks_brightness();
    }

    /// `now_ms` is boot-relative monotonic time from the same clock as the input sample.
    pub fn tick(&mut self, now_ms: u64, observation: IdleObservation) -> Option<IdleRequest> {
        let threshold = observation.dim_after_ms.filter(|&delay| delay != 0);
        let inhibited = threshold.is_none()
            || observation.fullscreen
            || observation.media_playing
            || observation.foreground_rule
            || observation.session_locked;
        let input = observation
            .last_input_tick
            .and_then(|tick| elapsed_since_input(now_ms, tick).map(|idle_ms| (tick, idle_ms)));
        if let Some(entered) = self.entered_input {
            let resumed = input.is_some_and(|(tick, idle_ms)| {
                tick != entered || threshold.is_some_and(|delay| idle_ms < delay)
            });
            // Remember changes during a pending write or lock so a temporarily
            // unavailable display cannot strand the journal when activity resumes.
            self.restore_required |= inhibited || resumed;
        }
        if self.pending.is_some() {
            return None;
        }
        if self.restore_required && !self.recovery_pending {
            self.restore_required = false;
            self.entered_input = None;
            return None;
        }
        if !observation.ready
            || observation.session_locked
            || self
                .failed_at_ms
                .is_some_and(|failed| now_ms.saturating_sub(failed) < RETRY_DELAY_MS)
        {
            return None;
        }
        let action = if self.restore_required {
            IdleAction::Restore
        } else {
            let (tick, idle_ms) = input?;
            if inhibited || self.entered_input.is_some() || idle_ms < threshold? {
                return None;
            }
            self.entered_input = Some(tick);
            IdleAction::Enter
        };
        self.ticket = self.ticket.wrapping_add(1);
        let request = IdleRequest {
            ticket: self.ticket,
            action,
        };
        self.pending = Some(request);
        Some(request)
    }

    /// Accept the matching transaction receipt even if it was superseded after
    /// dispatch. The worker reports the actual journal state after any writes.
    pub fn complete(&mut self, request: IdleRequest, now_ms: u64, result: IdleCompletion) -> bool {
        if self.pending != Some(request) {
            return false;
        }
        self.pending = None;
        self.recovery_pending = result.recovery_pending;
        let restoring = request.action == IdleAction::Restore;
        let retry = !result.succeeded || (restoring && self.recovery_pending);
        self.failed_at_ms = retry.then_some(now_ms);
        if self.recovery_pending {
            self.restore_required |= retry;
        } else if restoring || retry || self.restore_required {
            self.restore_required = false;
            self.entered_input = None;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(last_input_tick: u32) -> IdleObservation {
        IdleObservation {
            last_input_tick: Some(last_input_tick),
            dim_after_ms: Some(1_000),
            ready: true,
            ..IdleObservation::default()
        }
    }

    fn take(
        state: &mut IdleDimming,
        now_ms: u64,
        sample: IdleObservation,
        action: IdleAction,
    ) -> IdleRequest {
        let request = state.tick(now_ms, sample).unwrap();
        assert_eq!(request.action, action);
        request
    }

    fn finish(
        state: &mut IdleDimming,
        request: IdleRequest,
        now_ms: u64,
        succeeded: bool,
        recovery_pending: bool,
    ) {
        assert!(state.complete(
            request,
            now_ms,
            IdleCompletion {
                succeeded,
                recovery_pending
            }
        ));
    }

    #[test]
    fn waits_for_idle_and_restores_input_seen_while_enter_is_pending() {
        let mut state = IdleDimming::default();
        let idle = observation(100);
        assert!(state.tick(1_099, idle).is_none());
        let enter = take(&mut state, 1_100, idle, IdleAction::Enter);
        assert!(state.tick(1_150, idle).is_none());
        assert!(state.blocks_brightness());
        let active = observation(1_200);
        assert!(state.tick(1_200, active).is_none());
        finish(&mut state, enter, 1_300, true, true);
        let restore = take(&mut state, 1_301, active, IdleAction::Restore);
        assert!(state.tick(1_400, active).is_none());
        assert!(!state.complete(
            enter,
            1_410,
            IdleCompletion {
                succeeded: true,
                recovery_pending: false
            }
        ));
        assert!(state.recovery_pending());
        finish(&mut state, restore, 1_420, true, false);
        assert!(!state.blocks_brightness());
        assert!(state.tick(2_199, active).is_none());
        take(&mut state, 2_200, active, IdleAction::Enter);
    }

    #[test]
    fn inhibitors_block_entry_and_lock_defers_recovery_until_unlock() {
        let idle = observation(100);
        for inhibited in [
            IdleObservation {
                fullscreen: true,
                ..idle
            },
            IdleObservation {
                media_playing: true,
                ..idle
            },
            IdleObservation {
                foreground_rule: true,
                ..idle
            },
            IdleObservation {
                session_locked: true,
                ..idle
            },
            IdleObservation {
                dim_after_ms: None,
                ..idle
            },
            IdleObservation {
                ready: false,
                ..idle
            },
        ] {
            assert!(IdleDimming::default().tick(1_100, inhibited).is_none());
        }
        let mut state = IdleDimming::default();
        let enter = take(&mut state, 1_100, idle, IdleAction::Enter);
        finish(&mut state, enter, 1_200, true, true);
        assert!(state
            .tick(
                1_500,
                IdleObservation {
                    session_locked: true,
                    ..idle
                }
            )
            .is_none());
        assert!(state
            .tick(
                1_600,
                IdleObservation {
                    ready: false,
                    ..idle
                }
            )
            .is_none());
        take(&mut state, 1_700, idle, IdleAction::Restore);
    }

    #[test]
    fn disabled_setting_and_startup_journal_restore_without_an_input_sample() {
        let mut state = IdleDimming::default();
        let enter = take(&mut state, 1_100, observation(100), IdleAction::Enter);
        finish(&mut state, enter, 1_200, true, true);
        let disabled = IdleObservation {
            ready: true,
            ..IdleObservation::default()
        };
        let restore = take(&mut state, 1_300, disabled, IdleAction::Restore);
        finish(&mut state, restore, 1_400, true, false);
        assert!(state.tick(3_000, disabled).is_none());

        let mut restarted = IdleDimming::with_recovery(true);
        take(&mut restarted, 3_000, observation(100), IdleAction::Restore);
    }

    #[test]
    fn failed_entry_and_incomplete_recovery_back_off_before_retry() {
        let mut state = IdleDimming::default();
        let idle = observation(100);
        let enter = take(&mut state, 1_100, idle, IdleAction::Enter);
        finish(&mut state, enter, 1_200, false, false);
        assert!(state.tick(3_199, idle).is_none());
        let retry = take(&mut state, 3_200, idle, IdleAction::Enter);
        finish(&mut state, retry, 3_300, false, true);
        assert!(state.tick(5_299, idle).is_none());
        let restore = take(&mut state, 5_300, idle, IdleAction::Restore);
        finish(&mut state, restore, 5_400, true, true);
        assert!(state.tick(7_399, idle).is_none());
        let retry = take(&mut state, 7_400, idle, IdleAction::Restore);
        finish(&mut state, retry, 7_500, true, false);
        assert!(!state.recovery_pending());
    }

    #[test]
    fn wraps_input_ticks_and_treats_a_changed_tick_as_activity_even_when_polling_is_late() {
        let mut state = IdleDimming::default();
        let wrap = 1_u64 << 32;
        assert!(state
            .tick(
                1_100,
                IdleObservation {
                    last_input_tick: None,
                    ..observation(100)
                }
            )
            .is_none());
        assert!(state.tick(1_100, observation(1_101)).is_none());
        let idle = observation(u32::MAX - 600);
        assert!(state.tick(wrap + 398, idle).is_none());
        let enter = take(&mut state, wrap + 399, idle, IdleAction::Enter);
        finish(&mut state, enter, wrap + 400, true, true);
        take(
            &mut state,
            wrap + 4_000,
            observation(1_500),
            IdleAction::Restore,
        );
    }

    #[test]
    fn confirmed_noop_is_not_requested_again_in_the_same_idle_episode() {
        let mut state = IdleDimming::default();
        let idle = observation(100);
        let enter = take(&mut state, 1_100, idle, IdleAction::Enter);
        finish(&mut state, enter, 1_200, true, false);
        assert!(state.tick(9_000, idle).is_none());
        let active = observation(9_100);
        assert!(state.tick(9_200, active).is_none());
        assert!(!state.blocks_brightness());
        take(&mut state, 10_100, active, IdleAction::Enter);
    }

    #[test]
    fn rejects_future_last_input_tick_and_blocks_brightness_while_recovery_pending() {
        assert_eq!(elapsed_since_input(10_000, 10_050), None);
        assert_eq!(elapsed_since_input((1_u64 << 32) + 50, 100), None);
        assert_eq!(
            elapsed_since_input((1_u64 << 32) + 50, u32::MAX - 49),
            Some(100)
        );

        let mut state = IdleDimming::default();
        state.sync_external_restore(true);
        assert!(state.blocks_brightness());
        state.sync_external_restore(false);
        assert!(!state.blocks_brightness());
    }
}
