//! Bound the prompt work owned by one ACP connection before spawning it.
//! Charge compact JSON bytes, including media and metadata. This measures
//! payload size, not allocator capacity or the SDK's transport buffers.
use super::{PromptRequest, SdkError};
use crate::zed::agent::serialized_size::serialized_size_at_most;
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const MAX_PROMPTS: usize = 32;
const MAX_BYTES: u32 = 16 * 1024 * 1024;

pub(super) struct PromptBudget {
    slots: Arc<Semaphore>,
    bytes: Arc<Semaphore>,
    capacity: u32,
}

/// Held through response submission, including while waiting for a turn.
/// Dropping the task releases both reservations on every exit path.
pub(super) struct PromptPermit {
    _slot: OwnedSemaphorePermit,
    _bytes: OwnedSemaphorePermit,
}

impl Default for PromptBudget {
    fn default() -> Self {
        Self::new(MAX_PROMPTS, MAX_BYTES)
    }
}

impl PromptBudget {
    pub(super) fn new(slots: usize, capacity: u32) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(slots)),
            bytes: Arc::new(Semaphore::new(capacity as usize)),
            capacity,
        }
    }

    pub(super) fn try_admit(&self, request: &PromptRequest) -> Result<PromptPermit, SdkError> {
        // Never wait on the dispatch loop: it also handles session/cancel.
        let slot = Arc::clone(&self.slots).try_acquire_owned().map_err(overloaded)?;
        let size = serialized_size_at_most(request, self.capacity as usize)
            .and_then(|size| u32::try_from(size).ok())
            .ok_or_else(|| SdkError::invalid_params().data(serde_json::json!({"reason":"prompt_too_large"})))?;
        let bytes = Arc::clone(&self.bytes).try_acquire_many_owned(size).map_err(overloaded)?;
        Ok(PromptPermit { _slot: slot, _bytes: bytes })
    }
}

fn overloaded(_error: tokio::sync::TryAcquireError) -> SdkError {
    SdkError::internal_error().data(serde_json::json!({"reason":"prompt_capacity_exhausted"}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::{ContentBlock, TextContent};
    use proptest::prelude::*;

    fn prompt(text: &str) -> PromptRequest {
        PromptRequest::new("session", vec![ContentBlock::Text(TextContent::new(text))])
    }

    #[rstest::rstest]
    #[case::slots(1, 2)]
    #[case::bytes(2, 1)]
    fn exhaustion_is_immediate_and_reversible(#[case] slots: usize, #[case] copies: u32) {
        let request = prompt("data");
        let size = u32::try_from(serde_json::to_vec(&request).unwrap().len()).unwrap();
        let budget = PromptBudget::new(slots, size * copies);
        let first = budget.try_admit(&request).unwrap();
        let err = budget.try_admit(&request).err().expect("exhausted budget");
        assert_eq!(err.data.unwrap()["reason"], "prompt_capacity_exhausted");
        drop(first);
        assert!(budget.try_admit(&request).is_ok());
    }

    proptest! {
        #[test]
        fn exact_wire_charge_and_failed_reservation_rollback(text in ".{0,256}") {
            let request = prompt(&text);
            let size = u32::try_from(serde_json::to_vec(&request).unwrap().len()).unwrap();
            let budget = PromptBudget::new(1, size);
            let large = prompt(&format!("{text}x"));
            let err = budget.try_admit(&large).err().expect("one extra byte");
            prop_assert_eq!(&err.data.unwrap()["reason"], "prompt_too_large");
            let permit = budget.try_admit(&request).unwrap();
            prop_assert_eq!(budget.bytes.available_permits(),0);
            drop(permit);
            prop_assert_eq!(budget.bytes.available_permits(),size as usize);
        }
    }
}
