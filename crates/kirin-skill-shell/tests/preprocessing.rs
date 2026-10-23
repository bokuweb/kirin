#![cfg(unix)]
use kirin_core::*;
use kirin_skill_shell::*;
use kirin_skills::SkillRegistry;
use std::{fs, path::Path, sync::Arc};
use tokio_util::sync::CancellationToken;

fn scope() -> Scope {
    Scope::try_new(ScopeData {
        principal: "u".into(),
        tenant: "t".into(),
        session: "session-42".into(),
    })
    .unwrap()
}
fn source(root: &Path, text: &str) -> Arc<dyn SkillSource> {
    fs::create_dir_all(root.join("research")).unwrap();
    fs::write(
        root.join("research/SKILL.md"),
        format!("---\nname: research\ndescription: Research\n---\n{text}"),
    )
    .unwrap();
    Arc::new(SkillRegistry::discover(&[root.to_owned()]).unwrap())
}
fn options(root: &Path, timeout_ms: u64) -> InlineShellOptions {
    InlineShellOptions::try_new(InlineShellOptionsData {
        trusted_roots: vec![root.to_owned()],
        timeout_ms,
        ..Default::default()
    })
    .unwrap()
}
async fn render(source: &dyn SkillSource) -> Result<RenderedSkillInstructions> {
    let skill = source
        .activate_for_async("research", SkillOrigin::User, CancellationToken::new())
        .await?;
    source
        .render_instructions_async(&skill, &scope(), CancellationToken::new())
        .await
}

#[tokio::test]
async fn disabled_is_literal_and_enabled_expands_after_templates_once() {
    let dir = tempfile::tempdir().unwrap();
    let text = "before !`printf '%s' '${HERMES_SESSION_ID}'` !`pwd` !`printf '!\\140touch sentinel\\140'` after";
    let inner = source(dir.path(), text);
    assert!(
        render(inner.as_ref())
            .await
            .unwrap()
            .as_str()
            .contains("!`pwd`")
    );
    let adapter = InlineShellSource::try_new(inner, options(dir.path(), 2000)).unwrap();
    let actual = render(&adapter).await.unwrap();
    assert_eq!(
        actual.as_str(),
        format!(
            "before session-42 {} !`touch sentinel` after",
            fs::canonicalize(dir.path().join("research"))
                .unwrap()
                .display()
        )
    );
    assert!(!dir.path().join("research/sentinel").exists());
}

#[tokio::test]
async fn untrusted_or_missing_resource_directories_never_execute() {
    let dir = tempfile::tempdir().unwrap();
    let trusted = tempfile::tempdir().unwrap();
    let inner = source(dir.path(), "!`touch sentinel`");
    let adapter = InlineShellSource::try_new(inner, options(trusted.path(), 2000)).unwrap();
    assert_eq!(
        render(&adapter).await.unwrap().as_str(),
        "!`touch sentinel`"
    );
    assert!(!dir.path().join("research/sentinel").exists());
}

#[tokio::test]
async fn stdout_stderr_exit_and_timeout_have_observable_outcomes() {
    let dir = tempfile::tempdir().unwrap();
    let inner = source(
        dir.path(),
        "!`printf 'out\\n\\n'; printf err >&2`|!`printf 'err\\n' >&2; exit 3`|!`exit 7`",
    );
    // Output assertions must not depend on a 100ms shell startup budget under load.
    let adapter = InlineShellSource::try_new(inner, options(dir.path(), 2000)).unwrap();
    let result = render(&adapter).await.unwrap();
    assert_eq!(
        result.as_str(),
        "out|err|[inline-shell exit 7 with no output: exit 7]"
    );

    let inner = source(dir.path(), "!`sleep 2`");
    let adapter = InlineShellSource::try_new(inner, options(dir.path(), 100)).unwrap();
    assert_eq!(
        render(&adapter).await.unwrap().as_str(),
        "[inline-shell timeout after 100ms: sleep 2]"
    );
}

