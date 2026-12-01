//! XUMA RT Memory — fence-gated VRAM budgeting for BLAS, TLAS, and Scratch buffers.

use std::collections::HashMap;
use thiserror::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsAllocationKind {
    Blas,
    Tlas,
    Scratch,
    Sbt,
}

#[derive(Debug, Error)]
pub enum RtMemError {
    #[error("RT VRAM budget exceeded (used={used}, requested={requested}, cap={cap})")]
    BudgetExceeded { used: u64, requested: u64, cap: u64 },
}

struct RtAllocEntry {
    kind: AsAllocationKind,
    bytes: u64,
    in_flight_fence: u64,
}

pub struct RtMemoryBudget {
    cap_bytes: u64,
    used_bytes: u64,
    entries: HashMap<u64, RtAllocEntry>,
}

impl RtMemoryBudget {
    pub fn new(cap_bytes: u64) -> Self {
        Self {
            cap_bytes,
            used_bytes: 0,
            entries: HashMap::new(),
        }
    }

    pub fn used_bytes(&self) -> u64 {
        self.used_bytes
    }

    pub fn cap_bytes(&self) -> u64 {
        self.cap_bytes
    }

    pub fn track(
        &mut self,
        id: u64,
        kind: AsAllocationKind,
        bytes: u64,
        fence: u64,
    ) -> Result<(), RtMemError> {
        if self.used_bytes.saturating_add(bytes) > self.cap_bytes {
            return Err(RtMemError::BudgetExceeded {
                used: self.used_bytes,
                requested: bytes,
                cap: self.cap_bytes,
            });
        }
        self.used_bytes += bytes;
        self.entries.insert(
            id,
            RtAllocEntry {
                kind,
                bytes,
                in_flight_fence: fence,
            },
        );
        Ok(())
    }

    pub fn release_if_completed(&mut self, id: u64, completed_fence: u64) -> bool {
        let can_free = self
            .entries
            .get(&id)
            .is_some_and(|e| e.in_flight_fence <= completed_fence);
        if !can_free {
            return false;
        }
        if let Some(removed) = self.entries.remove(&id) {
            let _ = removed.kind;
            self.used_bytes = self.used_bytes.saturating_sub(removed.bytes);
            true
        } else {
            false
        }
    }
}
