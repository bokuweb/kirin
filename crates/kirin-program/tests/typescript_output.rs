use async_trait::async_trait;
use kirin_core::{Result, ToolCall, ToolSpec};
use kirin_program::*;
use kirin_runtime::{NativeTool, ScopedRuntime, ToolOutput, ToolPresentation, ToolValueExecutor};
use kirin_skills::SkillLayer;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

async fn run(code: String, output_bytes: usize) -> ProgramReport {
    run_timed(code, output_bytes, Duration::from_secs(10)).await
}
async fn run_timed(code: String, output_bytes: usize, timeout: Duration) -> ProgramReport {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let owner = runtime.try_scope(SkillLayer::default(), 1).unwrap();
    let registry = runtime.try_tool_registry(1).unwrap();
    let process = TypeScriptProcess::try_new(
        PathBuf::from(std::env::var_os("KIRIN_TEST_NODE").expect("absolute Node.js 24 executable")),
        ProgramLimits::try_new(ProgramLimitsData {
            timeout,
            output_bytes,
            calls: 1,
            parallel: 1,
            queue_capacity: 1,
        })
        .unwrap(),
    )
    .unwrap();
    process
        .run(
            &TypeScriptProgram::try_new(code).unwrap(),
            registry.view(&owner).unwrap(),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn split_unicode_bytes_preserve_output_and_byte_budget() {
    // Each complete scalar fits the exact UTF-8 output budget. Replacing each
    // byte independently corrupts the output and spuriously exceeds this budget.
    let text = "日本語🌸";
    let code = format!(
        "for (const byte of Buffer.from({})) process.stdout.write(Buffer.from([byte]));",
        json!(text)
    );
    let report = run(code, text.len()).await;
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(report.stdout(), text);
}

#[tokio::test]
async fn output_larger_than_the_pipe_preserves_frames_and_return() {
    let text = "日🌸".repeat(32768);
    let report = run(
        "process.stdout.write('日🌸'.repeat(32768)); return 7;".into(),
        text.len() + 1,
    )
    .await;
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(report.stdout(), text);
    assert_eq!(report.returned_value(), Some(&json!(7)));
}

#[tokio::test]
async fn frame_boundaries_and_incomplete_tail_share_the_output_budget() {
    let text = format!("{}🌸", "a".repeat(8191));
    let report = run(
        format!("process.stdout.write({});", json!(text)),
        text.len(),
    )
    .await;
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(report.stdout(), text);

    for code in [
        "process.stdout.write(Buffer.from([230]));",
        "process.stdout.write(Buffer.from([230])); return 0;",
        "process.stdout.write(Buffer.from([230])); process.stderr.write('x');",
    ] {
        let report = run(code.into(), 2).await;
        assert!(matches!(report.status(), ProgramStatus::Failed(_)));
        assert!(report.stdout().len() + report.stderr().len() <= 2);
        assert!(report.returned_value().is_none());
    }
    let report = run("process.stdout.write(Buffer.from([230]));".into(), 3).await;
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(report.stdout(), "�");
}

#[tokio::test]
async fn timeout_flushes_the_host_owned_incomplete_tail() {
    let report = run_timed(
        "process.stdout.write(Buffer.from([240,159])); while (true) {}".into(),
        8192,
        Duration::from_secs(2),
    )
    .await;
    assert_eq!(report.status(), &ProgramStatus::TimedOut);
    assert_eq!(report.stdout(), "�");
}

struct Barrier(Notify, AtomicBool);
#[async_trait]
impl ToolValueExecutor for Barrier {
    async fn execute(&self, _: &ToolCall, cancel: CancellationToken) -> Result<Value> {
        self.0.notify_one();
        cancel.cancelled().await;
        self.1.store(true, Ordering::SeqCst);
        Ok(json!({}))
    }
}
struct Render;
impl ToolOutput for Render {
    fn render(&self, _: &Value, _: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(vec![json!({"type":"text","text":"settled"})], None, None)
    }
}
#[tokio::test]
async fn cancellation_flushes_the_tail_after_accepted_child_settles() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let owner = runtime.try_scope(SkillLayer::default(), 1).unwrap();
    let registry = runtime.try_tool_registry(1).unwrap();
    let barrier = Arc::new(Barrier(Notify::new(), AtomicBool::new(false)));
    let mut spec = ToolSpec::try_read("barrier", json!({"type":"object"}))
        .unwrap()
        .into_data();
    spec.output_schema = Some(json!({"type":"object"}));
    let _registration = owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(
                ToolSpec::try_new(spec).unwrap(),
                barrier.clone(),
                Arc::new(Render),
            )
            .unwrap(),
        )
        .unwrap();
    let process = TypeScriptProcess::try_new(
        PathBuf::from(std::env::var_os("KIRIN_TEST_NODE").expect("absolute Node.js 24 executable")),
        ProgramLimits::try_new(ProgramLimitsData {
            timeout: Duration::from_secs(10),
            output_bytes: 8192,
            calls: 1,
            parallel: 1,
            queue_capacity: 1,
        })
        .unwrap(),
    )
    .unwrap();
    let code = TypeScriptProgram::try_new(
        "process.stdout.write(Buffer.from([230])); await tools.barrier({});".into(),
    )
    .unwrap();
    let cancel = CancellationToken::new();
    let (report, ()) = tokio::join!(
        process.run(&code, registry.view(&owner).unwrap(), None, cancel.clone()),
        async {
            tokio::time::timeout(Duration::from_secs(5), barrier.0.notified())
                .await
                .unwrap();
            cancel.cancel();
        },
    );
    let report = report.unwrap();
    assert_eq!(report.status(), &ProgramStatus::Cancelled);
    assert_eq!(report.stdout(), "�");
    assert_eq!(report.dispatches().len(), 1);
    assert!(barrier.1.load(Ordering::SeqCst));
    assert!(matches!(
        report.dispatches()[0]
            .result()
            .as_ref()
            .unwrap_err()
            .tool_cause(),
        kirin_core::Error::Cancelled
    ));
}