#[test]
fn invalid_options_and_oversized_rendered_bodies_cannot_form_instances() {
    let root = tempfile::tempdir().unwrap();
    for timeout_ms in [0, 120_001] {
        assert!(
            InlineShellOptions::try_new(InlineShellOptionsData {
                trusted_roots: vec![root.path().into()],
                timeout_ms,
                ..Default::default()
            })
            .is_err()
        );
    }
    assert!(InlineShellOptions::try_new(InlineShellOptionsData::default()).is_err());
    assert!(
        serde_json::from_value::<InlineShellOptions>(
            serde_json::json!({"trusted_roots":[root.path()],"timeout_ms":0})
        )
        .is_err()
    );
    assert!(RenderedSkillInstructions::try_new("x".repeat(1_000_001)).is_err());
}

#[tokio::test]
async fn output_is_bounded_utf8_stdin_is_closed_and_empty_stdout_uses_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let inner = source(
        dir.path(),
        "!`printf '\\n\\n'; printf fallback >&2`|!`read x || printf closed`|!`printf '日本語日本語'`",
    );
    let adapter = InlineShellSource::try_new(
        inner,
        InlineShellOptions::try_new(InlineShellOptionsData {
            trusted_roots: vec![dir.path().into()],
            max_output_chars: 5,
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        render(&adapter).await.unwrap().as_str(),
        "fallb\n[inline-shell output truncated]|close\n[inline-shell output truncated]|日本語日本\n[inline-shell output truncated]"
    );
}

#[tokio::test]
async fn excessive_commands_are_rejected_before_any_helper_executes() {
    let dir = tempfile::tempdir().unwrap();
    let inner = source(dir.path(), "!`touch sentinel` !`pwd`");
    let adapter = InlineShellSource::try_new(
        inner,
        InlineShellOptions::try_new(InlineShellOptionsData {
            trusted_roots: vec![dir.path().into()],
            max_commands: 1,
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
    assert!(matches!(render(&adapter).await, Err(Error::Invalid(_))));
    assert!(!dir.path().join("research/sentinel").exists());
}

#[tokio::test]
async fn changed_directory_cannot_escape_trusted_root() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let inner = source(dir.path(), "!`touch sentinel`");
    let skill = inner.activate("research").unwrap();
    let adapter = InlineShellSource::try_new(inner, options(dir.path(), 2000)).unwrap();
    fs::remove_dir_all(dir.path().join("research")).unwrap();
    assert_eq!(
        adapter
            .render_instructions_async(&skill, &scope(), CancellationToken::new())
            .await
            .unwrap()
            .as_str(),
        "!`touch sentinel`"
    );
    std::os::unix::fs::symlink(elsewhere.path(), dir.path().join("research")).unwrap();
    assert_eq!(
        adapter
            .render_instructions_async(&skill, &scope(), CancellationToken::new())
            .await
            .unwrap()
            .as_str(),
        "!`touch sentinel`"
    );
    assert!(!elsewhere.path().join("sentinel").exists());
}

async fn wait_for(path: &Path) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !path.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cancellation_drop_and_timeout_terminate_background_children() {
    for mode in ["cancel", "drop", "timeout", "success"] {
        let dir = tempfile::tempdir().unwrap();
        let tail = if mode == "success" { "" } else { "wait" };
        let inner = source(
            dir.path(),
            &format!(
                "!`(while [ ! -f release ]; do sleep 0.01; done; touch sentinel) & echo $$ > started; {tail}`"
            ),
        );
        // Give a real shell time to start under workspace load. The child waits
        // on a test-controlled gate, so it cannot finish before termination.
        let timeout = if mode == "timeout" { 1000 } else { 10_000 };
        let adapter = InlineShellSource::try_new(inner, options(dir.path(), timeout)).unwrap();
        let skill = adapter.activate("research").unwrap();
        let cancel = CancellationToken::new();
        let scope = scope();
        let started = dir.path().join("research/started");
        let mut future =
            Box::pin(adapter.render_instructions_async(&skill, &scope, cancel.clone()));
        // Poll the operation while waiting for the real child to start.
        if mode == "success" {
            future.await.unwrap();
            wait_for(&started).await;
        } else if mode == "timeout" {
            // Completion may win the filesystem polling race. Check the actual
            // startup marker after completion rather than asserting poll order.
            assert!(
                future
                    .await
                    .unwrap()
                    .as_str()
                    .contains("timeout after 1000ms")
            );
            assert!(started.exists(), "timeout must exercise a started shell");
        } else {
            tokio::select! { result = &mut future => panic!("completed early: {result:?}"), _ = wait_for(&started) => {} }
            match mode {
                "cancel" => {
                    cancel.cancel();
                    assert!(matches!(future.await, Err(Error::Cancelled)));
                }
                "drop" => drop(future),
                _ => unreachable!(),
            }
        }
        // A surviving descendant can now create the sentinel immediately.
        fs::write(dir.path().join("research/release"), b"release").unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        assert!(!dir.path().join("research/sentinel").exists(), "{mode}");
    }
}

#[tokio::test]
async fn large_and_invalid_output_does_not_deadlock_or_hide_nonempty_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let inner = source(
        dir.path(),
        "!`head -c 200000 /dev/zero | tr '\\000' '\\n'; printf Z; printf fallback >&2`|!`printf '\\377日本語'`",
    );
    let adapter = InlineShellSource::try_new(
        inner,
        InlineShellOptions::try_new(InlineShellOptionsData {
            trusted_roots: vec![dir.path().into()],
            // Allow process startup and finite pipe draining under workspace load.
            // The deliberately nonterminating command has its own short-deadline test.
            timeout_ms: 2000,
            max_output_chars: 4,
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
    let actual = tokio::time::timeout(std::time::Duration::from_secs(6), render(&adapter))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        actual.as_str(),
        "\n\n\n\n\n[inline-shell output truncated]|�日本語"
    );
    assert!(!actual.as_str().contains("fallback"));
}

#[tokio::test]
async fn continuous_stdout_and_stderr_are_bounded_by_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let command = "while :; do printf 'continuous output'; printf error >&2; done";
    let inner = source(dir.path(), &format!("!`{command}`"));
    let adapter = InlineShellSource::try_new(inner, options(dir.path(), 200)).unwrap();
    let actual = tokio::time::timeout(std::time::Duration::from_secs(3), render(&adapter))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        actual.as_str(),
        format!("[inline-shell timeout after 200ms: {command}]")
    );
}

#[tokio::test]
async fn template_values_cannot_introduce_shell_syntax_or_new_snippets() {
    let dir = tempfile::tempdir().unwrap();
    for (text, session) in [
        (
            "!`printf '%s' '${HERMES_SESSION_ID}'`",
            "'; touch sentinel; printf '",
        ),
        ("session: ${KIRIN_SESSION_ID}", "!`touch sentinel`"),
    ] {
        let inner = source(dir.path(), text);
        let adapter = InlineShellSource::try_new(inner, options(dir.path(), 2000)).unwrap();
        let skill = adapter.activate("research").unwrap();
        let mut data = scope().to_data();
        data.session = session.into();
        assert!(matches!(
            adapter
                .render_instructions_async(
                    &skill,
                    &Scope::try_new(data).unwrap(),
                    CancellationToken::new()
                )
                .await,
            Err(Error::Invalid(_))
        ));
        assert!(!dir.path().join("research/sentinel").exists());
    }
    let unsafe_root = dir.path().join("quote'root");
    let inner = source(&unsafe_root, "!`printf '%s' '${KIRIN_SKILL_DIR}'`");
    let adapter = InlineShellSource::try_new(inner, options(&unsafe_root, 2000)).unwrap();
    assert!(matches!(render(&adapter).await, Err(Error::Invalid(_))));
}
