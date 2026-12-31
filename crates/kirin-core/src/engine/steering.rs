//! Same-task clarifications supplied by an authenticated host.
use super::{Engine, RunState};
use crate::{Error, Message, MessageData, Result, Scope, types::valid_prompt};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

/// A single pending user clarification. Bind one instance to one running
/// session. The host owns authentication and any durable inbox outside a run.
/// A clarification cannot approve calls, invoke skill gestures or revoke
/// already admitted work. Use cancellation and toolbox policy for that.
pub struct Steering {
    pub(super) scope: Scope,
    pending: Mutex<Option<Arc<str>>>,
    ready: Notify,
}

impl Steering {
    pub fn new(scope: Scope) -> Self {
        Self {
            scope,
            pending: Mutex::new(None),
            ready: Notify::new(),
        }
    }

    /// Queue plain user text. A full slot rejects the new message. Success
    /// means queued, not delivered. Check pending() after the run returns.
    pub fn try_submit(&self, text: impl AsRef<str>) -> Result<()> {
        let text = text.as_ref();
        if !valid_prompt(text) {
            return Err(Error::Invalid("steering prompt".into()));
        }
        let mut slot = self.pending.lock().expect("steering slot");
        if slot.is_some() {
            return Err(Error::Invalid("steering already pending".into()));
        }
        *slot = Some(Arc::from(text));
        drop(slot);
        self.ready.notify_waiters();
        Ok(())
    }

    /// Snapshot the undelivered text without removing it.
    pub fn pending(&self) -> Option<Arc<str>> {
        self.pending.lock().expect("steering slot").clone()
    }
}

impl Engine<'_> {
    pub(super) fn steering_pending(&self) -> bool {
        self.steering.and_then(Steering::pending).is_some()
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
        let Some(text) = steering.pending() else {
            return Ok(false);
        };
        debug_assert!(s.cp.pending.is_empty());
        s.cp.messages.push(Message::try_new(MessageData::User {
            text: text.to_string(),
        })?);
        // The session lease serializes delivery. Producers cannot replace
        // the slot while persistence is in flight. Never hold it across await.
        self.commit(s).await?;
        steering.pending.lock().expect("steering slot").take();
        if let Some(check) = &mut s.completion {
            check.observe_steering(&text);
        }
        self.emit(s, "steering_applied", None);
        Ok(true)
    }
}
