//! Optional guard for sustained, exact repetition in generated prose.
use crate::{ModelDeltaData, ModelResponse};
use std::sync::Mutex;
use tokio::sync::Notify;

const WINDOW: usize = 2048;
const MAX_PERIOD: usize = WINDOW / 8;
const STRIDE: usize = WINDOW / 4;

pub(super) const HINT: &str = "Repetition detected in the previous draft. Change approach and respond concisely. Use existing evidence and do not repeat completed actions.";

// The shortest period equals the length minus the longest proper prefix
// that is also a suffix. A window can end partway through the last copy.
fn periodic(window: &[char]) -> bool {
    if window.len() != WINDOW {
        return false;
    }
    let mut prefix = [0u16; WINDOW];
    let mut matched = 0;
    for i in 1..WINDOW {
        while matched > 0 && window[matched] != window[i] {
            matched = usize::from(prefix[matched - 1]);
        }
        if window[matched] == window[i] {
            matched += 1;
        }
        prefix[i] = matched as u16;
    }
    WINDOW - matched <= MAX_PERIOD
}

fn looping_tail(text: &str) -> bool {
    // Reversing preserves periods. Ignore earlier passages in a settled answer.
    text.len() >= WINDOW && periodic(&text.chars().rev().take(WINDOW).collect::<Vec<_>>())
}

pub(super) fn looping_response(response: &ModelResponse) -> bool {
    looping_tail(&response.text)
        || response
            .reasoning
            .as_ref()
            .is_some_and(|r| looping_tail(&r.text))
}

#[derive(Default)]
struct Channel(Vec<char>);

impl Channel {
    fn push(&mut self, text: &str) -> bool {
        for ch in text.chars() {
            self.0.push(ch);
            if self.0.len() == WINDOW {
                let looping = periodic(&self.0);
                self.0.drain(..STRIDE);
                if looping {
                    return true;
                }
            }
        }
        false
    }
}

#[derive(Default)]
pub(super) struct Watch {
    text: Mutex<Channel>,
    reasoning: Mutex<Channel>,
    detected: Notify,
}

impl Watch {
    pub(super) fn observe(&self, delta: &ModelDeltaData) {
        let (channel, text) = match delta {
            ModelDeltaData::Text { text } => (&self.text, text),
            ModelDeltaData::Reasoning { text } => (&self.reasoning, text),
            ModelDeltaData::ToolCall { .. } | ModelDeltaData::Usage { .. } => return,
        };
        if channel.lock().expect("repetition watch").push(text) {
            self.detected.notify_one();
        }
    }

    pub(super) async fn wait(watch: Option<&Self>) {
        match watch {
            Some(watch) => watch.detected.notified().await,
            None => std::future::pending().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_periods_use_scalars_and_allow_partial_copies() {
        assert!(!looping_tail(&"語".repeat(WINDOW - 1)));
        assert!(looping_tail(&"語".repeat(WINDOW)));
        assert!(looping_tail(&"abc文🙂".repeat(500)));
        let unit = "x".repeat(MAX_PERIOD - 1) + "y";
        assert!(looping_tail(&unit.repeat(8)));
        assert!(!looping_tail(&(unit + "z").repeat(8)));
        assert!(!looping_tail(&("ab".repeat(WINDOW) + "finished")));
    }

    #[test]
    fn numbered_records_stay_distinct_and_late_loops_cross_arbitrary_chunks() {
        let mut channel = Channel::default();
        for n in 0..2_000 {
            assert!(!channel.push(&format!("Item {n:05} is available.\n")));
            assert!(channel.0.len() < WINDOW);
        }
        assert!((0..WINDOW + STRIDE).any(|_| channel.push("あ")));
    }
}