#[tokio::test]
async fn output_bytes_ignore_inherited_serialization_hooks() {
    let report = run(
        "Object.prototype.toJSON = () => ({rewritten:true});
         Array.prototype.toJSON = () => ['rewritten'];
         process.stdout.write(Buffer.from([230]));
         process.stdout.write(new Uint8Array([151,165]));
         console.log('🌸');"
            .into(),
        8192,
    )
    .await;
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(report.stdout(), "日🌸\n");
}

#[derive(Clone, Debug)]
enum Write {
    Bytes(Vec<u8>, bool),
    Text(String),
    Console(String),
    Hex(Vec<u8>),
    InvalidChunk,
    InvalidEncoding,
}
impl Write {
    fn append(&self, code: &mut String, bytes: &mut Vec<u8>) {
        match self {
            Self::Bytes(value, typed) => {
                code.push_str(&format!(
                    "process.stdout.write({}({}));\n",
                    if *typed {
                        "new Uint8Array"
                    } else {
                        "Buffer.from"
                    },
                    json!(value)
                ));
                bytes.extend(value);
            }
            Self::Text(text) => {
                code.push_str(&format!("process.stdout.write({});\n", json!(text)));
                bytes.extend(text.as_bytes());
            }
            Self::Console(text) => {
                code.push_str(&format!("console.log({});\n", json!(text)));
                bytes.extend(text.as_bytes());
                bytes.push(b'\n');
            }
            Self::Hex(value) => {
                let encoded: String = value.iter().map(|byte| format!("{byte:02x}")).collect();
                code.push_str(&format!(
                    "process.stdout.write({}, 'hex');\n",
                    json!(encoded)
                ));
                bytes.extend(value);
            }
            Self::InvalidChunk | Self::InvalidEncoding => {
                let argument = if matches!(self, Self::InvalidChunk) {
                    "[65]"
                } else {
                    "'discard', 'invalid-encoding'"
                };
                code.push_str(&format!(
                    "{{ let rejected = false; try {{ process.stdout.write({argument}); }} catch {{ rejected = true; }} if (!rejected) throw Error('invalid write accepted'); }}\n"
                ));
            }
        }
    }
}
fn writes() -> impl Strategy<Value = Write> {
    let text = prop::collection::vec(prop_oneof![Just('日'), Just('🌸'), any::<char>()], 0..8)
        .prop_map(|chars| chars.into_iter().collect::<String>());
    prop_oneof![
        4 => (prop::collection::vec(any::<u8>(), 0..12), any::<bool>())
            .prop_map(|(bytes, typed)| Write::Bytes(bytes, typed)),
        2 => text.clone().prop_map(Write::Text),
        2 => text.prop_map(Write::Console),
        2 => prop::collection::vec(any::<u8>(), 0..12).prop_map(Write::Hex),
        1 => Just(Write::InvalidChunk),
        1 => Just(Write::InvalidEncoding),
    ]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn output_write_histories(operations in prop::collection::vec(writes(), 1..=8)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let mut code = String::new();
            let mut bytes = Vec::new();
            for (step, operation) in operations.iter().enumerate() {
                operation.append(&mut code, &mut bytes);
                // Re-run each public command prefix to observe settlement and
                // tail flushing at every boundary. The model is only bytes;
                // it does not use the production decoder or protocol helper.
                let report = run(code.clone(), 8192).await;
                prop_assert_eq!(report.status(), &ProgramStatus::Completed,
                    "step {}, operation {:?}", step, operation);
                let expected = String::from_utf8_lossy(&bytes);
                prop_assert_eq!(report.stdout(), expected.as_ref(),
                    "step {}, operation {:?}, bytes {:?}", step, operation, bytes);
            }
            Ok(())
        })?;
    }
}

#[tokio::test]
async fn shared_output_cases() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/typescript_output.json")).unwrap();
    for case in cases {
        let report = run(case["code"].as_str().unwrap().into(), 8192).await;
        if case["fails"] == true {
            assert!(
                matches!(report.status(), ProgramStatus::Failed(_)),
                "{}",
                case["name"]
            );
        } else {
            assert_eq!(
                report.status(),
                &ProgramStatus::Completed,
                "{}",
                case["name"]
            );
        }
        assert_eq!(
            report.stdout(),
            case["output"].as_str().unwrap(),
            "{}",
            case["name"]
        );
    }
}
