use super::*;
use tokio::time::Instant;

const CATALOG_ITEMS: usize = 150_000;
const CATALOG_BYTES: usize = 64 * 1024 * 1024;
pub(super) const CATALOG_TTL: Duration = Duration::from_secs(21_600);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClawHubCatalogStop {
    Exhausted,
    Limit,
    Budget,
    PageCap,
    RepeatedCursor,
    Unavailable,
}

/// Entries contain whole fetched pages, so an interactive limit can be exceeded
/// by the last page. Only an exhausted walk is reusable as a complete snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "CatalogData")]
pub struct ClawHubCatalog {
    entries: Vec<ClawHubEntry>,
    stop: ClawHubCatalogStop,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogData {
    entries: Vec<ClawHubEntry>,
    stop: ClawHubCatalogStop,
}
impl TryFrom<CatalogData> for ClawHubCatalog {
    type Error = Error;
    fn try_from(data: CatalogData) -> Result<Self> {
        Self::try_new(data.entries, data.stop)
    }
}
impl ClawHubCatalog {
    pub fn try_new(entries: Vec<ClawHubEntry>, stop: ClawHubCatalogStop) -> Result<Self> {
        let mut seen = BTreeSet::new();
        if entries.len() > CATALOG_ITEMS
            || entries.iter().fold(0usize, |bytes, entry| {
                bytes.saturating_add(entry_bytes(entry))
            }) > CATALOG_BYTES
            || entries.iter().any(|e| !seen.insert(e.address().slug()))
        {
            return Err(invalid());
        }
        Ok(Self { entries, stop })
    }
    pub fn entries(&self) -> &[ClawHubEntry] {
        &self.entries
    }
    pub fn stop(&self) -> ClawHubCatalogStop {
        self.stop
    }
}
fn entry_bytes(entry: &ClawHubEntry) -> usize {
    entry.name().len()
        + entry.description().len()
        + entry.address().slug().len()
        + entry.address().owner().map_or(0, str::len)
        + entry.tags().iter().map(String::len).sum::<usize>()
}

impl ClawHubSource {
    /// Zero walks the complete catalog; a positive count stops after a whole
    /// page reaches the count, inside a twelve-second interactive walk budget.
    /// The source deadline and cancellation bound cached and uncached reads.
    pub async fn catalog(
        &self,
        max_items: usize,
        cancel: CancellationToken,
    ) -> Result<ClawHubCatalog> {
        if max_items > CATALOG_ITEMS {
            return Err(invalid());
        }
        self.http
            .run(
                cancel,
                self.load_catalog(max_items, &mut Transfer::new(&self.http)),
            )
            .await
    }
    pub async fn search(
        &self,
        query: &str,
        limit: usize,
        cancel: CancellationToken,
    ) -> Result<Vec<ClawHubEntry>> {
        if query.len() > 1024 || query.chars().any(char::is_control) || !(1..=100).contains(&limit)
        {
            return Err(invalid());
        }
        let query = query.trim();
        self.http
            .run(cancel, async {
                let mut transfer = Transfer::new(&self.http);
                if !query.is_empty()
                    && terms(query).len() >= 2
                    && let Some(exact) = self.exact(query, &mut transfer).await?
                {
                    return Ok(vec![exact]);
                }
                let entries = if query.is_empty() {
                    dedupe(self.load_catalog(limit, &mut transfer).await?.entries)
                } else if let Some(entries) = self
                    .persisted_search(query, limit, ClawHubSearchKind::Catalog)
                    .await
                {
                    entries
                } else {
                    let catalog = self.load_catalog(0, &mut transfer).await?;
                    if catalog.entries.is_empty() {
                        vec![]
                    } else {
                        let entries = self
                            .finalize(query, catalog.entries, limit, &mut transfer)
                            .await?;
                        self.persist_search(query, limit, ClawHubSearchKind::Catalog, &entries)
                            .await;
                        entries
                    }
                };
                if !entries.is_empty() {
                    return Ok(entries.into_iter().take(limit).collect());
                }
                if let Some(entries) = self
                    .persisted_search(query, limit, ClawHubSearchKind::Listing)
                    .await
                {
                    // Listing hits are finalized again, including current detail
                    // lookups. Catalog-result hits above are already finalized.
                    return self.finalize(query, entries, limit, &mut transfer).await;
                }
                let mut url = self.url(&["skills"], None)?;
                url.query_pairs_mut()
                    .append_pair("search", query)
                    .append_pair("limit", &limit.to_string());
                let Some(data) = get_json(&mut transfer, url).await? else {
                    return Ok(vec![]);
                };
                let items = data
                    .get("items")
                    .unwrap_or(&data)
                    .as_array()
                    .filter(|rows| rows.len() <= 20_000)
                    .ok_or_else(invalid)?;
                let entries = items.iter().take(limit).filter_map(list_entry).collect();
                let entries = self.finalize(query, entries, limit, &mut transfer).await?;
                self.persist_search(query, limit, ClawHubSearchKind::Listing, &entries)
                    .await;
                Ok(entries)
            })
            .await
    }
    async fn load_catalog(
        &self,
        max_items: usize,
        transfer: &mut Transfer<'_>,
    ) -> Result<ClawHubCatalog> {
        {
            let cache = self.catalog_cache.lock().map_err(|_| invalid())?;
            if let Some((at, report)) = &*cache
                && at.elapsed() <= CATALOG_TTL
            {
                return Ok(report.clone());
            }
        }
        if let Some((at, catalog)) = self.persisted_catalog().await {
            *self.catalog_cache.lock().map_err(|_| invalid())? = Some((at, catalog.clone()));
            return Ok(catalog);
        }
        let budget = (max_items > 0).then(|| Instant::now() + Duration::from_secs(12));
        let mut entries = vec![];
        let mut seen = BTreeSet::new();
        let mut cursors = BTreeSet::new();
        let mut cursor: Option<String> = None;
        let mut bytes = 0;
        let mut stop = ClawHubCatalogStop::PageCap;
        let mut failures = 0u32;
        for _ in 0..750 {
            if budget.is_some_and(|end| Instant::now() >= end) {
                stop = ClawHubCatalogStop::Budget;
                break;
            }
            let mut url = self.url(&["skills"], None)?;
            url.query_pairs_mut().append_pair("limit", "200");
            if let Some(cursor) = &cursor {
                url.query_pairs_mut().append_pair("cursor", cursor);
            }
            let page = super::retry::catalog_page(transfer, url);
            let data = if let Some(end) = budget {
                match tokio::time::timeout_at(end, page).await {
                    Ok(data) => data?,
                    Err(_) => {
                        stop = ClawHubCatalogStop::Budget;
                        break;
                    }
                }
            } else {
                page.await?
            };
            let Some(data) = data else {
                failures += 1;
                if failures == 5 {
                    stop = ClawHubCatalogStop::Unavailable;
                    break;
                }
                let delay = if budget.is_some() {
                    Duration::from_millis(500)
                } else {
                    Duration::from_secs((1u64 << failures).min(8))
                };
                let sleep = tokio::time::sleep(delay);
                if let Some(end) = budget {
                    if tokio::time::timeout_at(end, sleep).await.is_err() {
                        stop = ClawHubCatalogStop::Budget;
                        break;
                    }
                } else {
                    sleep.await;
                }
                continue;
            };
            failures = 0;
            let items = data
                .get("items")
                .and_then(Value::as_array)
                .filter(|v| v.len() <= 200)
                .ok_or_else(invalid)?;
            cursor = match &data["nextCursor"] {
                Value::Null => None,
                Value::String(s) if s.is_empty() => None,
                Value::String(s) if s.len() <= 4096 && !s.chars().any(char::is_control) => {
                    Some(s.clone())
                }
                _ => return Err(invalid()),
            };
            for entry in items.iter().filter_map(list_entry) {
                if seen.insert(entry.address().slug().to_owned()) {
                    bytes += entry_bytes(&entry);
                    if entries.len() == CATALOG_ITEMS || bytes > CATALOG_BYTES {
                        return Err(invalid());
                    }
                    entries.push(entry);
                }
            }
            if cursor.is_none() || items.is_empty() {
                stop = ClawHubCatalogStop::Exhausted;
                break;
            }
            if max_items > 0 && entries.len() >= max_items {
                stop = ClawHubCatalogStop::Limit;
                break;
            }
            if !cursors.insert(cursor.clone()) {
                stop = ClawHubCatalogStop::RepeatedCursor;
                break;
            }
        }
        let report = ClawHubCatalog::try_new(entries, stop)?;
        if stop == ClawHubCatalogStop::Exhausted {
            let observed = Instant::now();
            self.persist_catalog(&report).await;
            *self.catalog_cache.lock().map_err(|_| invalid())? = Some((observed, report.clone()));
        }
        Ok(report)
    }
    async fn exact(
        &self,
        query: &str,
        transfer: &mut Transfer<'_>,
    ) -> Result<Option<ClawHubEntry>> {
        let mut candidates = vec![];
        if let Ok(id) = ClawHubSkill::try_new(query) {
            candidates.push(id.slug().to_owned());
        }
        let terms = terms(query);
        if !terms.is_empty() {
            let base = terms.join("-");
            if terms.len() >= 2 {
                candidates.extend(
                    ["agent", "skill", "tool", "assistant", "playbook"]
                        .iter()
                        .map(|suffix| format!("{base}-{suffix}")),
                );
            }
            candidates.push(base);
        }
        let mut seen = BTreeSet::new();
        for candidate in candidates {
            if !seen.insert(candidate.clone()) {
                continue;
            }
            let Ok(address) = ClawHubSkill::try_new(candidate) else {
                continue;
            };
            if let Some(data) = self.detail(&address, transfer).await? {
                return Ok(Some(ClawHubEntry::from_remote(
                    address.enriched(&data)?,
                    &data,
                )?));
            }
        }
        Ok(None)
    }
    async fn finalize(
        &self,
        query: &str,
        entries: Vec<ClawHubEntry>,
        limit: usize,
        transfer: &mut Transfer<'_>,
    ) -> Result<Vec<ClawHubEntry>> {
        if query.is_empty() {
            return Ok(dedupe(entries).into_iter().take(limit).collect());
        }
        let mut ranked: Vec<_> = entries
            .iter()
            .filter_map(|entry| {
                let score = score(query, entry);
                (score > 0).then_some((score, entry.clone()))
            })
            .collect();
        ranked.sort_by(|(a, left), (b, right)| {
            b.cmp(a)
                .then_with(|| left.name().to_lowercase().cmp(&right.name().to_lowercase()))
                .then_with(|| {
                    left.address()
                        .slug()
                        .to_lowercase()
                        .cmp(&right.address().slug().to_lowercase())
                })
        });
        let mut filtered = dedupe(ranked.into_iter().map(|(_, entry)| entry).collect());
        if let Some(exact) = self.exact(query, transfer).await? {
            filtered = dedupe(
                std::iter::once(exact)
                    .chain(filtered.into_iter().filter(|e| score(query, e) >= 20))
                    .collect(),
            );
        }
        let identifier_query = query.as_bytes()[0].is_ascii_alphanumeric()
            && query
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b));
        let results = if !filtered.is_empty() || identifier_query {
            filtered
        } else {
            dedupe(entries)
        };
        Ok(results.into_iter().take(limit).collect())
    }
}

