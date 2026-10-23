//! Explicitly reviewed, local skill packages and atomic managed installation.
mod package;
mod store;
pub use package::{PackageSource, ReviewedPackage, SkillPackage};
pub use store::{InstalledPackage, SkillStore, StoreSnapshot};

use serde::{Deserialize, de};
use std::{collections::BTreeMap, fmt, marker::PhantomData};

// JSON object duplicates must not silently replace reviewed or persisted inputs.
fn unique_map<'de, D, T>(deserializer: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: de::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Visitor<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Visitor<T> {
        type Value = BTreeMap<String, T>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a bounded object with unique keys")
        }
        fn visit_map<A: de::MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
            let mut result = BTreeMap::new();
            while let Some((key, value)) = access.next_entry()? {
                if result.len() >= 128 || result.insert(key, value).is_some() {
                    return Err(de::Error::custom("duplicate key or object limit"));
                }
            }
            Ok(result)
        }
    }
    deserializer.deserialize_map(Visitor(PhantomData))
}
