//! Persistent host role and first-host recovery receipts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use pi_rpc::remote::relay::{self as wire, MachineList};
use serde_json::Value;

use crate::saved;

pub struct Role {
    file: PathBuf,
    sentinel: PathBuf,
    generation: Option<String>,
    list: MachineList,
    receipts: BTreeMap<String, bool>,
    receipts_unknown: bool,
    publication_ambiguous: bool,
    #[cfg(test)]
    fail_after_publication: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FirstHostOutcome {
    Applied,
    Cancelled,
}

impl Role {
    pub fn load(state: &Path) -> Self {
        let file = state.join("machines.json");
        let sentinel = state.join("first-host-format.json");
        let marker = std::fs::read_to_string(&sentinel);
        let generation = marker.as_ref().ok().and_then(|text| {
            serde_json::from_str::<String>(text)
                .ok()
                .filter(|s| wire::saved_id(s))
        });
        let sentinel_absent = marker
            .as_ref()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        let loaded = match std::fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str::<Value>(&text).ok().and_then(|value| {
                let list = wire::parse_machine_list(&value)?;
                let marker_matches = match (&generation, value.get("firstHostGeneration")) {
                    (Some(generation), Some(Value::String(stored))) => {
                        generation == stored && value.get("firstHostReceipts").is_some()
                    }
                    (None, None) => sentinel_absent && value.get("firstHostReceipts").is_none(),
                    _ => false,
                };
                let receipts = match value.get("firstHostReceipts") {
                    None => BTreeMap::new(),
                    Some(value) => {
                        let mut receipts = BTreeMap::new();
                        for (key, value) in value.as_object()? {
                            if key.is_empty() {
                                return None;
                            }
                            receipts.insert(key.clone(), value.as_bool()?);
                        }
                        receipts
                    }
                };
                let unknown = match value.get("firstHostReceiptsUnknown") {
                    None => false,
                    Some(Value::Bool(true)) => true,
                    Some(_) => return None,
                };
                Some((list, receipts, unknown || !marker_matches))
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Some((MachineList::default(), BTreeMap::new(), !sentinel_absent))
            }
            Err(_) => None,
        };
        let (list, receipts, receipts_unknown) = loaded.unwrap_or_else(|| {
            eprintln!("{} can't be read: not the host", file.display());
            (MachineList::default(), BTreeMap::new(), true)
        });
        Self {
            file,
            sentinel,
            generation,
            list,
            receipts,
            receipts_unknown,
            publication_ambiguous: false,
            #[cfg(test)]
            fail_after_publication: false,
        }
    }

    pub fn list(&self) -> &MachineList {
        &self.list
    }

    pub fn make_host(&mut self, machines: Vec<Value>) -> Result<(), String> {
        self.save(MachineList {
            host: true,
            moved: None,
            machines,
        })
    }

    pub fn put(&mut self, machines: Vec<Value>) -> Result<(), String> {
        if !self.list.host {
            return Err(match &self.list.moved {
                Some(moved) => format!("this machine isn't the host; the host is {moved}"),
                None => "this machine isn't the host".into(),
            });
        }
        self.make_host(machines)
    }

    pub fn step_down(&mut self, host: String) -> Result<(), String> {
        self.save(MachineList {
            host: false,
            moved: Some(host),
            machines: Vec::new(),
        })
    }

    /// Call under the same mutex as `resolve_or_cancel`. Existing receipts are
    /// immutable; a key can never be applied after cancellation.
    pub(crate) fn apply_first_host(
        &mut self,
        key: &str,
        machines: Vec<Value>,
    ) -> Result<FirstHostOutcome, String> {
        self.check_key(key)?;
        if let Some(applied) = self.receipts.get(key) {
            return Ok(if *applied {
                FirstHostOutcome::Applied
            } else {
                FirstHostOutcome::Cancelled
            });
        }
        if self.list.host || self.list.moved.is_some() {
            return Err("first-host promotion requires an unassigned role".into());
        }
        self.ensure_generation()?;
        let mut receipts = self.receipts.clone();
        receipts.insert(key.to_owned(), true);
        self.save_with_receipts(
            MachineList {
                host: true,
                moved: None,
                machines,
            },
            receipts,
        )?;
        Ok(FirstHostOutcome::Applied)
    }

    /// Persist a cancellation fence before reporting that an attempt did not apply.
    pub(crate) fn resolve_or_cancel(&mut self, key: &str) -> Result<FirstHostOutcome, String> {
        self.check_key(key)?;
        if let Some(applied) = self.receipts.get(key) {
            return Ok(if *applied {
                FirstHostOutcome::Applied
            } else {
                FirstHostOutcome::Cancelled
            });
        }
        self.ensure_generation()?;
        let mut receipts = self.receipts.clone();
        receipts.insert(key.to_owned(), false);
        self.save_with_receipts(self.list.clone(), receipts)?;
        Ok(FirstHostOutcome::Cancelled)
    }

