use kirin_program::{
    ProgramLimits, ProgramLimitsData, ProgramStatus, PythonProcess, PythonProgram,
};
use kirin_runtime::ScopedRuntime;
use kirin_skills::SkillLayer;
use proptest::prelude::*;
use std::{collections::BTreeMap, path::PathBuf, process::Command, time::Duration};
use tokio_util::sync::CancellationToken;

fn process() -> PythonProcess {
    PythonProcess::try_new(
        std::env::var_os("KIRIN_TEST_PYTHON")
            .map(PathBuf::from)
            .unwrap_or_else(|| "/usr/bin/python3".into()),
        ProgramLimits::try_new(ProgramLimitsData {
            timeout: Duration::from_secs(5),
            output_bytes: 4096,
            calls: 4,
            parallel: 1,
            queue_capacity: 1,
        })
        .unwrap(),
    )
    .unwrap()
}

#[test]
fn ambient_environment_is_not_inherited() {
    // Change only this dedicated test process's environment, never the test host.
    let cases: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("fixtures/deepseek_program_environment.json")).unwrap();
    #[cfg(unix)]
    let guard = guarded_interpreter();
    for case in cases {
        let ambient: BTreeMap<String, String> =
            serde_json::from_value(case["ambient"].clone()).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--ignored", "--exact", "environment_child", "--nocapture"])
            .envs(ambient)
            .env("KIRIN_ENV_CHILD", "1")
            .env("KIRIN_AMBIENT_CREDENTIAL", "should-not-be-inherited");
        #[cfg(unix)]
        command.env("KIRIN_TEST_PYTHON", guard.0.join("python"));
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "case {}: stdout: {}\nstderr: {}",
            case["name"],
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(unix)]
struct GuardedInterpreter(PathBuf);
#[cfg(unix)]
impl Drop for GuardedInterpreter {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[cfg(unix)]
fn guarded_interpreter() -> GuardedInterpreter {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let directory = std::env::temp_dir().join(format!(
        "kirin-environment-bootstrap-{}",
        std::process::id()
    ));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let guard = GuardedInterpreter(directory);
    let executable = std::env::var_os("KIRIN_TEST_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/usr/bin/python3".into());
    let quoted = executable.to_str().unwrap().replace('\'', "'\\''");
    let path = guard.0.join("python");
    // This guard runs before Python starts: clearing only os.environ in user
    // code would not pass. Shell builtins work even with the fixture's empty PATH.
    std::fs::write(&path, format!("#!/bin/sh\nif [ \"${{KIRIN_ENV_CHILD+x}}\" = x ]; then exit 97; fi\nexec '{quoted}' \"$@\"\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    guard
}

#[ignore = "invoked in a separate process with a controlled ambient environment"]
#[tokio::test]
async fn environment_child() {
    assert_eq!(std::env::var("KIRIN_ENV_CHILD").unwrap(), "1");
    let runtime = ScopedRuntime::try_new(4, 4).unwrap();
    let scope = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 4)
        .unwrap();
    let registry = runtime.try_tool_registry(4).unwrap();
    let report = process().run(
        &PythonProgram::try_new("import os, subprocess, sys\nprint(len(os.environ))\nprint(subprocess.check_output([sys.executable, '-I', '-c', \"import os; print('KIRIN_AMBIENT_CREDENTIAL' in os.environ)\"], text=True), end='')".into()).unwrap(),
        registry.view(&scope).unwrap(), None, CancellationToken::new(),
    ).await.unwrap();
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(report.stdout(), "0\nFalse\n");
    assert_eq!(
        std::env::var("KIRIN_AMBIENT_CREDENTIAL").unwrap(),
        "should-not-be-inherited"
    );
    scope.dispose().await.unwrap();
}

async fn run(process: &PythonProcess, source: &str) -> kirin_program::ProgramReport {
    let runtime = ScopedRuntime::try_new(4, 4).unwrap();
    let scope = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 4)
        .unwrap();
    let registry = runtime.try_tool_registry(4).unwrap();
    let report = process
        .run(
            &PythonProgram::try_new(source.into()).unwrap(),
            registry.view(&scope).unwrap(),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    scope.dispose().await.unwrap();
    report
}

#[test]
fn environment_configuration_is_checked_before_construction() {
    let entry = |name: &str, value: &str| BTreeMap::from([(name.to_owned(), value.to_owned())]);
    for invalid in [
        entry("", "value"),
        entry("A=B", "value"),
        entry("A\0B", "value"),
        entry("A", "value\0"),
        entry("A", &"x".repeat(65_534)),
        BTreeMap::from([("PATH".into(), "one".into()), ("Path".into(), "two".into())]),
    ] {
        assert!(process().try_with_environment(invalid).is_err());
    }
    let maximum = entry("A", &"x".repeat(65_533));
    let configured = process().try_with_environment(maximum.clone()).unwrap();
    assert_eq!(configured.environment(), &maximum);
    let maximum_entries = (0..128)
        .map(|index| (format!("KIRIN_{index}"), String::new()))
        .collect::<BTreeMap<_, _>>();
    assert!(
        process()
            .try_with_environment(maximum_entries.clone())
            .is_ok()
    );
    let mut too_many = maximum_entries;
    too_many.insert("EXTRA".into(), "".into());
    assert!(process().try_with_environment(too_many).is_err());
    assert!(process().environment().is_empty());
}

#[tokio::test]
async fn explicit_environment_is_exact_and_inherited_by_subprocesses() {
    let environment = BTreeMap::from([
        ("KIRIN_SELECTED".into(), "日本語 space\nline".into()),
        ("EMPTY".into(), "".into()),
        ("LC_CTYPE".into(), "explicit".into()),
    ]);
    let configured = process().try_with_environment(environment.clone()).unwrap();
    let report = run(&configured, "import json, os, subprocess, sys\nprint(json.dumps(dict(os.environ)))\nprint(subprocess.check_output([sys.executable, '-I', '-c', \"import os, json; print(json.dumps({k: os.environ[k] for k in ['KIRIN_SELECTED', 'EMPTY']}))\"], text=True), end='')").await;
    assert_eq!(report.status(), &ProgramStatus::Completed);
    let lines = report.stdout().lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 2);
    assert_eq!(
        serde_json::from_str::<BTreeMap<String, String>>(lines[0]).unwrap(),
        environment
    );
    assert_eq!(
        serde_json::from_str::<BTreeMap<String, String>>(lines[1]).unwrap(),
        BTreeMap::from([
            ("KIRIN_SELECTED".into(), "日本語 space\nline".into()),
            ("EMPTY".into(), "".into())
        ])
    );
    let changed = run(
        &configured,
        "import os\nos.environ.clear()\nos.environ['LOCAL'] = 'only-this-run'",
    )
    .await;
    assert_eq!(changed.status(), &ProgramStatus::Completed);
    let next = run(
        &configured,
        "import os, json\nprint(json.dumps(dict(os.environ)))",
    )
    .await;
    assert_eq!(next.status(), &ProgramStatus::Completed);
    assert_eq!(
        serde_json::from_str::<BTreeMap<String, String>>(next.stdout()).unwrap(),
        environment
    );
}

#[tokio::test]
async fn concurrent_evaluators_keep_separate_environments() {
    let a = process()
        .try_with_environment(BTreeMap::from([("KIRIN_SELECTED".into(), "a".into())]))
        .unwrap();
    let b = process()
        .try_with_environment(BTreeMap::from([("KIRIN_SELECTED".into(), "b".into())]))
        .unwrap();
    let source = "import os, asyncio\nawait asyncio.sleep(0.02)\nprint(os.environ['KIRIN_SELECTED'])\nos.environ.clear()";
    let before = std::env::var_os("KIRIN_SELECTED");
    let (a, b) = tokio::join!(run(&a, source), run(&b, source));
    assert_eq!(a.status(), &ProgramStatus::Completed);
    assert_eq!(b.status(), &ProgramStatus::Completed);
    assert_eq!(a.stdout(), "a\n");
    assert_eq!(b.stdout(), "b\n");
    assert_eq!(std::env::var_os("KIRIN_SELECTED"), before);
}

#[derive(Clone, Debug)]
enum Operation {
    Set(usize, String),
    Remove(usize),
    Clear,
    Invalid(usize),
    Run(bool),
}
fn operation() -> impl Strategy<Value = Operation> {
    prop_oneof![
        4 => (0usize..3, prop_oneof![Just(String::new()), Just("日本語 space".to_owned()), "[a-z0-9]{0,20}"]).prop_map(|(key, value)| Operation::Set(key, value)),
        2 => (0usize..3).prop_map(Operation::Remove),
        1 => Just(Operation::Clear),
        2 => (0usize..4).prop_map(Operation::Invalid),
        3 => any::<bool>().prop_map(Operation::Run),
    ]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn environment_configuration_and_program_mutation_histories(operations in prop::collection::vec(operation(), 1..=12)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let mut expected = BTreeMap::<String, String>::new();
            let mut configured = process();
            let host = std::env::vars_os().collect::<BTreeMap<_, _>>();
            for (step, operation) in operations.iter().enumerate() {
                let mut candidate = expected.clone();
                let accepted = match operation {
                    Operation::Set(key, value) => { candidate.insert(format!("KIRIN_VALUE_{key}"), value.clone()); true }
                    Operation::Remove(key) => { candidate.remove(&format!("KIRIN_VALUE_{key}")); true }
                    Operation::Clear => { candidate.clear(); true }
                    Operation::Invalid(kind) => {
                        let (name, value) = match kind { 0 => ("", "value"), 1 => ("BAD=NAME", "value"), 2 => ("BAD\0NAME", "value"), _ => ("BAD_VALUE", "value\0") };
                        candidate.insert(name.into(), value.into()); false
                    }
                    Operation::Run(_) => true,
                };
                if !matches!(operation, Operation::Run(_)) {
                    let replacement = process().try_with_environment(candidate.clone());
                    prop_assert_eq!(replacement.is_ok(), accepted, "step {}: {:?}", step, operation);
                    if let Ok(replacement) = replacement { configured = replacement; expected = candidate; }
                }
                let mut source = "import os, json\nprint(json.dumps(dict(os.environ), sort_keys=True))".to_owned();
                if matches!(operation, Operation::Run(true)) { source.push_str("\nos.environ.clear()\nos.environ['KIRIN_PROGRAM_ONLY'] = 'local'"); }
                let report = run(&configured, &source).await;
                prop_assert_eq!(report.status(), &ProgramStatus::Completed, "step {}: {:?}", step, operation);
                let observed = serde_json::from_str::<BTreeMap<String, String>>(report.stdout()).unwrap();
                prop_assert_eq!(observed, expected.clone(), "step {}: {:?}", step, operation);
                prop_assert_eq!(configured.environment(), &expected);
                prop_assert!(report.dispatches().is_empty());
                prop_assert!(std::env::vars_os().collect::<BTreeMap<_, _>>() == host);
            }
            Ok(())
        })?;
    }
}
