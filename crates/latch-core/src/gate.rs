//! Confirmation gate: a preview must be explicitly confirmed before an action
//! can execute, and a token can be used at most once.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Previewing,
    Executing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewToken(u64);

impl PreviewToken {
    pub fn id(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GateError {
    #[error("another action is already executing")]
    Busy,
    #[error("no preview is waiting for confirmation")]
    NotPreviewing,
    #[error("preview token is stale")]
    StaleToken,
}

#[derive(Debug, Default)]
pub struct WorkflowGate {
    phase: Option<Phase>,
    pending: Option<u64>,
    next_id: u64,
}

impl WorkflowGate {
    pub fn new() -> Self {
        Self {
            phase: None,
            pending: None,
            next_id: 1,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase.unwrap_or(Phase::Idle)
    }

    pub fn begin_preview(&mut self) -> Result<PreviewToken, GateError> {
        match self.phase() {
            Phase::Idle => {
                let id = self.next_id;
                self.next_id = self.next_id.wrapping_add(1).max(1);
                self.pending = Some(id);
                self.phase = Some(Phase::Previewing);
                Ok(PreviewToken(id))
            }
            Phase::Previewing | Phase::Executing => Err(GateError::Busy),
        }
    }

    /// Atomically move from Previewing to Executing. After this returns Ok,
    /// callers must call `finish` when execution completes.
    pub fn confirm(&mut self, token: PreviewToken) -> Result<(), GateError> {
        match self.phase() {
            Phase::Executing => return Err(GateError::Busy),
            Phase::Idle => return Err(GateError::NotPreviewing),
            Phase::Previewing => {}
        }
        if self.pending != Some(token.0) {
            return Err(GateError::StaleToken);
        }
        self.pending = None;
        self.phase = Some(Phase::Executing);
        Ok(())
    }

    /// Cancel a pending preview. Returns true if there was a pending preview
    /// that is now cancelled. If a token is supplied it must match.
    pub fn cancel(&mut self, token: Option<PreviewToken>) -> bool {
        if self.phase() != Phase::Previewing {
            return false;
        }
        if let Some(token) = token {
            if self.pending != Some(token.0) {
                return false;
            }
        }
        self.pending = None;
        self.phase = Some(Phase::Idle);
        true
    }

    pub fn finish(&mut self) {
        self.pending = None;
        self.phase = Some(Phase::Idle);
    }

    pub fn pending_token(&self) -> Option<PreviewToken> {
        self.pending.map(PreviewToken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_once_then_finish() {
        let mut gate = WorkflowGate::new();
        assert_eq!(gate.phase(), Phase::Idle);
        let token = gate.begin_preview().unwrap();
        assert_eq!(gate.phase(), Phase::Previewing);
        assert_eq!(gate.begin_preview().unwrap_err(), GateError::Busy);
        assert_eq!(gate.confirm(token), Ok(()));
        assert_eq!(gate.phase(), Phase::Executing);
        assert_eq!(gate.confirm(token).unwrap_err(), GateError::Busy);
        gate.finish();
        assert_eq!(gate.phase(), Phase::Idle);
        assert_eq!(gate.confirm(token).unwrap_err(), GateError::NotPreviewing);
    }

    #[test]
    fn stale_token_cannot_confirm_a_newer_preview() {
        let mut gate = WorkflowGate::new();
        let first = gate.begin_preview().unwrap();
        assert!(gate.cancel(Some(first)));
        let second = gate.begin_preview().unwrap();
        assert_ne!(first, second);
        assert_eq!(gate.confirm(first).unwrap_err(), GateError::StaleToken);
        assert_eq!(gate.confirm(second), Ok(()));
    }

    #[test]
    fn stop_cancels_any_pending_preview() {
        let mut gate = WorkflowGate::new();
        assert!(!gate.cancel(None));
        let _token = gate.begin_preview().unwrap();
        assert!(gate.cancel(None));
        assert_eq!(gate.phase(), Phase::Idle);
        assert!(!gate.cancel(None));
    }
}