    fn ensure_generation(&mut self) -> Result<(), String> {
        if self.generation.is_none() {
            let generation = saved::new_id();
            if let Err(error) =
                saved::write_private(&self.sentinel, &serde_json::to_string(&generation).unwrap())
            {
                self.publication_ambiguous = rename_may_be_ambiguous(&self.sentinel, &error);
                return Err(format!("could not save first-host sentinel: {error:#}"));
            }
            if let Err(error) = saved::sync_parent(&self.sentinel) {
                self.publication_ambiguous = true;
                return Err(format!("could not save first-host sentinel: {error:#}"));
            }
            self.generation = Some(generation);
        }
        Ok(())
    }

    fn check_key(&self, key: &str) -> Result<(), String> {
        if self.receipts_unknown || self.publication_ambiguous {
            return Err("machine role state is unreadable or uncertain".into());
        }
        if key.is_empty() || key.len() > 256 {
            return Err("invalid first-host key".into());
        }
        // Retain every fence forever: at capacity reject new keys, but keep
        // resolving existing keys. Eviction could revive a delayed request.
        if !self.receipts.contains_key(key) && self.receipts.len() >= 1024 {
            return Err("first-host receipt capacity exhausted".into());
        }
        Ok(())
    }

    fn save(&mut self, list: MachineList) -> Result<(), String> {
        if self.publication_ambiguous {
            return Err("machine role publication is uncertain; reload required".into());
        }
        self.save_with_receipts(list, self.receipts.clone())
    }

