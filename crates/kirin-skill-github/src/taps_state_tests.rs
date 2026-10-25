//! Independent model: two repository identities, mutable head, blob availability and retained results.
use super::*;

#[derive(Clone, Debug)]
enum Op {
    Move(u8),
    Break(bool),
    Search {
        provider: u8,
        hit: bool,
        limit: usize,
    },
    Fetch(usize),
    Cancel,
}
fn request(provider: u8, hit: bool, limit: usize) -> GitHubSearch {
    GitHubSearch::try_new(
        vec![
            tap("owner/repo", Some("first")),
            tap("owner/repo", Some("second")),
            tap("nvidia/skills", Some("gpu")),
            tap("unavailable/repo", None),
        ],
        SkillQuery::try_new(if hit { "RESEARCH" } else { "absent" }, limit).unwrap(),
        match provider {
            0 => None,
            1 => Some(" NVIDIA ".into()),
            _ => Some("unknown".into()),
        },
    )
    .unwrap()
}
fn model_entries(
    provider: u8,
    hit: bool,
    limit: usize,
    broken: bool,
    head: u8,
) -> Vec<(&'static str, u8)> {
    let rows = if !hit || broken {
        vec![]
    } else {
        match provider {
            0 => vec![("owner/repo", head), ("nvidia/skills", head)],
            1 => vec![("nvidia/skills", head)],
            _ => vec![],
        }
    };
    rows.into_iter().take(limit).collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn tap_histories_preserve_dedupe_filter_failure_and_pinned_snapshots(ops in prop::collection::vec(prop_oneof![
        (0u8..3).prop_map(Op::Move), any::<bool>().prop_map(Op::Break),
        (0u8..3, any::<bool>(), 1usize..5).prop_map(|(provider,hit,limit)|Op::Search{provider,hit,limit}),
        (0usize..16).prop_map(Op::Fetch), Just(Op::Cancel)
    ], 1..17)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let fixture = Fixture::start().await;
            fixture.data.lock().unwrap().repository_aliases.insert("nvidia/skills".into());
            let mut head = 0u8;
            let mut broken = false;
            let initial = fixture.source.search_taps(&request(0,true,10), CancellationToken::new()).await.unwrap();
            let mut snapshots = vec![initial.entries().to_vec()];
            let mut expected = vec![vec![("owner/repo",0u8),("nvidia/skills",0u8)]];
            for (step, op) in ops.iter().enumerate() {
                match op {
                    Op::Move(version) => {
                        head = *version;
                        fixture.data.lock().unwrap().head = Some(json!([{"sha":format!("{head:040x}")}]))
                    }
                    Op::Break(value) => { broken = *value; fixture.data.lock().unwrap().missing = broken; }
                    Op::Search { provider, hit, limit } => {
                        fixture.data.lock().unwrap().requests.clear();
                        let report = fixture.source.search_taps(&request(*provider,*hit,*limit), CancellationToken::new()).await.unwrap();
                        let predicted = model_entries(*provider,*hit,*limit,broken,head);
                        let outcomes = serde_json::to_value(report.observations()).unwrap().as_array().unwrap().iter().map(|o|o["outcome"]["status"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
                        let good = if broken { "failed" } else { "observed" };
                        let statuses = match provider {
                            0 => vec![good,good,good,"failed"],
                            1 => vec!["skipped_provider","skipped_provider",good,"skipped_provider"],
                            _ => vec!["skipped_provider";4],
                        };
                        prop_assert_eq!(outcomes, statuses, "step {} {:?}", step, op);
                        let data = fixture.data.lock().unwrap();
                        match provider {
                            1 => prop_assert!(data.requests.iter().all(|r|r.0.starts_with("/repos/nvidia/skills/"))),
                            2 => prop_assert!(data.requests.is_empty()),
                            _ => (),
                        }
                        for repo in ["owner/repo", "nvidia/skills"] {
                            let count = data.requests.iter().filter(|r|r.0.starts_with(&format!("/repos/{repo}/commits"))).count();
                            prop_assert!(count <= 1);
                        }
                        drop(data);
                        snapshots.push(report.entries().to_vec());
                        expected.push(predicted);
                    }
                    Op::Fetch(slot) => {
                        let populated = expected.iter().enumerate().filter(|(_,s)|!s.is_empty()).map(|(index,_)|index).collect::<Vec<_>>();
                        let index = populated[slot % populated.len()];
                        let entry = &snapshots[index][0];
                        let modeled_revision = expected[index][0].1;
                        let result = fixture.source.fetch(entry.address(), CancellationToken::new()).await;
                        if broken { prop_assert!(result.is_err()); } else {
                            let package = result.unwrap();
                            let version = if modeled_revision == 1 { 1 } else { 0 };
                            prop_assert_eq!(&package.files()["assets/raw.bin"], &vec![0,255,version]);
                            let expected_commit = format!("{modeled_revision:040x}");
                            prop_assert_eq!(package.revision(), Some(expected_commit.as_str()));
                        }
                    }
                    Op::Cancel => {
                        let before = fixture.data.lock().unwrap().requests.len();
                        let cancel = CancellationToken::new(); cancel.cancel();
                        prop_assert!(matches!(fixture.source.search_taps(&request(0,true,1), cancel).await, Err(Error::Cancelled)));
                        prop_assert_eq!(fixture.data.lock().unwrap().requests.len(), before);
                    }
                }
                // Every retained result is checked after every operation, including failed I/O.
                for (snapshot, predicted) in snapshots.iter().zip(&expected) {
                    prop_assert_eq!(snapshot.len(), predicted.len(), "step {} {:?}", step, op);
                    for (entry,(repository,version)) in snapshot.iter().zip(predicted) {
                        prop_assert_eq!(entry.address().repository(), *repository);
                        prop_assert_eq!(entry.address().commit(), format!("{version:040x}"));
                        prop_assert_eq!(entry.address().path(), "skills/research");
                        prop_assert_eq!(entry.name(), "research");
                        prop_assert_eq!(entry.category(), Some(if *repository == "owner/repo" { "first" } else { "gpu" }));
                        prop_assert_eq!(entry.provider(), if *repository == "owner/repo" { None } else { Some("NVIDIA") });
                    }
                }
            }
            Ok(())
        })?;
    }
}
