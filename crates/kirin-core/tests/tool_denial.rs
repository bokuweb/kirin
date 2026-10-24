use kirin_core::ToolDenial;

#[test]
fn denials_are_validated_at_every_construction_boundary() {
    for reason in [
        "",
        " ",
        "line\nbreak",
        "control\0",
        "line\u{2028}break",
        "paragraph\u{2029}break",
        &"x".repeat(1025),
        &"é".repeat(513),
    ] {
        assert!(ToolDenial::try_new(reason).is_err());
        assert!(serde_json::from_value::<ToolDenial>(serde_json::json!(reason)).is_err());
    }
    let boundary = "é".repeat(512);
    assert_eq!(ToolDenial::try_new(&boundary).unwrap().reason(), boundary);
    assert!(serde_json::from_value::<ToolDenial>(serde_json::json!(boundary)).is_ok());
    let denial = ToolDenial::try_new("読み取りは停止中").unwrap();
    assert_eq!(denial.reason(), "読み取りは停止中");
    let json = serde_json::to_string(&denial).unwrap();
    assert_eq!(serde_json::from_str::<ToolDenial>(&json).unwrap(), denial);
    assert!(serde_json::from_str::<ToolDenial>("{}").is_err());
}

struct Guarded;
#[async_trait::async_trait]
impl kirin_core::Toolbox for Guarded {
    fn check_call(&self, _: &kirin_core::ToolCall) -> kirin_core::Result<()> {
        Err(kirin_core::Error::ToolDenied(ToolDenial::try_new(
            "policy",
        )?))
    }
    async fn catalog(&self) -> kirin_core::Result<Vec<kirin_core::ToolSpec>> {
        Ok(vec![kirin_core::ToolSpec::try_read(
            "read",
            serde_json::json!({"type":"object"}),
        )?])
    }
    async fn execute(
        &self,
        _: &kirin_core::ToolCall,
        _: tokio_util::sync::CancellationToken,
    ) -> kirin_core::Result<kirin_core::ToolResult> {
        panic!("a denied call must not execute")
    }
}
#[tokio::test]
async fn default_checked_dispatch_enforces_policy_and_prioritizes_caller_cancellation() {
    use kirin_core::{Error, Toolbox};
    use tokio_util::sync::CancellationToken;
    let expected =
        kirin_core::canonical_tool_definition(Guarded.catalog().await.unwrap().remove(0)).unwrap();
    let call = kirin_core::ToolCall::try_call("one", "read", serde_json::json!({})).unwrap();
    assert!(
        matches!(Guarded.execute_checked(&expected,&call,CancellationToken::new()).await,Err(Error::ToolDenied(d)) if d.reason() == "policy")
    );
    let token = CancellationToken::new();
    token.cancel();
    assert!(matches!(
        Guarded.execute_checked(&expected, &call, token).await,
        Err(Error::Cancelled)
    ));
}
