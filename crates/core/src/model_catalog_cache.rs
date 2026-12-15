//! Pure in-memory cache of the last-known model catalog, keyed by runtime
//! context and protected by an invalidation epoch.
//!
//! Entries are preview-only hints for new tabs before `get_available_models`
//! answers authoritatively. Uncertain contexts (such as `Backend::Command` or
//! missing home paths) return `None` from [`CatalogContextKey::local`] so they
//! conservatively miss instead of risking cross-context contamination.

use std::collections::HashMap;

use crate::backend::Backend;

/// The authorized runtime context a cached model catalog belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CatalogContextKey {
    /// Another machine's session, identified by its machine key/fingerprint.
    Remote { machine: String },
    /// This computer or a WSL distro, identified by backend and resolved homes.
    Local {
        backend: Backend,
        agent_home: String,
        config_home: String,
    },
}

impl CatalogContextKey {
    /// Key for a remote machine; `None` if `machine` is blank.
    pub fn remote(machine: impl Into<String>) -> Option<Self> {
        let machine = machine.into();
        (!machine.trim().is_empty()).then_some(Self::Remote { machine })
    }

    /// Key for a local or WSL runtime context; `None` for [`Backend::Command`]
    /// or blank homes so uncertain environments conservatively miss.
    pub fn local(
        backend: Backend,
        agent_home: impl Into<String>,
        config_home: impl Into<String>,
    ) -> Option<Self> {
        if matches!(backend, Backend::Command { .. }) {
            return None;
        }
        let agent_home = agent_home.into();
        let config_home = config_home.into();
        if agent_home.trim().is_empty() || config_home.trim().is_empty() {
            return None;
        }
        Some(Self::Local {
            backend,
            agent_home,
            config_home,
        })
    }
}

/// In-memory cache of model catalogs per [`CatalogContextKey`].
///
/// Callers capture [`Self::epoch`] before issuing `get_available_models` and
/// pass it back to [`Self::put`]. Any invalidation increments the epoch so
/// stale in-flight responses are rejected.
#[derive(Debug, Clone)]
pub struct ModelCatalogCache<T> {
    entries: HashMap<CatalogContextKey, Vec<T>>,
    epoch: u64,
}

