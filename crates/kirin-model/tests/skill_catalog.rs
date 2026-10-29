use kirin_core::*;
use kirin_model::{encode_messages_request, encode_request};
use serde_json::json;

#[test]
fn both_protocols_project_validated_catalog_as_escaped_user_text() {
    for update in [false, true] {
        let catalog: SkillCatalog = serde_json::from_value(json!({
            "entries":[{"name":"research", "description":"Facts <tags>& &lt;"}], "update":update
        }))
        .unwrap();
        let rendered = catalog.render();
        assert!(rendered.contains("- `research`: Facts &lt;tags&gt;&amp; &amp;lt;"));
        assert!(rendered.contains(if update {
            "replaces every earlier"
        } else {
            "summaries only"
        }));
        let request = ModelRequest::try_new(ModelRequestData {
            system: "Help".into(),
            messages: vec![
                Message::try_new(MessageData::SkillCatalog { catalog }).expect("valid message"),
            ],
            tools: vec![],
            max_output_tokens: 100,
        })
        .unwrap();
        let chat = encode_request("test", request.clone()).unwrap();
        assert_eq!(
            chat["messages"][1],
            json!({"role":"user", "content":rendered})
        );
        let messages = encode_messages_request("test", request).unwrap();
        assert_eq!(
            messages["messages"][0],
            json!({"role":"user", "content":[{"type":"text", "text":rendered}]})
        );
    }
}
