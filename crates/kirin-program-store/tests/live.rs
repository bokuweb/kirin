use async_trait::async_trait;
use kirin_core::*;
use kirin_program::*;
use kirin_program_store::SqliteProgramJournal;
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
struct Read {
    entered: Notify,
    release: Notify,
}
#[async_trait]
impl ToolValueExecutor for Read {
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<Value> {
        if call.arguments["n"] == 2 {
            self.entered.notify_one();
            self.release.notified().await;
        }
        Ok(call.arguments["n"].clone())
    }
}
struct Output;
impl ToolOutput for Output {
    fn render(&self, value: &Value, _: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(
            vec![json!({"type":"text","text":value.to_string()})],
            None,
            None,
        )
    }
}
#[tokio::test]
async fn real_python_settlements_are_readable_before_completion_and_survive_restart() {
    tokio::time::timeout(Duration::from_secs(10),async {
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("programs.sqlite");
        let store=Arc::new(SqliteProgramJournal::try_new(&path).unwrap());
        let runtime=ScopedRuntime::try_new(8,8).unwrap();
        let owner=runtime.try_scope(SkillLayer::try_new(vec![]).unwrap(),8).unwrap();
        let registry=runtime.try_tool_registry(8).unwrap();
        let read=Arc::new(Read {entered:Notify::new(),release:Notify::new()});
        let mut data=ToolSpec::try_read("read",json!({"type":"object","properties":{"n":{"type":"integer"}},"required":["n"],"additionalProperties":false})).unwrap().into_data();
        data.output_schema=Some(json!({"type":"integer"}));
        let spec=ToolSpec::try_new(data).unwrap();
        let _registration=owner.register_value_tool(&registry,NativeTool::try_new(spec,read.clone(),Arc::new(Output)).unwrap()).unwrap();
        let process=PythonProcess::try_new_with_journal(
            std::env::var_os("KIRIN_TEST_PYTHON").map(PathBuf::from).unwrap_or_else(||PathBuf::from("/usr/bin/python3")),
            ProgramLimits::try_new(ProgramLimitsData { timeout:Duration::from_secs(5),output_bytes:4096,calls:4,parallel:1,queue_capacity:4 }).unwrap(),store.clone()
        ).unwrap();
        let view=registry.view(&owner).unwrap();
        let task=tokio::spawn(async move {
            process.run(&PythonProgram::try_new("print(await tools.read({'n':1}))\nprint(await tools.read({'n':2}))".into()).unwrap(),view,None,CancellationToken::new()).await.unwrap()
        });
        read.entered.notified().await;
        let independent=SqliteProgramJournal::try_new(&path).unwrap();
        // Settlement append may race with the next durable start. Observe the
        // incremental write while the second body remains blocked.
        let open=loop {
            let open=independent.load(1).await.unwrap().unwrap();
            if !open.records().is_empty() { break open; }
            tokio::task::yield_now().await;
        };
        assert_eq!(open.status(),None);
        assert_eq!(open.records().len(),1);
        assert_eq!(open.starts().len(),2);
        assert_eq!(open.starts()[0].data().call.arguments,json!({"n":1}));
        assert_eq!(open.starts()[1].data().call.arguments,json!({"n":2}));
        assert_eq!(open.records()[0].data().sequence,1);
        read.release.notify_one();
        let report=task.await.unwrap();
        assert_eq!(report.status(),&ProgramStatus::Completed);
        assert_eq!(report.stdout(),"1\n2\n");
        assert_eq!(report.dispatches().len(),2);
        drop(independent);drop(store);
        let reopened=SqliteProgramJournal::try_new(&path).unwrap();
        let saved=reopened.load(1).await.unwrap().unwrap();
        assert_eq!(saved.status(),Some(ProgramJournalStatus::Completed));
        assert_eq!(saved.records().len(),2);
        assert_eq!(saved.starts().len(),2);
        for (start, record) in saved.starts().iter().zip(saved.records()) { assert_eq!(start.data().call,record.data().call); }
        let ProgramDispatchOutcomeData::Result(result)=&saved.records()[1].data().outcome else { panic!("missing value") };
        assert_eq!(result.value,Some(json!(2)));
    }).await.unwrap();
}
