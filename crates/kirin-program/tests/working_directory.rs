use kirin_program::{
    ProgramLimits, ProgramLimitsData, ProgramStatus, PythonProcess, PythonProgram,
    TypeScriptProcess, TypeScriptProgram,
};
use kirin_runtime::{ScopedRuntime, ScopedToolRegistry, ScopedToolbox};
use kirin_skills::SkillLayer;
use proptest::prelude::*;
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "kirin-python-cwd-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
    fn child(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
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
fn view() -> (
    ScopedToolRegistry,
    kirin_runtime::RuntimeScope,
    ScopedToolbox,
) {
    let runtime = ScopedRuntime::try_new(4, 4).unwrap();
    let scope = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 4)
        .unwrap();
    let registry = runtime.try_tool_registry(4).unwrap();
    let view = registry.view(&scope).unwrap();
    (registry, scope, view)
}
#[tokio::test]
async fn typescript_explicit_directory_is_inherited_and_reset_between_runs() {
    let directory = Directory::new();
    let selected = directory.child("日本語 with spaces");
    std::fs::create_dir(&selected).unwrap();
    std::fs::write(selected.join("marker.txt"), "selected").unwrap();
    let selected = selected.canonicalize().unwrap();
    let process = TypeScriptProcess::try_new(
        std::env::var_os("KIRIN_TEST_NODE")
            .expect("KIRIN_TEST_NODE required")
            .into(),
        ProgramLimits::try_new(ProgramLimitsData {
            timeout: Duration::from_secs(20),
            output_bytes: 4096,
            calls: 4,
            parallel: 1,
            queue_capacity: 1,
        })
        .unwrap(),
    )
    .unwrap()
    .try_with_working_directory(selected.clone())
    .unwrap();
    assert_eq!(process.working_directory(), selected);
    let (_registry, scope, view) = view();
    let host = std::env::current_dir().unwrap();
    let report = process.run(&TypeScriptProgram::try_new(r#"
        const {readFileSync} = await import('node:fs');
        const {execFileSync} = await import('node:child_process');
        const value = {cwd:process.cwd(), marker:readFileSync('marker.txt','utf8'),
            child:execFileSync(process.execPath,['-e','process.stdout.write(process.cwd())'],{encoding:'utf8'})};
        process.chdir('..');
        return value;
    "#.into()).unwrap(), view.clone(), None, CancellationToken::new()).await.unwrap();
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(
        report.returned_value(),
        Some(&serde_json::json!({"cwd":selected,"marker":"selected","child":selected}))
    );
    let next = process
        .run(
            &TypeScriptProgram::try_new("return process.cwd();".into()).unwrap(),
            view,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(next.returned_value(), Some(&serde_json::json!(selected)));
    assert_eq!(std::env::current_dir().unwrap(), host);
    scope.dispose().await.unwrap();
}
fn populate(path: &Path, id: u8) {
    std::fs::create_dir(path).unwrap();
    std::fs::write(path.join("owner.json"), id.to_string()).unwrap();
}

#[test]
fn configuration_requires_an_absolute_existing_directory() {
    let root = Directory::new();
    let file = root.child("file");
    std::fs::write(&file, "file").unwrap();
    for invalid in [PathBuf::from("."), root.child("missing"), file] {
        assert!(process().try_with_working_directory(invalid).is_err());
    }
    let default = process();
    assert_eq!(
        default.working_directory(),
        std::env::current_dir().unwrap().canonicalize().unwrap()
    );
    let explicit = process()
        .try_with_working_directory(root.0.clone())
        .unwrap();
    assert_eq!(explicit.working_directory(), root.0);
}

#[tokio::test]
async fn concurrent_processes_and_their_subprocesses_use_the_selected_directory() {
    let root = Directory::new();
    let first = root.child("first 日本語");
    let second = root.child("second space");
    populate(&first, 1);
    populate(&second, 2);
    let a = process().try_with_working_directory(first.clone()).unwrap();
    let b = process()
        .try_with_working_directory(second.clone())
        .unwrap();
    let code = PythonProgram::try_new(
        "import os, pathlib, subprocess, sys\nprint(pathlib.Path('owner.json').read_text())\nprint(subprocess.check_output([sys.executable, '-I', '-c', 'import os; print(os.getcwd())'], text=True), end='')\npathlib.Path('result').write_text(pathlib.Path('owner.json').read_text())".into(),
    ).unwrap();
    let (_registry, scope, view) = view();
    let before = std::env::current_dir().unwrap();
    let (a, b) = tokio::join!(
        a.run(&code, view.clone(), None, CancellationToken::new()),
        b.run(&code, view, None, CancellationToken::new())
    );
    for (result, path, id) in [(a, first, 1), (b, second, 2)] {
        let report = result.unwrap();
        assert_eq!(report.status(), &ProgramStatus::Completed);
        assert_eq!(report.stdout(), format!("{id}\n{}\n", path.display()));
        assert_eq!(
            std::fs::read_to_string(path.join("result")).unwrap(),
            id.to_string()
        );
        assert!(report.dispatches().is_empty());
    }
    assert_eq!(std::env::current_dir().unwrap(), before);
    scope.dispose().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn configured_symlinks_are_resolved_before_the_interpreter_is_launched() {
    let root = Directory::new();
    let first = root.child("first");
    let second = root.child("second");
    populate(&first, 1);
    populate(&second, 2);
    let alias = root.child("alias");
    std::os::unix::fs::symlink(&first, &alias).unwrap();
    let process = process().try_with_working_directory(alias.clone()).unwrap();
    assert_eq!(process.working_directory(), first);
    std::fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(&second, &alias).unwrap();
    let (_registry, scope, view) = view();
    let report = process
        .run(
            &PythonProgram::try_new(
                "from pathlib import Path\nprint(Path('owner.json').read_text())".into(),
            )
            .unwrap(),
            view,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(report.stdout(), "1\n");
    scope.dispose().await.unwrap();
}

#[derive(Clone, Debug)]
enum Command {
    Select(usize),
    Remove(usize),
    Restore(usize),
    Run(bool),
    Invalid(bool),
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        3 => (0usize..2).prop_map(Command::Select),
        2 => (0usize..2).prop_map(Command::Remove),
        2 => (0usize..2).prop_map(Command::Restore),
        4 => any::<bool>().prop_map(Command::Run),
        1 => any::<bool>().prop_map(Command::Invalid),
    ]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn directory_configuration_and_filesystem_histories(commands in prop::collection::vec(command(), 1..=12)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let root = Directory::new();
            let paths = [root.child("zero"), root.child("one")];
            for (id, path) in paths.iter().enumerate() { populate(path, id as u8); }
            let wander = root.child("wander");
            std::fs::create_dir(&wander).unwrap();
            let file = root.child("file");
            std::fs::write(&file, "file").unwrap();
            let mut configured = process().try_with_working_directory(paths[0].clone()).unwrap();
            let mut exists = [true, true];
            let mut selected = 0;
            let (_registry, scope, view) = view();
            let host_directory = std::env::current_dir().unwrap();
            for (step, command) in commands.iter().enumerate() {
                match *command {
                    Command::Select(id) => {
                        let result = process().try_with_working_directory(paths[id].clone());
                        prop_assert_eq!(result.is_ok(), exists[id], "step {}: {:?}", step, command);
                        if let Ok(replacement) = result { configured = replacement; selected = id; }
                    }
                    Command::Remove(id) => {
                        if exists[id] { std::fs::remove_dir_all(&paths[id]).unwrap(); }
                        exists[id] = false;
                    }
                    Command::Restore(id) => {
                        if !exists[id] { populate(&paths[id], id as u8); }
                        exists[id] = true;
                    }
                    Command::Run(_) => {}
                    Command::Invalid(relative) => {
                        let invalid = if relative { PathBuf::from(".") } else { file.clone() };
                        prop_assert!(process().try_with_working_directory(invalid).is_err());
                    }
                }
                let mut source = "from pathlib import Path\nimport os\nprint(Path('owner.json').read_text())\nprint(os.getcwd())".to_owned();
                if matches!(command, Command::Run(true)) {
                    source.push_str(&format!("\nos.chdir({})", serde_json::to_string(&wander).unwrap()));
                }
                let report = configured.run(&PythonProgram::try_new(source).unwrap(), view.clone(), None, CancellationToken::new()).await;
                prop_assert_eq!(report.is_ok(), exists[selected], "step {}: {:?}", step, command);
                if let Ok(report) = report {
                    prop_assert_eq!(report.status(), &ProgramStatus::Completed, "step {}: {:?}", step, command);
                    prop_assert_eq!(report.stdout(), format!("{selected}\n{}\n", paths[selected].display()), "step {}: {:?}", step, command);
                    prop_assert!(report.dispatches().is_empty());
                }
                prop_assert_eq!(configured.working_directory(), &paths[selected]);
                prop_assert_eq!(std::env::current_dir().unwrap(), host_directory.clone());
            }
            scope.dispose().await.unwrap();
            Ok(())
        })?;
    }
}
