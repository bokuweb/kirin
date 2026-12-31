//! Same-task clarifications supplied by an authenticated host.
use super::{Engine, RunState};
use crate::{
    Error, Message, MessageData, PendingState, Result, Scope, ToolResult,
    types::{MAX_HISTORY_MESSAGES, MAX_PROMPT_BYTES, valid_prompt},
};
use std::sync::{Arc, Mutex};
use tokio::sync::{Mutex as AsyncMutex, MutexGuard, Notify};

#[derive(Default)]
struct Queue {
    messages: Vec<Arc<str>>,
    bytes: usize,
}

/// A bounded queue of user clarifications. Bind one instance to one running
/// session. The host owns authentication and any durable inbox outside a run.
/// A clarification cannot approve calls, invoke skill gestures or revoke
/// started work. Use cancellation and toolbox policy for that.
pub struct Steering {
    scope: Scope,
    interrupt_batches: bool,
    invalidate_read_cache: bool,
    capacity: usize,
    queue: Mutex<Queue>,
    consumer: AsyncMutex<()>,
    ready: Notify,
}

impl Steering {
    /// Accept at most one undelivered message.
    pub fn new(scope: Scope) -> Self {
        Self {
            scope,
            interrupt_batches: false,
            invalidate_read_cache: false,
            capacity: 1,
            queue: Mutex::default(),
            consumer: AsyncMutex::default(),
            ready: Notify::new(),
        }
    }

    /// Skip unstarted calls in the current batch when a clarification is queued.
    /// Stop waiting on preflight definition checks or read retry delays.
    /// By default the whole batch settles first. Started attempts, verification,
    /// outstanding approvals and local handoffs keep their normal lifecycle.
    #[must_use]
    pub fn with_batch_interruption(mut self) -> Self {
        self.interrupt_batches = true;
        self
    }

    /// Drop the engine's cached reads after each saved batch of clarifications.
    /// No calls are scheduled. Future requests still pass the normal checks.
    /// The host owns evidence in its completion policy and any adapter caches.
    #[must_use]
    pub fn with_read_cache_invalidation(mut self) -> Self {
        self.invalidate_read_cache = true;
        self
    }

    /// Allow 1 to 10,000 queued messages totaling at most 1,000,000 UTF-8 bytes.
    /// Each batch is saved in submission order before the next model request.
    pub fn try_with_capacity(scope: Scope, capacity: usize) -> Result<Self> {
        if !(1..=MAX_HISTORY_MESSAGES).contains(&capacity) {
            return Err(Error::Invalid("steering capacity".into()));
        }
        Ok(Self {
            capacity,
            ..Self::new(scope)
        })
    }

    /// Check the complete host identity and session before accepting a run.
    pub fn validate_scope(&self, scope: &Scope) -> Result<()> {
        if &self.scope != scope {
            return Err(Error::Invalid("steering scope mismatch".into()));
        }
        Ok(())
    }

    // Separate stores can grant independent leases for the same scope.
    pub(super) fn claim(&self) -> Result<MutexGuard<'_, ()>> {
        self.consumer
            .try_lock()
            .map_err(|_| Error::Invalid("steering in use".into()))
    }

    /// Queue plain user text. A full queue rejects the new message. Success
    /// means queued, not delivered. Check pending_messages() after the run.
    pub fn try_submit(&self, text: impl AsRef<str>) -> Result<()> {
        let text = text.as_ref();
        if !valid_prompt(text) {
            return Err(Error::Invalid("steering prompt".into()));
        }
        let mut queue = self.queue.lock().expect("steering queue");
        if queue.messages.len() >= self.capacity {
            return Err(Error::Invalid("steering already pending".into()));
        }
        if queue.bytes + text.len() > MAX_PROMPT_BYTES {
            return Err(Error::Invalid("steering byte limit".into()));
        }
        queue.messages.push(Arc::from(text));
        queue.bytes += text.len();
        drop(queue);
        self.ready.notify_waiters();
        Ok(())
    }

    /// Snapshot the oldest undelivered message without removing it.
    pub fn pending(&self) -> Option<Arc<str>> {
        self.queue
            .lock()
            .expect("steering queue")
            .messages
            .first()
            .cloned()
    }

    /// Snapshot every undelivered message in submission order.
    pub fn pending_messages(&self) -> Vec<Arc<str>> {
        self.queue.lock().expect("steering queue").messages.clone()
    }
}

impl Engine<'_> {
    pub(super) fn batch_interruption_enabled(&self) -> bool {
        self.steering.is_some_and(|inbox| inbox.interrupt_batches)
    }

    pub(super) fn can_interrupt_batch(&self, s: &RunState) -> bool {
        self.batch_interruption_enabled()
            && s.cp
                .pending
                .values()
                .all(|p| matches!(p.state, PendingState::Unstarted))
    }

    pub(super) async fn interrupt_batch(
        &self,
        s: &mut RunState,
        remaining: &[String],
    ) -> Result<bool> {
        if !self.can_interrupt_batch(s) || !self.steering_pending() {
            return Ok(false);
        }
        self.skip_unstarted_batch(s, remaining).await?;
        Ok(true)
    }

    pub(super) async fn skip_unstarted_batch(
        &self,
        s: &mut RunState,
        remaining: &[String],
    ) -> Result<()> {
        // Close the assistant's batch in proposal order before appending user
        // text. Synthetic results consume no dispatch or correction budget.
        for id in remaining {
            self.settle(
                s,
                id,
                ToolResult::error("TOOL_NOT_STARTED: queued user input changed the request"),
                false,
            );
        }
        self.commit(s).await?;
        self.emit(s, "tool_batch_superseded", None);
        Ok(())
    }

    pub(super) fn steering_pending(&self) -> bool {
        self.steering.and_then(Steering::pending).is_some()
    }

    // Both an attempt's terminal event and a subsequent host review can
    // enqueue input before the candidate is committed.
    pub(super) fn response_superseded(&self, s: &RunState) -> bool {
        if !self.steering_pending() {
            return false;
        }
        self.emit(s, "model_response_superseded", None);
        true
    }

    pub(super) async fn wait_for_steering(&self) {
        let Some(steering) = self.steering else {
            return std::future::pending().await;
        };
        // Subscribe before checking the inbox. A submission between the
        // check and the first poll of notified() must wake this attempt.
        loop {
            let ready = steering.ready.notified();
            if steering.pending().is_some() {
                return;
            }
            ready.await;
        }
    }

    pub(super) async fn apply_steering(&self, s: &mut RunState) -> Result<bool> {
        let Some(steering) = self.steering else {
            return Ok(false);
        };
        let batch = steering.pending_messages();
        if batch.is_empty() {
            return Ok(false);
        }
        debug_assert!(s.cp.pending.is_empty());
        for text in &batch {
            s.cp.messages.push(Message::try_new(MessageData::User {
                text: text.to_string(),
            })?);
        }
        // Only the consumer removes messages. Producers may append during
        // save, so acknowledge exactly the prefix that was persisted.
        self.commit(s).await?;
        {
            let mut queue = steering.queue.lock().expect("steering queue");
            queue.messages.drain(..batch.len());
            queue.bytes -= batch.iter().map(|text| text.len()).sum::<usize>();
        }
        if steering.invalidate_read_cache {
            s.cache.clear();
        }
        if let Some(check) = &mut s.completion {
            for text in batch {
                check.observe_steering(&text);
            }
        }
        self.emit(s, "steering_applied", None);
        Ok(true)
    }
}