impl<T> Default for ModelCatalogCache<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ModelCatalogCache<T> {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            epoch: 0,
        }
    }

    /// Current invalidation epoch, captured before issuing a catalog read.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Cached non-empty catalog for `key`, if any.
    pub fn get(&self, key: &CatalogContextKey) -> Option<&[T]> {
        self.entries
            .get(key)
            .filter(|items| !items.is_empty())
            .map(Vec::as_slice)
    }

    /// Store an authoritative catalog for `key` if `epoch` still matches the
    /// current epoch. An empty authoritative list removes any prior entry so
    /// logged-out contexts do not keep showing stale models.
    ///
    /// Returns `true` if the write was accepted, `false` if rejected as stale.
    pub fn put(&mut self, key: CatalogContextKey, epoch: u64, items: Vec<T>) -> bool {
        if epoch != self.epoch {
            return false;
        }
        if items.is_empty() {
            self.entries.remove(&key);
        } else {
            self.entries.insert(key, items);
        }
        true
    }

    /// Drop `key`'s entry and advance the epoch so in-flight writes are ignored.
    pub fn invalidate_context(&mut self, key: &CatalogContextKey) {
        self.entries.remove(key);
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// Drop `machine`'s remote entry and advance the epoch.
    pub fn invalidate_machine(&mut self, machine: &str) {
        self.entries.remove(&CatalogContextKey::Remote {
            machine: machine.to_string(),
        });
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// Drop all local and WSL entries and advance the epoch.
    pub fn invalidate_local(&mut self) {
        self.entries
            .retain(|key, _| !matches!(key, CatalogContextKey::Local { .. }));
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// Drop all entries and advance the epoch.
    pub fn invalidate_all(&mut self) {
        self.entries.clear();
        self.epoch = self.epoch.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local_key(agent_home: &str, config_home: &str) -> CatalogContextKey {
        CatalogContextKey::local(Backend::Local, agent_home, config_home).unwrap()
    }

    fn wsl_key(distro: &str, agent_home: &str, config_home: &str) -> CatalogContextKey {
        CatalogContextKey::local(
            Backend::Wsl {
                distro: distro.to_string(),
            },
            agent_home,
            config_home,
        )
        .unwrap()
    }

    #[test]
    fn hit_miss_and_atomic_replacement() {
        let mut cache = ModelCatalogCache::<&str>::new();
        let key = local_key("/home/a/.agent", "/home/a/.config");
        assert_eq!(cache.get(&key), None);

        let epoch = cache.epoch();
        assert!(cache.put(key.clone(), epoch, vec!["claude-sonnet", "gpt-5"]));
        assert_eq!(cache.get(&key), Some(&["claude-sonnet", "gpt-5"][..]));

        // Atomic replacement overwrites the previous list completely.
        assert!(cache.put(key.clone(), epoch, vec!["gemini-2.5"]));
        assert_eq!(cache.get(&key), Some(&["gemini-2.5"][..]));
    }

    #[test]
    fn isolates_backends_homes_and_remote_machines() {
        let mut cache = ModelCatalogCache::<&str>::new();
        let epoch = cache.epoch();

        let local_a = local_key("/a/agent", "/a/config");
        let local_b = local_key("/b/agent", "/a/config");
        let local_c = local_key("/a/agent", "/b/config");
        let wsl_ubuntu = wsl_key("Ubuntu", "/a/agent", "/a/config");
        let wsl_debian = wsl_key("Debian", "/a/agent", "/a/config");
        let remote_1 = CatalogContextKey::remote("machine-1").unwrap();
        let remote_2 = CatalogContextKey::remote("machine-2").unwrap();

        assert!(cache.put(local_a.clone(), epoch, vec!["local-a"]));
        assert!(cache.put(local_b.clone(), epoch, vec!["local-b"]));
        assert!(cache.put(local_c.clone(), epoch, vec!["local-c"]));
        assert!(cache.put(wsl_ubuntu.clone(), epoch, vec!["ubuntu"]));
        assert!(cache.put(wsl_debian.clone(), epoch, vec!["debian"]));
        assert!(cache.put(remote_1.clone(), epoch, vec!["r1"]));
        assert!(cache.put(remote_2.clone(), epoch, vec!["r2"]));

        assert_eq!(cache.get(&local_a), Some(&["local-a"][..]));
        assert_eq!(cache.get(&local_b), Some(&["local-b"][..]));
        assert_eq!(cache.get(&local_c), Some(&["local-c"][..]));
        assert_eq!(cache.get(&wsl_ubuntu), Some(&["ubuntu"][..]));
        assert_eq!(cache.get(&wsl_debian), Some(&["debian"][..]));
        assert_eq!(cache.get(&remote_1), Some(&["r1"][..]));
        assert_eq!(cache.get(&remote_2), Some(&["r2"][..]));
    }

    #[test]
    fn command_backend_and_blank_identifiers_conservatively_miss() {
        let cmd = Backend::Command {
            prefix: vec!["orb".into(), "-m".into(), "dev".into()],
        };
        assert_eq!(CatalogContextKey::local(cmd, "/agent", "/config"), None);
        assert_eq!(
            CatalogContextKey::local(Backend::Local, "", "/config"),
            None
        );
        assert_eq!(
            CatalogContextKey::local(Backend::Local, "   ", "/config"),
            None
        );
        assert_eq!(CatalogContextKey::local(Backend::Local, "/agent", ""), None);
        assert_eq!(
            CatalogContextKey::local(Backend::Local, "/agent", "  "),
            None
        );
        assert_eq!(CatalogContextKey::remote(""), None);
        assert_eq!(CatalogContextKey::remote("  "), None);
    }

    #[test]
    fn empty_authoritative_list_removes_stale_entry() {
        let mut cache = ModelCatalogCache::<&str>::new();
        let key = local_key("/a/agent", "/a/config");
        let epoch = cache.epoch();

        assert!(cache.put(key.clone(), epoch, vec!["claude-sonnet"]));
        assert_eq!(cache.get(&key), Some(&["claude-sonnet"][..]));

        assert!(cache.put(key.clone(), epoch, vec![]));
        assert_eq!(cache.get(&key), None);
    }

    #[test]
    fn invalidation_scopes_work_as_expected() {
        let mut cache = ModelCatalogCache::<&str>::new();
        let local = local_key("/a/agent", "/a/config");
        let wsl = wsl_key("Ubuntu", "/u/agent", "/u/config");
        let r1 = CatalogContextKey::remote("m1").unwrap();
        let r2 = CatalogContextKey::remote("m2").unwrap();

        let e0 = cache.epoch();
        cache.put(local.clone(), e0, vec!["local"]);
        cache.put(wsl.clone(), e0, vec!["wsl"]);
        cache.put(r1.clone(), e0, vec!["r1"]);
        cache.put(r2.clone(), e0, vec!["r2"]);

        // invalidate_context removes only that context.
        cache.invalidate_context(&wsl);
        assert_eq!(cache.get(&wsl), None);
        assert_eq!(cache.get(&local), Some(&["local"][..]));
        assert_eq!(cache.get(&r1), Some(&["r1"][..]));
        assert_eq!(cache.get(&r2), Some(&["r2"][..]));

        // invalidate_machine removes only that machine.
        cache.invalidate_machine("m1");
        assert_eq!(cache.get(&r1), None);
        assert_eq!(cache.get(&r2), Some(&["r2"][..]));
        assert_eq!(cache.get(&local), Some(&["local"][..]));

        // invalidate_local removes local & WSL, keeping remote.
        let e = cache.epoch();
        cache.put(wsl.clone(), e, vec!["wsl-2"]);
        cache.invalidate_local();
        assert_eq!(cache.get(&local), None);
        assert_eq!(cache.get(&wsl), None);
        assert_eq!(cache.get(&r2), Some(&["r2"][..]));

        // invalidate_all clears everything.
        let e = cache.epoch();
        cache.put(local.clone(), e, vec!["local-2"]);
        cache.invalidate_all();
        assert_eq!(cache.get(&local), None);
        assert_eq!(cache.get(&r2), None);
    }

    #[test]
    fn stale_in_flight_put_is_rejected_after_invalidation() {
        let mut cache = ModelCatalogCache::<&str>::new();
        let key = local_key("/a/agent", "/a/config");

        let captured = cache.epoch();
        cache.invalidate_local();
        assert_ne!(cache.epoch(), captured);

        // Stale response from before invalidation must be rejected.
        assert!(!cache.put(key.clone(), captured, vec!["stale-model"]));
        assert_eq!(cache.get(&key), None);

        // Fresh response captured at the new epoch succeeds.
        let fresh = cache.epoch();
        assert!(cache.put(key.clone(), fresh, vec!["fresh-model"]));
        assert_eq!(cache.get(&key), Some(&["fresh-model"][..]));
    }
}
