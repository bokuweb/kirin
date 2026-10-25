use kirin_program::*;
use kirin_runtime::{ScopedRuntime, ScopedToolbox};
use kirin_skills::SkillLayer;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

struct Workspace(PathBuf);
impl Workspace {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "kirin-run-options-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        let workspace = Self(path.canonicalize().unwrap());
        for id in 0..3 {
            workspace.restore(id);
        }
        workspace
    }
    fn directory(&self, id: usize) -> PathBuf {
        self.0.join(format!("日本語 space {id}"))
    }
    fn restore(&self, id: usize) {
        let path = self.directory(id);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("owner.json"), id.to_string()).unwrap();
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn options(
    cwd: Option<PathBuf>,
    timeout: Option<ProgramTimeout>,
) -> kirin_core::Result<ProgramRunOptions> {
    ProgramRunOptions::try_new(ProgramRunOptionsData {
        working_directory: cwd,
        timeout,
    })
}
fn limits() -> ProgramLimits {
    ProgramLimits::try_new_with_max_timeout(
        ProgramLimitsData {
            timeout: Duration::from_secs(20),
            output_bytes: 4096,
            calls: 4,
            parallel: 1,
            queue_capacity: 1,
        },
        Duration::from_secs(30),
    )
    .unwrap()
}
enum Process {
    Python(PythonProcess),
    TypeScript(TypeScriptProcess),
}
impl Process {
    fn new(typescript: bool, cwd: &Path) -> Self {
        if typescript {
            Self::TypeScript(
                TypeScriptProcess::try_new(
                    std::env::var_os("KIRIN_TEST_NODE")
                        .expect("KIRIN_TEST_NODE required")
                        .into(),
                    limits(),
                )
                .unwrap()
                .try_with_working_directory(cwd.into())
                .unwrap(),
            )
        } else {
            Self::Python(
                PythonProcess::try_new(
                    std::env::var_os("KIRIN_TEST_PYTHON")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| "/usr/bin/python3".into()),
                    limits(),
                )
                .unwrap()
                .try_with_working_directory(cwd.into())
                .unwrap(),
            )
        }
    }
    async fn run(
        &self,
        options: &ProgramRunOptions,
        view: ScopedToolbox,
        change: bool,
    ) -> kirin_core::Result<ProgramReport> {
        match self {
            Self::Python(process) => process.run_with_options(&PythonProgram::try_new(format!("import os, json, pathlib, subprocess, sys\nv = {{'cwd':os.getcwd(), 'owner':json.loads(pathlib.Path('owner.json').read_text()), 'child':subprocess.check_output([sys.executable, '-I', '-c', 'import os; print(os.getcwd())'], text=True).strip()}}\nprint(json.dumps(v))\n{}", if change { "os.chdir('..')" } else { "" })).unwrap(), options, view, None, CancellationToken::new()).await,
            Self::TypeScript(process) => process.run_with_options(&TypeScriptProgram::try_new(format!("const {{readFileSync}} = await import('node:fs'); const {{execFileSync}} = await import('node:child_process'); const value = {{cwd:process.cwd(), owner:JSON.parse(readFileSync('owner.json','utf8')),child:execFileSync(process.execPath,['-e','process.stdout.write(process.cwd())'],{{encoding:'utf8'}})}}; {} return value;", if change { "process.chdir('..');" } else { "" })).unwrap(), options, view, None, CancellationToken::new()).await,
        }
    }
}
fn observed(report: &ProgramReport) -> Value {
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert!(report.dispatches().is_empty());
    report
        .returned_value()
        .cloned()
        .unwrap_or_else(|| serde_json::from_str(report.stdout()).unwrap())
}
fn expected(workspace: &Workspace, id: usize) -> Value {
    json!({"cwd":workspace.directory(id), "owner":id, "child":workspace.directory(id)})
}

