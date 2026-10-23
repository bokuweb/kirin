use super::*;

// Missing usage is sticky: partial billing must never look like a complete total.
#[derive(Default)]
pub(super) struct StepUsage {
    total: Option<ModelUsageData>,
    incomplete: bool,
}
impl StepUsage {
    pub(super) fn add(&mut self, next: Option<ModelUsage>) {
        let Some(next) = next else {
            self.incomplete = true;
            return;
        };
        if self.incomplete {
            return;
        }
        let next = next.into_data();
        let Some(total) = &mut self.total else {
            self.total = Some(next);
            return;
        };
        let (Some(input), Some(output)) = (
            total.input_tokens.checked_add(next.input_tokens),
            total.output_tokens.checked_add(next.output_tokens),
        ) else {
            self.incomplete = true;
            return;
        };
        total.input_tokens = input;
        total.output_tokens = output;
        fn add(a: Option<u64>, b: Option<u64>) -> Option<u64> {
            a?.checked_add(b?)
        }
        total.total_tokens = add(total.total_tokens, next.total_tokens);
        total.cache_read_tokens = add(total.cache_read_tokens, next.cache_read_tokens);
        total.cache_write_tokens = add(total.cache_write_tokens, next.cache_write_tokens);
        total.reasoning_tokens = add(total.reasoning_tokens, next.reasoning_tokens);
    }
    fn finish(self) -> Option<ModelUsage> {
        if self.incomplete {
            None
        } else {
            self.total
                .map(|u| ModelUsage::try_new(u).expect("checked usage"))
        }
    }
}
impl Engine<'_> {
    pub(super) fn lifecycle(&self, s: &RunState, data: RunLifecycleData) {
        self.events.emit(
            Event::try_new(EventData {
                kind: "run_lifecycle".into(),
                revision: s.cp.revision,
                model_turns: s.progress.model_turns,
                tool_calls: s.progress.tool_calls,
                tool: None,
                model_attempt: None,
                model_delta: None,
                lifecycle: Some(RunLifecycle::try_new(data).expect("positive lifecycle counters")),
            })
            .expect("validated lifecycle"),
        );
    }
    pub(super) fn journal(s: &mut RunState, data: RunLifecycleData) -> Result<()> {
        s.cp.run_journal = Some(
            s.cp.run_journal
                .as_ref()
                .ok_or(Error::Integrity)?
                .try_append(RunLifecycle::try_new(data)?)?,
        );
        Ok(())
    }
    pub(super) async fn start_step(&self, s: &mut RunState) -> Result<()> {
        s.steps = s
            .steps
            .checked_add(1)
            .ok_or_else(|| Error::Invalid("step counter exhausted".into()))?;
        Self::journal(
            s,
            RunLifecycleData::StepStart {
                turn: s.cp.turn,
                step: s.steps,
            },
        )?;
        // An accepted model request must have a durable step/start, including
        // finalization requests. Failed persistence never authorizes dispatch.
        self.commit(s).await?;
        s.step = Some(StepUsage::default());
        self.lifecycle(
            s,
            RunLifecycleData::StepStart {
                turn: s.cp.turn,
                step: s.steps,
            },
        );
        Ok(())
    }
    pub(super) fn end_step(&self, s: &mut RunState) {
        if let Some(step) = s.step.take() {
            let event = RunLifecycleData::StepEnd {
                turn: s.cp.turn,
                step: s.steps,
                usage: step.finish(),
            };
            Self::journal(s, event.clone()).expect("an admitted step has room for its closer");
            self.lifecycle(s, event);
        }
    }
}
