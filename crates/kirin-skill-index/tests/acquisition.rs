use async_trait::async_trait;
use kirin_core::{Error, Result};
use kirin_skill_github::{GitHubSkill, GitHubSkillRef};
use kirin_skill_index::{IndexAcquirer, IndexCatalog, IndexGitHub, IndexIdentifier, IndexLocation};
use kirin_skill_store::SkillPackage;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn catalog(rows: Value) -> IndexCatalog {
    IndexCatalog::try_from_remote(&serde_json::to_vec(&json!({"skills":rows})).unwrap()).unwrap()
}
fn identifier(s: &str) -> IndexIdentifier {
    IndexIdentifier::try_new(s).unwrap()
}

#[derive(Default)]
struct Backend {
    found: BTreeMap<String, bool>,
    located: Option<String>,
    calls: Mutex<Vec<String>>,
    fail: bool,
}
#[async_trait]
impl IndexGitHub for Backend {
    async fn resolve(&self, repo: &str, _: CancellationToken) -> Result<GitHubSkill> {
        self.calls.lock().unwrap().push(format!("resolve:{repo}"));
        GitHubSkill::try_new(repo, "", "a".repeat(40))
    }
    async fn fetch(
        &self,
        address: &GitHubSkill,
        _: CancellationToken,
    ) -> Result<Option<SkillPackage>> {
        let id = format!("{}/{}", address.repository(), address.path());
        self.calls.lock().unwrap().push(format!("fetch:{id}"));
        if self.fail {
            return Err(Error::Integrity);
        }
        if !self.found.get(&id).copied().unwrap_or(false) {
            return Ok(None);
        }
        Ok(Some(SkillPackage::try_new_at_revision(
            address.source()?,
            BTreeMap::from([(
                "SKILL.md".into(),
                b"---\nname: research\ndescription: Research\n---\nChecked bytes\n".to_vec(),
            )]),
            address.commit(),
        )?))
    }
    async fn locate(
        &self,
        root: &GitHubSkill,
        slug: &str,
        _: CancellationToken,
    ) -> Result<Option<GitHubSkill>> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("locate:{}/{slug}", root.repository()));
        self.located
            .as_ref()
            .map(|p| GitHubSkill::try_new(root.repository(), p, root.commit()))
            .transpose()
    }
}

#[tokio::test]
async fn pinned_hermes_lookup_and_acquisition_cases() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/hermes_index_acquisition.json")).unwrap();
    for case in fixture["lookup"].as_array().unwrap() {
        let c = catalog(case["rows"].clone());
        assert_eq!(
            c.lookup(&identifier(case["identifier"].as_str().unwrap()))
                .map(|e| e.metadata().name()),
            case["expected"].as_str(),
            "{}",
            case["id"]
        );
    }
    for case in fixture["fetch"].as_array().unwrap() {
        let c = catalog(json!([case["row"]]));
        let backend = Arc::new(Backend {
            found: serde_json::from_value(case["found"].clone()).unwrap(),
            located: case["located"].as_str().map(str::to_owned),
            ..Backend::default()
        });
        let acquirer = IndexAcquirer::try_new(backend.clone(), Duration::from_secs(3)).unwrap();
        let result = acquirer
            .fetch(
                &c,
                &identifier(case["identifier"].as_str().unwrap()),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            result.is_some(),
            case["ok"].as_bool().unwrap(),
            "{}",
            case["id"]
        );
        assert_eq!(
            *backend.calls.lock().unwrap(),
            serde_json::from_value::<Vec<String>>(case["calls"].clone()).unwrap(),
            "{}",
            case["id"]
        );
        if let Some(result) = result {
            assert_eq!(result.package().revision(), Some("a".repeat(40).as_str()));
            assert_eq!(result.package().source().provider(), "github");
            assert_eq!(
                result.entry().metadata().identifier(),
                case["row"]["identifier"].as_str().unwrap()
            );
        }
    }
}

#[test]
fn locations_survive_checked_roundtrip_and_invalid_remote_or_cached_targets_are_rejected() {
    let row = json!({"name":"research","identifier":"skills-sh/owner/repo/research","source":"skills.sh","repo":"Owner/Repo","path":"research/","resolved_github_id":"owner/repo/deep/research/"});
    let c = catalog(json!([row]));
    let restored: IndexCatalog = serde_json::from_value(serde_json::to_value(&c).unwrap()).unwrap();
    let location = restored.entries()[0].location().unwrap();
    assert_eq!(location.repository().unwrap().path(), "research");
    assert_eq!(location.resolved().unwrap().path(), "deep/research");
    for field in ["repo", "path", "resolved_github_id"] {
        let mut bad = row.clone();
        bad[field] = json!("../escape");
        assert_eq!(catalog(json!([bad])).rejected_entries(), 1, "{field}");
    }
    let mut old = serde_json::to_value(&c).unwrap();
    old["entries"][0]
        .as_object_mut()
        .unwrap()
        .remove("location");
    assert!(
        serde_json::from_value::<IndexCatalog>(old)
            .unwrap()
            .entries()[0]
            .location()
            .is_none()
    );
    let mut bad = serde_json::to_value(&c).unwrap();
    bad["entries"][0]["location"]["resolved"]["reference"] = json!("main");
    assert!(serde_json::from_value::<IndexCatalog>(bad).is_err());
    assert!(IndexLocation::try_new(None, None).is_err());
    assert!(
        IndexLocation::try_new(
            Some(GitHubSkillRef::try_new("owner/repo", "", Some("main".into())).unwrap()),
            None
        )
        .is_err()
    );
    for id in ["", " ", "bad\n", &"x".repeat(4097)] {
        assert!(IndexIdentifier::try_new(id).is_err());
    }
}

