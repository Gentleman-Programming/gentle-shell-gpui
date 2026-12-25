//! An extension's private storage: one JSON object, kept in memory on its
//! thread and saved by the host. These checks bound what `storage.set` can
//! add and what a stored file may hold when it is read back.

use serde_json::{Map, Value};

/// The most serialized JSON one extension may keep. A reminder's counters
/// or a list of recent items fit in a few KiB; 1 MiB leaves room for a
/// cache of real data while keeping every extension's storage cheap to hold
/// in memory and to rewrite whole on each save.
pub const STORAGE_MAX_BYTES: usize = 1024 * 1024;
/// The most serialized JSON one value may take: a sixteenth of the whole,
/// so one call can't fill the storage and one change keeps the save small.
pub const STORAGE_VALUE_MAX_BYTES: usize = 64 * 1024;
pub const STORAGE_KEY_MAX: usize = 128;
/// Nesting of arrays and objects inside one value; deeper data is almost
/// certainly a cycle-like accident, and every reader may recurse safely.
pub const STORAGE_DEPTH_MAX: usize = 32;

/// A whole storage, as read back from disk: every key and value within the
/// limits, and the total within [`STORAGE_MAX_BYTES`].
pub fn check_storage(map: &Map<String, Value>) -> Result<(), String> {
    for (key, value) in map {
        check_entry(key, value)?;
    }
    check_total(map.iter().map(|(k, v)| entry_len(k, v)), map.len())
}

/// `storage.set(key, value)` on `map`: allowed when the entry is within the
/// limits and the storage with it stays within [`STORAGE_MAX_BYTES`].
pub fn check_storage_set(map: &Map<String, Value>, key: &str, value: &Value) -> Result<(), String> {
    check_entry(key, value)?;
    let others = map.iter().filter(|(k, _)| k.as_str() != key);
    let count = others.clone().count() + 1;
    check_total(
        others
            .map(|(k, v)| entry_len(k, v))
            .chain([entry_len(key, value)]),
        count,
    )
}

fn check_entry(key: &str, value: &Value) -> Result<(), String> {
    let chars = key.chars().count();
    if chars == 0 || chars > STORAGE_KEY_MAX {
        return Err(format!(
            "storage keys must be 1-{STORAGE_KEY_MAX} characters"
        ));
    }
    if too_deep(value, STORAGE_DEPTH_MAX) {
        return Err(format!(
            "storage \"{key}\": nested deeper than {STORAGE_DEPTH_MAX} levels"
        ));
    }
    if json_len(value) > STORAGE_VALUE_MAX_BYTES {
        return Err(format!(
            "storage \"{key}\": larger than {} KiB",
            STORAGE_VALUE_MAX_BYTES / 1024
        ));
    }
    Ok(())
}

/// The compact serialization's length of an object with these entries.
fn check_total(entries: impl Iterator<Item = usize>, count: usize) -> Result<(), String> {
    let total = 2 + count.saturating_sub(1) + entries.sum::<usize>();
    if total > STORAGE_MAX_BYTES {
        return Err(format!(
            "storage would be larger than {} MiB",
            STORAGE_MAX_BYTES / (1024 * 1024)
        ));
    }
    Ok(())
}

/// `"key":value`, compact.
fn entry_len(key: &str, value: &Value) -> usize {
    json_len(&Value::from(key)) + 1 + json_len(value)
}

fn json_len(value: &Value) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |s| s.len())
}

/// Whether `value` nests arrays/objects more than `levels` deep (a scalar
/// is 0, `[]` is 1). Stops descending at the limit, so it is safe on any
/// input.
fn too_deep(value: &Value, levels: usize) -> bool {
    match value {
        Value::Array(items) => levels == 0 || items.iter().any(|v| too_deep(v, levels - 1)),
        Value::Object(map) => levels == 0 || map.values().any(|v| too_deep(v, levels - 1)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn nested(levels: usize) -> Value {
        (0..levels).fold(json!(1), |inner, _| json!([inner]))
    }

    /// A string value whose `"key":"…"` entry makes `map` serialize to
    /// exactly `total` bytes once inserted.
    fn filler(map: &Map<String, Value>, key: &str, total: usize) -> Value {
        let mut with = map.clone();
        with.insert(key.to_string(), json!(""));
        let base = serde_json::to_string(&with).unwrap().len();
        json!("a".repeat(total - base))
    }

    #[test]
    fn keys_values_and_depth_are_bounded() {
        let map = Map::new();
        assert!(check_storage_set(&map, &"k".repeat(128), &json!(1)).is_ok());
        assert_eq!(
            check_storage_set(&map, &"k".repeat(129), &json!(1)),
            Err("storage keys must be 1-128 characters".to_string())
        );
        assert!(check_storage_set(&map, "", &json!(1)).is_err());
        // `"…"` adds two bytes of quotes.
        let at_limit = json!("v".repeat(STORAGE_VALUE_MAX_BYTES - 2));
        assert!(check_storage_set(&map, "k", &at_limit).is_ok());
        assert_eq!(
            check_storage_set(&map, "k", &json!("v".repeat(STORAGE_VALUE_MAX_BYTES - 1))),
            Err("storage \"k\": larger than 64 KiB".to_string())
        );
        assert!(check_storage_set(&map, "k", &nested(32)).is_ok());
        assert_eq!(
            check_storage_set(&map, "k", &nested(33)),
            Err("storage \"k\": nested deeper than 32 levels".to_string())
        );
    }

    #[test]
    fn the_whole_storage_stays_within_1_mib() {
        // Fill with 60 KiB values up to just under the limit.
        let mut map = Map::new();
        for i in 0..16 {
            map.insert(format!("k{i}"), json!("v".repeat(60 * 1024)));
        }
        assert!(check_storage(&map).is_ok());
        let exact = filler(&map, "last", STORAGE_MAX_BYTES);
        assert!(check_storage_set(&map, "last", &exact).is_ok());
        let mut full = map.clone();
        full.insert("last".to_string(), exact.clone());
        assert_eq!(
            serde_json::to_string(&full).unwrap().len(),
            STORAGE_MAX_BYTES
        );
        assert!(check_storage(&full).is_ok());
        // One byte more is refused, and the check on read agrees.
        let over = json!(format!("{}a", exact.as_str().unwrap()));
        assert_eq!(
            check_storage_set(&map, "last", &over),
            Err("storage would be larger than 1 MiB".to_string())
        );
        full.insert("last".to_string(), over);
        assert!(check_storage(&full).is_err());
        // Replacing a key counts its new value, not both.
        assert!(check_storage_set(&full, "last", &json!(1)).is_ok());
    }
}
