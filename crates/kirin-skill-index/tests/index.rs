use kirin_skill_hub::{DiscoveryTrust, SearchFilter, SearchRequest, SearchSource};
use kirin_skill_index::{IndexCatalog, IndexSource};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn row(name: &str, id: &str) -> Value {
    json!({"name":name,"identifier":id,"source":"skills.sh","description":"description","tags":[]})
}
fn catalog(rows: Vec<Value>) -> IndexCatalog {
    IndexCatalog::try_from_remote(&serde_json::to_vec(&json!({"skills":rows})).unwrap()).unwrap()
}
fn request(query: &str, provider: Option<&str>, limit: usize) -> SearchRequest {
    SearchRequest::try_new(
        query.into(),
        limit,
        limit,
        provider
            .map(|s| SearchFilter::try_new_provider(s).unwrap())
            .unwrap_or_else(SearchFilter::all),
    )
    .unwrap()
}

#[test]
fn remote_admission_checks_each_row_and_reports_rejections_without_promoting_trust() {
    let mut trusted = row("trusted", "skills.sh/trusted");
    trusted["trust_level"] = json!("builtin");
    let mut invalid = row("invalid", "bad");
    invalid["name"] = json!("x".repeat(4097));
    let c = catalog(vec![trusted, invalid, json!(null), row("safe", "safe")]);
    assert_eq!(c.entries().len(), 2);
    assert_eq!(c.rejected_entries(), 2);
    assert_eq!(c.entries()[0].metadata().source(), "skills-sh");
    assert!(
        c.entries()
            .iter()
            .all(|e| e.metadata().trust_level() == DiscoveryTrust::Community)
    );
    let roundtrip: IndexCatalog = serde_json::from_slice(&serde_json::to_vec(&c).unwrap()).unwrap();
    assert_eq!(roundtrip.rejected_entries(), 2);
    let mut forged = serde_json::to_value(&c).unwrap();
    forged["entries"][0]["metadata"]["trust_level"] = json!("builtin");
    assert!(serde_json::from_value::<IndexCatalog>(forged).is_err());
}

#[test]
fn filtering_precedes_top_n_and_blank_queries_keep_catalog_order() {
    let mut a = row("first", "1");
    a["extra"] = json!({"provider":"Other"});
    let mut b = row("second", "2");
    b["extra"] = json!({"provider":"OpenAI"});
    let c = catalog(vec![a, b]);
    assert_eq!(
        c.search(&request("", Some(" OPENAI "), 1))[0].identifier(),
        "2"
    );
    assert_eq!(c.search(&request("  ", None, 1))[0].identifier(), "1");
    // Nonblank query whitespace is significant in the pinned implementation.
    assert!(c.search(&request(" first ", None, 10)).is_empty());
}

#[test]
fn invalid_documents_and_invalid_nested_cache_data_cannot_construct_catalogs() {
    for bytes in [
        b"null".as_slice(),
        b"[]",
        b"{}",
        b"{\"skills\":null}",
        b"{\"skills\":[] ,\"skills\":[]}",
    ] {
        assert!(IndexCatalog::try_from_remote(bytes).is_err());
    }
    let c = catalog(vec![row("safe", "safe")]);
    for mutate in [0, 1, 2, 3] {
        let mut v = serde_json::to_value(&c).unwrap();
        match mutate {
            0 => v["entries"][0]["tags"] = json!(["x".repeat(1025)]),
            1 => v["entries"][0]["metadata"]["identifier"] = json!("\n"),
            2 => v["rejected_entries"] = json!(200_001),
            _ => v["entries"][0]["unexpected"] = json!(true),
        }
        assert!(
            serde_json::from_value::<IndexCatalog>(v).is_err(),
            "case {mutate}"
        );
    }
}