#[tokio::test]
async fn shared_reference_directory_cases_use_actual_processes() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/deepseek_program_cwd.json")).unwrap();
    let workspace = Workspace::new();
    let runtime = ScopedRuntime::try_new(4, 4).unwrap();
    let scope = runtime.try_scope(SkillLayer::default(), 4).unwrap();
    let registry = runtime.try_tool_registry(4).unwrap();
    let view = registry.view(&scope).unwrap();
    for ts in [false, true] {
        let process = Process::new(ts, &workspace.directory(0));
        for case in &cases {
            let path = case["cwd"].as_str().map(|path| {
                PathBuf::from(
                    path.replace("$ONE", workspace.directory(1).to_str().unwrap())
                        .replace("$TWO", workspace.directory(2).to_str().unwrap()),
                )
            });
            let checked = options(path, None);
            assert_eq!(
                checked.is_ok(),
                case["accepted"].as_bool().unwrap(),
                "{} backend {ts}",
                case["name"]
            );
            if let Ok(checked) = checked {
                let report = process.run(&checked, view.clone(), false).await.unwrap();
                assert_eq!(
                    observed(&report),
                    expected(&workspace, case["selected"].as_u64().unwrap() as usize),
                    "{} backend {ts}",
                    case["name"]
                );
            }
        }
    }
    scope.dispose().await.unwrap();
}

#[tokio::test]
async fn combined_directory_and_timeout_override_preserves_host_maximum() {
    let workspace = Workspace::new();
    let runtime = ScopedRuntime::try_new(4, 4).unwrap();
    let scope = runtime.try_scope(SkillLayer::default(), 4).unwrap();
    let registry = runtime.try_tool_registry(4).unwrap();
    let view = registry.view(&scope).unwrap();
    let limits = || {
        ProgramLimits::try_new_with_max_timeout(
            ProgramLimitsData {
                timeout: Duration::from_millis(50),
                output_bytes: 4096,
                calls: 4,
                parallel: 1,
                queue_capacity: 1,
            },
            Duration::from_millis(200),
        )
        .unwrap()
    };
    let checked = options(
        Some(workspace.directory(1)),
        Some(ProgramTimeout::try_from_millis(f64::MAX).unwrap()),
    )
    .unwrap();
    let python = PythonProcess::try_new(
        std::env::var_os("KIRIN_TEST_PYTHON")
            .unwrap_or_else(|| "/usr/bin/python3".into())
            .into(),
        limits(),
    )
    .unwrap();
    let node = TypeScriptProcess::try_new(
        std::env::var_os("KIRIN_TEST_NODE")
            .expect("KIRIN_TEST_NODE required")
            .into(),
        limits(),
    )
    .unwrap();
    let started = std::time::Instant::now();
    let result = python
        .run_with_options(
            &PythonProgram::try_new("while True: pass".into()).unwrap(),
            &checked,
            view.clone(),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.status(), &ProgramStatus::TimedOut);
    let result = node
        .run_with_options(
            &TypeScriptProgram::try_new("while (true) {}".into()).unwrap(),
            &checked,
            view,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.status(), &ProgramStatus::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(10));
    scope.dispose().await.unwrap();
}

#[test]
fn options_validate_before_construction_and_retain_checked_timeout() {
    let workspace = Workspace::new();
    let file = workspace.0.join("file");
    std::fs::write(&file, "file").unwrap();
    for path in [
        PathBuf::from("."),
        PathBuf::from(""),
        workspace.0.join("absent"),
        file,
    ] {
        assert!(options(Some(path), None).is_err());
    }
    let timeout = ProgramTimeout::try_from_millis(12.5).unwrap();
    let selected = options(Some(workspace.directory(1)), Some(timeout)).unwrap();
    assert_eq!(
        selected.working_directory(),
        Some(workspace.directory(1).as_path())
    );
    assert!(selected.timeout().is_some());
    let defaults = options(None, None).unwrap();
    assert!(defaults.working_directory().is_none() && defaults.timeout().is_none());
}

