use crate::*;

// Budget permits 10,000 model steps plus one finalization step. Each step
// contributes two boundaries, surrounded by turn/start and turn/end.
const MAX_STEPS: u32 = 10_001;
const MAX_EVENTS: usize = 2 + 2 * MAX_STEPS as usize;

pub(crate) fn validate(data: &RunJournalData) -> Result<()> {
    let invalid = || Error::Invalid("run journal sequence".into());
    if data.events.is_empty() || data.events.len() > MAX_EVENTS {
        return Err(invalid());
    }
    let RunLifecycleData::TurnStart { turn } = *data.events[0] else {
        return Err(invalid());
    };
    let mut step = 0;
    let mut open = false;
    let mut closed = false;
    for event in &data.events[1..] {
        if closed {
            return Err(invalid());
        }
        match &**event {
            RunLifecycleData::StepStart { turn: t, step: n }
                if *t == turn && !open && *n == step + 1 && *n <= MAX_STEPS =>
            {
                step = *n;
                open = true;
            }
            RunLifecycleData::StepEnd {
                turn: t, step: n, ..
            } if *t == turn && open && *n == step => {
                open = false;
            }
            RunLifecycleData::TurnEnd { turn: t, .. } if *t == turn && !open => {
                closed = true;
            }
            _ => return Err(invalid()),
        }
    }
    Ok(())
}
impl RunJournal {
    pub fn try_start(turn: u64) -> Result<Self> {
        Self::try_new(RunJournalData {
            events: vec![RunLifecycle::try_new(RunLifecycleData::TurnStart { turn })?],
        })
    }
    /// Append without changing the existing validated instance on rejection.
    pub fn try_append(&self, event: RunLifecycle) -> Result<Self> {
        let mut data = self.to_data();
        data.events.push(event);
        Self::try_new(data)
    }
    pub fn turn(&self) -> u64 {
        match &*self.events[0] {
            RunLifecycleData::TurnStart { turn } => *turn,
            _ => unreachable!("validated journal starts a turn"),
        }
    }
    /// Deterministically supply only missing closers, without inventing usage.
    pub fn repair_interrupted(&self) -> (Self, usize) {
        let mut data = self.to_data();
        let last = data.events.last().expect("nonempty validated journal");
        if matches!(&**last, RunLifecycleData::TurnEnd { .. }) {
            return (self.clone(), 0);
        }
        let mut count = 1;
        if let RunLifecycleData::StepStart { turn, step } = &**last {
            let event = RunLifecycle::try_new(RunLifecycleData::StepEnd {
                turn: *turn,
                step: *step,
                usage: None,
            })
            .expect("checked counters");
            data.events.push(event);
            count += 1;
        }
        data.events.push(
            RunLifecycle::try_new(RunLifecycleData::TurnEnd {
                turn: self.turn(),
                reason: Termination::Interrupted,
            })
            .expect("checked turn"),
        );
        (
            Self::try_new(data).expect("closers preserve journal invariants"),
            count,
        )
    }
}