fn list_entry(data: &Value) -> Option<ClawHubEntry> {
    let address = ClawHubSkill::checked(data["slug"].as_str()?, owner(data)).ok()?;
    ClawHubEntry::from_remote(address, data).ok()
}
fn terms(value: &str) -> Vec<String> {
    value
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .collect()
}
fn dedupe(entries: Vec<ClawHubEntry>) -> Vec<ClawHubEntry> {
    let mut seen = BTreeSet::new();
    entries
        .into_iter()
        .filter(|e| seen.insert(e.address().slug().to_lowercase()))
        .collect()
}
fn score(query: &str, entry: &ClawHubEntry) -> u32 {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return 1;
    }
    let id = entry.address().slug().to_lowercase();
    let name = entry.name().to_lowercase();
    let description = entry.description().to_lowercase();
    let query_terms = terms(&query);
    let id_terms = terms(&id);
    let name_terms = terms(&name);
    let normalized_id = id_terms.join(" ");
    let normalized_name = name_terms.join(" ");
    let checks = [
        (140, query == id),
        (130, query == name),
        (125, normalized_id == query),
        (120, normalized_name == query),
        (95, normalized_id.starts_with(&query)),
        (90, normalized_name.starts_with(&query)),
        (
            70,
            !query_terms.is_empty() && id_terms.starts_with(&query_terms),
        ),
        (
            65,
            !query_terms.is_empty() && name_terms.starts_with(&query_terms),
        ),
        (40, id.contains(&query)),
        (35, name.contains(&query)),
        (10, description.contains(&query)),
    ];
    checks
        .into_iter()
        .filter_map(|(points, hit)| hit.then_some(points))
        .sum::<u32>()
        + query_terms
            .iter()
            .map(|term| {
                15 * u32::from(id_terms.contains(term))
                    + 12 * u32::from(name_terms.contains(term))
                    + 3 * u32::from(description.contains(term))
            })
            .sum::<u32>()
}