#[tokio::test]
async fn simultaneous_overrides_share_no_mutable_directory_state() {
    let workspace = Workspace::new();
    let runtime = ScopedRuntime::try_new(4, 4).unwrap();
    let scope = runtime.try_scope(SkillLayer::default(), 4).unwrap();
    let registry = runtime.try_tool_registry(4).unwrap();
    let view = registry.view(&scope).unwrap();
    let host = std::env::current_dir().unwrap();
    let first = options(Some(workspace.directory(1)), None).unwrap();
    let second = options(Some(workspace.directory(2)), None).unwrap();
    let defaults = options(None, None).unwrap();
    for typescript in [false, true] {
        let process = Process::new(typescript, &workspace.directory(0));
        let (a, b) = tokio::join!(
            process.run(&first, view.clone(), true),
            process.run(&second, view.clone(), false)
        );
        assert_eq!(observed(&a.unwrap()), expected(&workspace, 1));
        assert_eq!(observed(&b.unwrap()), expected(&workspace, 2));
        assert_eq!(
            observed(&process.run(&defaults, view.clone(), false).await.unwrap()),
            expected(&workspace, 0)
        );
        assert_eq!(std::env::current_dir().unwrap(), host);
    }
    scope.dispose().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn checked_override_resolves_symlinks_and_missing_directory_fails_launch() {
    let workspace = Workspace::new();
    let alias = workspace.0.join("alias");
    std::os::unix::fs::symlink(workspace.directory(1), &alias).unwrap();
    let checked = options(Some(alias.clone()), None).unwrap();
    std::fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(workspace.directory(2), &alias).unwrap();
    let runtime = ScopedRuntime::try_new(4, 4).unwrap();
    let scope = runtime.try_scope(SkillLayer::default(), 4).unwrap();
    let registry = runtime.try_tool_registry(4).unwrap();
    let view = registry.view(&scope).unwrap();
    for ts in [false, true] {
        let process = Process::new(ts, &workspace.directory(0));
        assert_eq!(
            observed(&process.run(&checked, view.clone(), false).await.unwrap()),
            expected(&workspace, 1)
        );
    }
    std::fs::remove_dir_all(workspace.directory(1)).unwrap();
    for ts in [false, true] {
        let process = Process::new(ts, &workspace.directory(0));
        assert!(process.run(&checked, view.clone(), false).await.is_err());
    }
    scope.dispose().await.unwrap();
}

#[derive(Debug, Clone)]
enum Command {
    Run(Option<usize>, bool),
    Remove(usize),
    Restore(usize),
    Invalid(bool),
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        5 => (prop::option::of(1usize..3), any::<bool>()).prop_map(|(id, change)| Command::Run(id,change)),
        2 => (1usize..3).prop_map(Command::Remove),
        2 => (1usize..3).prop_map(Command::Restore),
        1 => any::<bool>().prop_map(Command::Invalid),
    ]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn per_run_directory_histories_do_not_change_the_default(commands in prop::collection::vec(command(), 1..=8)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            for ts in [false, true] {
                let workspace = Workspace::new();
                let runtime = ScopedRuntime::try_new(4,4).unwrap();
                let scope = runtime.try_scope(SkillLayer::default(),4).unwrap();
                let registry = runtime.try_tool_registry(4).unwrap();
                let view = registry.view(&scope).unwrap();
                let process = Process::new(ts, &workspace.directory(0));
                let defaults = options(None,None).unwrap();
                let host = std::env::current_dir().unwrap();
                let mut exists = [true;3];
                for (step, command) in commands.iter().enumerate() {
                    match *command {
                        Command::Run(id,change) => {
                            let chosen = id.unwrap_or(0);
                            let selected = options(id.map(|id| workspace.directory(id)),None);
                            prop_assert_eq!(selected.is_ok(), exists[chosen], "backend {} step {}: {:?}",ts,step,command);
                            if let Ok(selected) = selected {
                                let result = process.run(&selected,view.clone(),change).await.unwrap();
                                prop_assert_eq!(observed(&result),expected(&workspace,chosen), "backend {} step {}: {:?}",ts,step,command);
                            }
                        }
                        Command::Remove(id) => { if exists[id] { std::fs::remove_dir_all(workspace.directory(id)).unwrap(); } exists[id]=false; }
                        Command::Restore(id) => { workspace.restore(id); exists[id]=true; }
                        Command::Invalid(relative) => {
                            let path = if relative { PathBuf::from(".") } else { workspace.directory(0).join("owner.json") };
                            prop_assert!(options(Some(path),None).is_err());
                        }
                    }
                    let fallback = process.run(&defaults,view.clone(),false).await.unwrap();
                    prop_assert_eq!(observed(&fallback),expected(&workspace,0), "backend {} step {}: {:?}",ts,step,command);
                    prop_assert_eq!(std::env::current_dir().unwrap(),host.clone());
                }
                scope.dispose().await.unwrap();
            }
            Ok(())
        })?;
    }
}
