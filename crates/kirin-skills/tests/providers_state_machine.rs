//! Independent composition model: scope is a small visibility table, and winner
//! selection uses successive filtering rather than the registry's comparator.
use kirin_core::*;
use kirin_skills::*;
use proptest::prelude::*;
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct FixedProvider {
    name: String,
    rank: i8,
    skill: ActiveSkill,
    loads: Arc<AtomicUsize>,
}
impl SkillProvider for FixedProvider {
    fn list(&self) -> Result<SkillObservation> {
        SkillObservation::try_new(
            vec![SkillCandidate::try_new(
                self.skill.info.clone(),
                self.name.clone(),
                self.rank.into(),
                Value::Null,
            )?],
            true,
        )
    }
    fn get(&self, _: &SkillCandidate) -> Result<ActiveSkill> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        Ok(self.skill.clone())
    }
    fn reference(&self, _: &SkillCandidate, _: &str) -> Result<String> {
        Err(Error::Invalid("no resources".into()))
    }
}
#[derive(Debug, Clone)]
enum Command {
    Register {
        slot: usize,
        scope: u8,
        rank: i8,
        model: bool,
        user: bool,
    },
    Dispose(usize),
    Drop(usize),
    Invalidate(usize),
    LateInvalidate(usize),
    Observe,
}
#[derive(Debug, Clone)]
struct Row {
    active: bool,
    scope: u8,
    rank: i8,
    order: u64,
    model: bool,
    user: bool,
}
fn path(scope: u8) -> SkillLayer {
    let segments: &[&str] = match scope {
        1 => &["agent"],
        2 => &["agent", "nested"],
        3 => &["sibling"],
        _ => &[],
    };
    SkillLayer::try_new(segments.iter().map(|s| (*s).into()).collect()).unwrap()
}
fn definition(order: u64, model: bool, user: bool) -> ActiveSkill {
    let body = format!("body {order}");
    ActiveSkill::try_new(ActiveSkillData {
        resource_directory: None,
        info: SkillInfo::try_new(SkillInfoData {
            display_name: None,
            name: "research".into(),
            description: "Research".into(),
            digest: digest(&body),
            model_invocable: model,
            user_invocable: user,
        })
        .unwrap(),
        instructions: body,
        allowed_tools: vec![],
        references: vec![],
    })
    .unwrap()
}
fn depth(scope: u8) -> u8 {
    if scope == 2 { 2 } else { u8::from(scope != 0) }
}
fn winner(rows: &[Option<Row>], view: u8) -> Option<&Row> {
    let visible = |row: &&Row| {
        row.active
            && match view {
                0 => row.scope == 0,
                1 => row.scope == 0 || row.scope == 1,
                2 => row.scope != 3,
                3 => row.scope == 0 || row.scope == 3,
                _ => false,
            }
    };
    let candidates: Vec<_> = rows.iter().flatten().filter(visible).collect();
    let nearest = candidates.iter().map(|r| depth(r.scope)).max()?;
    let rank = candidates
        .iter()
        .filter(|r| depth(r.scope) == nearest)
        .map(|r| r.rank)
        .min()?;
    candidates
        .into_iter()
        .filter(|r| depth(r.scope) == nearest && r.rank == rank)
        .min_by_key(|r| r.order)
}
fn histories() -> impl Strategy<Value = Vec<Command>> {
    prop::collection::vec(
        prop_oneof![
            6 => (0usize..6, 0u8..4, -3i8..4, any::<bool>(), any::<bool>()).prop_map(|(slot,scope,rank,model,user)| Command::Register {slot,scope,rank,model,user}),
            2 => (0usize..6).prop_map(Command::Dispose),
            2 => (0usize..6).prop_map(Command::Drop),
            2 => (0usize..6).prop_map(Command::Invalidate),
            1 => (0usize..8).prop_map(Command::LateInvalidate),
            1 => Just(Command::Observe),
        ],
        1..64,
    )
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn precedence_policy_and_lifecycle_match_command_histories(commands in histories(), capacity in 0usize..6) {
        let registry = SkillLayers::try_new(capacity).unwrap();
        let loads = Arc::new(AtomicUsize::new(0));
        let views: Vec<_> = (0..4).map(|scope| registry.view(path(scope))).collect();
        let mut handles: Vec<Option<SkillRegistration>> = (0..6).map(|_| None).collect();
        let mut retired = Vec::<SkillRegistration>::new();
        let mut rows: Vec<Option<Row>> = vec![None; 6];
        let mut revision = 0;
        let mut order = 0;
        for (step, command) in commands.iter().enumerate() {
            let before = revision;
            match *command {
                Command::Register {slot,scope,rank,model,user} => {
                    let name = format!("source-{slot}");
                    let provider = Arc::new(FixedProvider { name: name.clone(), rank, skill: definition(order + 1, model, user), loads: loads.clone() });
                    // A slot's active provider may belong to another layer. Use
                    // its existing layer to exercise duplicate registration.
                    let duplicate = rows[slot].as_ref().is_some_and(|r| r.active);
                    let registration_scope = if duplicate { rows[slot].as_ref().unwrap().scope } else { scope };
                    let actual = registry.register_provider(path(registration_scope), &name, provider);
                    if duplicate { prop_assert!(matches!(actual, Err(Error::Invalid(_))), "step {step}: {command:?}"); }
                    else {
                        if let Some(old) = handles[slot].take() { retired.push(old); }
                        handles[slot] = Some(actual.unwrap());
                        order += 1; revision += 1;
                        rows[slot] = Some(Row {active:true,scope,rank,order,model,user});
                    }
                }
                Command::Dispose(slot) => {
                    let active = rows[slot].as_ref().is_some_and(|r| r.active);
                    let actual = handles[slot].as_ref().map(|h| h.dispose().unwrap()).unwrap_or(false);
                    prop_assert_eq!(actual, active, "step {}: {:?}", step, command);
                    if active { rows[slot].as_mut().unwrap().active = false; revision += 1; }
                }
                Command::Drop(slot) => {
                    drop(handles[slot].take());
                    if let Some(row) = rows[slot].as_mut() && row.active { row.active = false; revision += 1; }
                }
                Command::Invalidate(slot) => {
                    let active = rows[slot].as_ref().is_some_and(|r| r.active);
                    let actual = handles[slot].as_ref().map(|h| h.invalidate().unwrap()).unwrap_or(false);
                    prop_assert_eq!(actual, active, "step {}: {:?}", step, command);
                    if active { revision += 1; }
                }
                Command::LateInvalidate(index) => {
                    if let Some(old) = retired.get(index) { prop_assert!(!old.invalidate().unwrap()); }
                }
                Command::Observe => {}
            }
            prop_assert_eq!(registry.revision().unwrap(), revision, "step {}: {:?}", step, command);
            for (scope, view) in views.iter().enumerate() {
                if before != revision && !view.catalog().is_empty() {
                    let before_loads = loads.load(Ordering::SeqCst);
                    prop_assert!(matches!(view.activate("research"), Err(Error::Integrity)));
                    prop_assert_eq!(loads.load(Ordering::SeqCst), before_loads, "stale selection read a body at step {}: {:?}", step, command);
                }
                view.refresh().unwrap();
                let expected = winner(&rows, scope as u8);
                prop_assert_eq!(view.catalog().len(), usize::from(expected.is_some()), "step {}: {:?}, rows {:?}", step, command, rows);
                if let Some(row) = expected {
                    prop_assert_eq!(&view.activate("research").unwrap().instructions, &format!("body {}", row.order));
                    for (origin, allowed) in [(SkillOrigin::Model,row.model), (SkillOrigin::User,row.user)] {
                        prop_assert_eq!(view.catalog_for(origin).len(), usize::from(allowed));
                        let before_loads = loads.load(Ordering::SeqCst);
                        prop_assert_eq!(view.activate_for("research", origin).is_ok(), allowed, "step {}: {:?}", step, command);
                        prop_assert_eq!(loads.load(Ordering::SeqCst) - before_loads, usize::from(allowed), "policy/body-access mismatch at step {}: {:?}, origin {:?}, rows {:?}", step, command, origin, rows);
                    }
                } else {
                    let before_loads = loads.load(Ordering::SeqCst);
                    prop_assert!(view.activate("research").is_err());
                    prop_assert_eq!(loads.load(Ordering::SeqCst), before_loads, "missing selection read a body at step {}: {:?}", step, command);
                }
            }
        }
    }
}