    fn save_with_receipts(
        &mut self,
        list: MachineList,
        receipts: BTreeMap<String, bool>,
    ) -> Result<(), String> {
        let mut text = wire::machine_list(&list);
        if let Some(object) = text.as_object_mut() {
            object.remove("type");
            if let Some(generation) = &self.generation {
                object.insert(
                    "firstHostGeneration".into(),
                    Value::String(generation.clone()),
                );
            }
            if self.generation.is_some() || !receipts.is_empty() {
                object.insert(
                    "firstHostReceipts".into(),
                    serde_json::to_value(&receipts).expect("receipt serialization"),
                );
            }
            // A legacy recovery after a damaged load must never erase the
            // possibility that the old file contained receipts.
            if self.receipts_unknown {
                object.insert("firstHostReceiptsUnknown".into(), Value::Bool(true));
            }
        }
        if let Err(error) = saved::write_private(&self.file, &text.to_string()) {
            self.publication_ambiguous = rename_may_be_ambiguous(&self.file, &error);
            return Err(format!("could not save the machine list: {error:#}"));
        }
        #[cfg(not(test))]
        let result = saved::sync_parent(&self.file);
        #[cfg(test)]
        let result = if self.fail_after_publication {
            Err(anyhow::anyhow!("simulated error after publication"))
        } else {
            saved::sync_parent(&self.file)
        };
        if let Err(error) = result {
            // Publication may have happened despite a later failure. Do not
            // infer either outcome or overwrite it until reloaded.
            self.publication_ambiguous = true;
            return Err(format!("could not save the machine list: {error:#}"));
        }
        self.list = list;
        self.receipts = receipts;
        Ok(())
    }
}

// `write_private` labels rename errors; earlier errors cannot have published.
// A failed rename itself can be ambiguous on some filesystems.
fn rename_may_be_ambiguous(path: &Path, error: &anyhow::Error) -> bool {
    let rename_context = format!("could not replace {}", path.display());
    error
        .chain()
        .any(|cause| cause.to_string() == rename_context)
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("role-recovery-{}", crate::saved::new_id()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn interrupted_sentinel_initialization_fails_closed() {
        let dir = Scratch::new();
        std::fs::write(dir.0.join("first-host-format.json"), "\"0123456789abcdef\"").unwrap();
        let mut role = Role::load(&dir.0);
        assert!(role.resolve_or_cancel("attempt").is_err());
        role.make_host(vec![]).unwrap();
        assert!(Role::load(&dir.0).resolve_or_cancel("attempt").is_err());
    }

    #[test]
    fn downgrade_stripping_receipts_cannot_confirm_cancellation() {
        let dir = Scratch::new();
        let mut role = Role::load(&dir.0);
        assert_eq!(
            role.apply_first_host("attempt", vec![]).unwrap(),
            FirstHostOutcome::Applied
        );
        // An old server writes only the legacy role and loses the receipt.
        std::fs::write(
            dir.0.join("machines.json"),
            wire::machine_list(role.list()).to_string(),
        )
        .unwrap();
        let mut reloaded = Role::load(&dir.0);
        assert!(reloaded.resolve_or_cancel("attempt").is_err());
    }

    #[test]
    fn applied_and_cancelled_are_fenced_across_restart_and_legacy_writes() {
        let dir = Scratch::new();
        let mut role = Role::load(&dir.0);
        assert_eq!(
            role.apply_first_host("a", vec![serde_json::json!({"id":"x"})])
                .unwrap(),
            FirstHostOutcome::Applied
        );
        role.put(vec![]).unwrap();
        role.step_down("elsewhere".into()).unwrap();
        let mut role = Role::load(&dir.0);
        assert_eq!(
            role.resolve_or_cancel("a").unwrap(),
            FirstHostOutcome::Applied
        );
        assert_eq!(
            role.resolve_or_cancel("b").unwrap(),
            FirstHostOutcome::Cancelled
        );
        let mut role = Role::load(&dir.0);
        assert_eq!(
            role.apply_first_host("b", vec![]).unwrap(),
            FirstHostOutcome::Cancelled
        );
        assert!(!role.list().host);
    }

    #[test]
    fn legacy_recovery_from_corruption_permanently_preserves_unknown_outcomes() {
        let dir = Scratch::new();
        let file = dir.0.join("machines.json");
        std::fs::write(&file, "broken").unwrap();
        let mut role = Role::load(&dir.0);
        assert!(role.resolve_or_cancel("unknown").is_err());
        role.make_host(vec![]).unwrap();
        assert!(role.list().host);
        role.put(vec![]).unwrap();
        role.step_down("elsewhere".into()).unwrap();
        let mut role = Role::load(&dir.0);
        assert!(!role.list().host);
        assert!(role.resolve_or_cancel("unknown").is_err());
        assert!(role.apply_first_host("unknown", vec![]).is_err());
        role.make_host(vec![]).unwrap();
        let mut role = Role::load(&dir.0);
        assert!(role.resolve_or_cancel("unknown").is_err());
    }

    #[test]
    fn pre_publication_failures_allow_legacy_retry_in_same_instance() {
        for sentinel in [false, true] {
            let dir = Scratch::new();
            let state = dir.0.join("missing");
            let mut role = Role::load(&state);
            if sentinel {
                assert!(role.resolve_or_cancel("attempt").is_err());
            } else {
                assert!(role.make_host(vec![]).is_err());
            }
            assert!(!role.list().host);
            std::fs::create_dir(&state).unwrap();
            role.make_host(vec![]).unwrap();
            assert!(role.list().host);
            assert!(Role::load(&state).list().host);
        }
    }

    #[test]
    fn post_publication_error_blocks_rewrites_until_restart() {
        let dir = Scratch::new();
        let mut role = Role::load(&dir.0);
        role.fail_after_publication = true;
        assert!(role.apply_first_host("a", vec![]).is_err());
        assert!(role.resolve_or_cancel("a").is_err());
        assert!(role.make_host(vec![]).is_err());
        let mut role = Role::load(&dir.0);
        assert!(role.list().host);
        assert_eq!(
            role.resolve_or_cancel("a").unwrap(),
            FirstHostOutcome::Applied
        );
        role.step_down("elsewhere".into()).unwrap();
        assert_eq!(
            Role::load(&dir.0).resolve_or_cancel("a").unwrap(),
            FirstHostOutcome::Applied
        );
    }

    #[test]
    fn receipt_survives_a_new_process_after_replacement() {
        const CHILD: &str = "GSS_ROLE_RESTART_TEST_DIR";
        if let Some(dir) = std::env::var_os(CHILD) {
            let mut role = Role::load(Path::new(&dir));
            assert_eq!(
                role.resolve_or_cancel("cancelled").unwrap(),
                FirstHostOutcome::Cancelled
            );
            assert_eq!(
                role.resolve_or_cancel("applied").unwrap(),
                FirstHostOutcome::Applied
            );
            assert!(role.list().host);
            return;
        }
        let dir = Scratch::new();
        let mut role = Role::load(&dir.0);
        assert_eq!(
            role.resolve_or_cancel("cancelled").unwrap(),
            FirstHostOutcome::Cancelled
        );
        assert_eq!(
            role.apply_first_host("applied", vec![]).unwrap(),
            FirstHostOutcome::Applied
        );
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "role::tests::receipt_survives_a_new_process_after_replacement",
            ])
            .env(CHILD, &dir.0)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn corrupt_or_failed_publication_cannot_confirm() {
        let dir = Scratch::new();
        let file = dir.0.join("machines.json");
        std::fs::write(&file, "broken").unwrap();
        let mut role = Role::load(&dir.0);
        assert!(role.resolve_or_cancel("a").is_err());
        assert!(role.apply_first_host("a", vec![]).is_err());
        std::fs::remove_file(&file).unwrap();
        let mut role = Role::load(&dir.0);
        std::fs::create_dir(&file).unwrap();
        assert!(role.resolve_or_cancel("a").is_err());
        assert!(role.apply_first_host("a", vec![]).is_err());
    }
}