#[tokio::test]
async fn source_reports_observed_availability_and_honors_cancellation() {
    let empty = IndexSource::try_new(Arc::new(catalog(vec![]))).unwrap();
    assert_eq!(
        serde_json::to_value(empty.descriptor()).unwrap()["index_available"],
        false
    );
    let source = IndexSource::try_new(Arc::new(catalog(vec![row("safe", "safe")]))).unwrap();
    assert_eq!(
        serde_json::to_value(source.descriptor()).unwrap()["index_available"],
        true
    );
    let token = CancellationToken::new();
    token.cancel();
    assert!(matches!(
        source.search(&request("safe", None, 10), token).await,
        Err(kirin_core::Error::Cancelled)
    ));
}

#[tokio::test]
async fn large_search_yields_so_cancellation_can_interrupt_the_scan() {
    let c = catalog(
        (0..1500)
            .map(|i| row("safe", &format!("safe-{i}")))
            .collect(),
    );
    let source = IndexSource::try_new(Arc::new(c)).unwrap();
    let token = CancellationToken::new();
    let child = token.child_token();
    let task = tokio::spawn(async move { source.search(&request("safe", None, 100), child).await });
    tokio::task::yield_now().await;
    token.cancel();
    assert!(matches!(
        task.await.unwrap(),
        Err(kirin_core::Error::Cancelled)
    ));
}

#[test]
fn an_oversized_catalog_is_not_silently_relabelled_as_an_empty_valid_index() {
    let bytes = serde_json::to_vec(&json!({"skills":vec![Value::Null;200_001]})).unwrap();
    assert!(IndexCatalog::try_from_remote(&bytes).is_err());
}

#[test]
fn shared_pinned_hermes_search_fixtures() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/hermes_index.json")).unwrap();
    for case in cases {
        let c = catalog(case["rows"].as_array().unwrap().clone());
        let provider = case["provider"].as_str().filter(|s| !s.trim().is_empty());
        let got: Vec<_> = c
            .search(&request(
                case["query"].as_str().unwrap(),
                provider,
                case["limit"].as_u64().unwrap() as usize,
            ))
            .into_iter()
            .map(|m| m.identifier().to_owned())
            .collect();
        let expected: Vec<String> = serde_json::from_value(case["expected"].clone()).unwrap();
        assert_eq!(got, expected, "{}", case["id"]);
    }
}

use proptest::prelude::*;
proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn ranked_search_matches_independent_rank_bucket_oracle(
        rows in proptest::collection::vec((0u8..7, any::<bool>()), 0..120),
        only_provider in any::<bool>(), limit in 1usize..=100,
    ) {
        let mut raw = vec![];
        let mut buckets: [Vec<String>; 6] = Default::default();
        for (i, (kind, labelled)) in rows.iter().enumerate() {
            let (name, description, tags, provider, rank) = match kind {
                0 => ("needle", "", vec![], "other", 0),
                1 => ("needles", "", vec![], "other", 1),
                2 => ("provider tool", "", vec![], "needle", 2),
                3 => ("some needle here", "", vec![], "other", 3),
                4 => ("myneedle", "", vec![], "other", 4),
                5 => ("other", "needle", vec![], "other", 5),
                _ => ("other", "", vec!["needle"], "other", 5),
            };
            // Provider filtering must remove rows before the limit, even if a row ranks higher.
            let provider = if *labelled { "selected" } else { provider };
            let id = format!("github/owner/repo/{i}");
            raw.push(json!({"name":name,"description":description,"tags":tags,
                "identifier":id,"source":"github","extra":{"provider":provider}}));
            if !only_provider || *labelled {
                // Overriding the provider of a provider-only match removes that match.
                if !(*kind == 2 && *labelled) {
                    buckets[rank].push(id);
                }
            }
        }
        let expected: Vec<_> = buckets.into_iter().flatten().take(limit).collect();
        let got: Vec<_> = catalog(raw).search(&request("needle", only_provider.then_some("selected"), limit))
            .into_iter().map(|m| m.identifier().to_owned()).collect();
        prop_assert_eq!(got, expected);
    }
}