#[tokio::test]
async fn integrity_failures_and_cancellation_never_trigger_alternate_acquisition() {
    let c = catalog(
        json!([{"name":"research","identifier":"id","source":"skills.sh","repo":"owner/repo","path":"research","resolved_github_id":"owner/repo/deep/research"}]),
    );
    let backend = Arc::new(Backend {
        fail: true,
        ..Backend::default()
    });
    let acquirer = IndexAcquirer::try_new(backend.clone(), Duration::from_secs(2)).unwrap();
    assert!(matches!(
        acquirer
            .fetch(&c, &identifier("id"), CancellationToken::new())
            .await,
        Err(Error::Integrity)
    ));
    assert_eq!(
        *backend.calls.lock().unwrap(),
        ["resolve:owner/repo", "fetch:owner/repo/deep/research"]
    );
    backend.calls.lock().unwrap().clear();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        acquirer.fetch(&c, &identifier("id"), cancel).await,
        Err(Error::Cancelled)
    ));
    assert!(backend.calls.lock().unwrap().is_empty());
    assert!(IndexAcquirer::try_new(backend, Duration::ZERO).is_err());
}

struct Adversary(u8);
#[async_trait]
impl IndexGitHub for Adversary {
    async fn resolve(&self, repo: &str, cancel: CancellationToken) -> Result<GitHubSkill> {
        if self.0 == 0 {
            cancel.cancel();
        }
        if self.0 == 8 {
            std::future::pending::<()>().await;
        }
        GitHubSkill::try_new(
            if self.0 == 1 { "other/repo" } else { repo },
            if self.0 == 2 { "wrong" } else { "" },
            "a".repeat(40),
        )
    }
    async fn fetch(
        &self,
        address: &GitHubSkill,
        cancel: CancellationToken,
    ) -> Result<Option<SkillPackage>> {
        if self.0 == 3 || self.0 == 4 {
            let source = if self.0 == 3 {
                kirin_skill_store::PackageSource::try_new("github", "other/repo/skill")?
            } else {
                address.source()?
            };
            return SkillPackage::try_new_at_revision(
                source,
                BTreeMap::from([(
                    "SKILL.md".into(),
                    b"---\nname: research\ndescription: Research\n---\nBody".to_vec(),
                )]),
                if self.0 == 4 {
                    "b".repeat(40)
                } else {
                    "a".repeat(40)
                },
            )
            .map(Some);
        }
        if self.0 == 9 {
            cancel.cancel();
        }
        Ok(None)
    }
    async fn locate(
        &self,
        root: &GitHubSkill,
        _: &str,
        cancel: CancellationToken,
    ) -> Result<Option<GitHubSkill>> {
        if self.0 == 5 {
            cancel.cancel();
            return Ok(None);
        }
        GitHubSkill::try_new(
            if self.0 == 6 {
                "other/repo"
            } else {
                root.repository()
            },
            "research",
            if self.0 == 7 {
                "b".repeat(40)
            } else {
                root.commit().into()
            },
        )
        .map(Some)
    }
}

#[tokio::test]
async fn backend_identity_checks_cancellation_and_one_deadline_cover_all_stages() {
    let c = catalog(
        json!([{"name":"research","identifier":"id","source":"skills.sh","repo":"owner/repo","path":"research"}]),
    );
    for mode in 0..10 {
        let acquirer =
            IndexAcquirer::try_new(Arc::new(Adversary(mode)), Duration::from_millis(20)).unwrap();
        let result = acquirer
            .fetch(&c, &identifier("id"), CancellationToken::new())
            .await;
        match mode {
            0 | 5 | 9 => assert!(
                matches!(result, Err(Error::Cancelled)),
                "mode {mode}: {result:?}"
            ),
            8 => assert!(matches!(result, Err(Error::Adapter(_))), "{result:?}"),
            _ => assert!(
                matches!(result, Err(Error::Integrity)),
                "mode {mode}: {result:?}"
            ),
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(96))]
    #[test]
    fn generated_acquisitions_preserve_priority_pinning_and_exact_package_origin(
        resolved in proptest::bool::ANY, original in proptest::bool::ANY,
        located in proptest::bool::ANY, discovered in proptest::bool::ANY,
        skills_sh in proptest::bool::ANY, other_repo in proptest::bool::ANY,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let resolved_id = if other_repo {"other/repo/deep/research"} else {"owner/repo/deep/research"};
            let c = catalog(json!([{"name":"research","identifier":"id","source":if skills_sh {"skills.sh"} else {"github"},"repo":"owner/repo","path":"research","resolved_github_id":resolved_id}]));
            let backend = Arc::new(Backend {
                found: BTreeMap::from([(resolved_id.into(),resolved),("owner/repo/research".into(),original),("owner/repo/nested/research".into(),discovered)]),
                located: located.then(|| "nested/research".into()),..Backend::default()
            });
            let acquirer = IndexAcquirer::try_new(backend.clone(),Duration::from_secs(3)).unwrap();
            let result = acquirer.fetch(&c,&identifier("id"),CancellationToken::new()).await.unwrap();
            let expected = if resolved {Some(resolved_id)} else if original {Some("owner/repo/research")} else if skills_sh && located && discovered {Some("owner/repo/nested/research")} else {None};
            proptest::prop_assert_eq!(result.as_ref().map(|r| r.package().source().identifier()),expected);
            let calls = backend.calls.lock().unwrap();
            proptest::prop_assert_eq!(calls.iter().filter(|s| s.as_str() == "resolve:owner/repo").count(),usize::from(!other_repo || !resolved));
            proptest::prop_assert_eq!(calls.iter().filter(|s| s.starts_with("locate:")).count(),usize::from(!resolved && !original && skills_sh));
            Ok(())
        })?;
    }
}
