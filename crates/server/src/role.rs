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
    recovery_epoch: Option<String>,
    retained_receipts_verified: bool,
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
        let marker = read_sentinel(&sentinel).or_else(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Err(error)
            } else {
                match read_sentinel(&sentinel) {
                    Err(retry) if retry.kind() == std::io::ErrorKind::NotFound => Err(error),
                    result => result,
                }
            }
        });
        let mut preparation_failed = marker
            .as_ref()
            .is_err_and(|error| error.kind() != std::io::ErrorKind::NotFound);
        if let Ok(text) = &marker
            && serde_json::from_str::<Value>(text)
                .ok()
                .is_some_and(|value| value.is_object())
        {
            preparation_failed = resume_initialization(&file, &sentinel, text).is_err();
        }
        let marker = read_sentinel(&sentinel);
        preparation_failed |= marker
            .as_ref()
            .is_err_and(|error| error.kind() != std::io::ErrorKind::NotFound);
        let generation = marker.as_ref().ok().and_then(|text| {
            serde_json::from_str::<String>(text)
                .ok()
                .filter(|s| wire::saved_id(s))
        });
        let sentinel_absent = marker
            .as_ref()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        let mut recovery = false;
        let mut retained_receipts_verified = false;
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
                let legacy_rollback = generation.is_some()
                    && !preparation_failed
                    && wire::strict_rollback_legacy(&text)
                    && validate_legacy(&value).is_ok();
                // The previous server preserves receipts and the unknown flag,
                // but drops the recovery mode when it writes an owner update.
                // Validate the original JSON with the strict wire parser after
                // restoring only that missing field, retaining duplicate checks.
                let strict_recovered = if value.get("firstHostRecoveryMode").is_none() {
                    text.trim_end().strip_suffix('}').is_some_and(|prefix| {
                        wire::strict_recovered_role(&format!(
                            "{prefix},\"firstHostRecoveryMode\":\"epoch-v1\"}}"
                        ))
                    })
                } else {
                    wire::strict_recovered_role(&text)
                        && value.get("firstHostRecoveryMode")
                            == Some(&Value::String("epoch-v1".into()))
                };
                let recovered = marker_matches
                    && strict_recovered
                    && unknown
                    && receipts.len() <= 1024
                    && receipts
                        .keys()
                        .all(|key| wire::first_host_recovery_key_epoch(key).is_some());
                retained_receipts_verified = recovered
                    && value.get("firstHostRecoveryMode").is_none()
                    && !receipts.is_empty();
                recovery =
                    legacy_rollback || (recovered && value.get("firstHostRecoveryMode").is_some());
                Some((
                    list,
                    receipts,
                    unknown || !marker_matches || value.get("firstHostRecoveryMode").is_some(),
                ))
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
            recovery_epoch: recovery.then(|| format!("{}{}", saved::new_id(), saved::new_id())),
            retained_receipts_verified,
            publication_ambiguous: preparation_failed,
            #[cfg(test)]
            fail_after_publication: false,
        }
    }

    pub(crate) fn recovery_epoch(&self) -> Option<&str> {
        self.recovery_epoch.as_deref()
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
            let original = match std::fs::read_to_string(&self.file) {
                Ok(text) => {
                    let value: Value = serde_json::from_str(&text)
                        .map_err(|_| "machine role state is unreadable or uncertain")?;
                    validate_legacy(&value)?;
                    Some(fingerprint(&value))
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(format!("could not read machine list: {error}")),
            };
            let marker = serde_json::json!({"state":"initializing", "generation":generation, "original":original}).to_string();
            #[cfg(unix)]
            let directory = open_parent(&self.sentinel, false)
                .map_err(|error| format!("could not prepare first-host state: {error:#}"))?;
            if let Err(error) = saved::write_private(&self.sentinel, &marker) {
                self.publication_ambiguous = rename_may_be_ambiguous(&self.sentinel, &error);
                return Err(format!("could not prepare first-host state: {error:#}"));
            }
            #[cfg(unix)]
            let sync = directory
                .expect("required parent")
                .sync_all()
                .map_err(anyhow::Error::from);
            #[cfg(not(unix))]
            let sync = saved::sync_parent(&self.sentinel);
            if let Err(error) = sync {
                self.publication_ambiguous = true;
                return Err(format!("could not prepare first-host state: {error:#}"));
            }
            #[cfg(test)]
            {
                terminate_at_boundary("marker");
                if let Err(error) = fail_at_boundary("after-marker") {
                    self.publication_ambiguous = true;
                    return Err(error.to_string());
                }
            }
            if let Err(error) = resume_initialization(&self.file, &self.sentinel, &marker) {
                self.publication_ambiguous = true;
                return Err(format!("could not prepare first-host state: {error:#}"));
            }
            self.generation = Some(generation);
        }
        Ok(())
    }

    fn check_key(&self, key: &str) -> Result<(), String> {
        if self.publication_ambiguous
            || (self.receipts_unknown
                && !(self.retained_receipts_verified && self.receipts.contains_key(key))
                && !self.recovery_epoch.as_deref().is_some_and(|epoch| {
                    self.receipts.contains_key(key)
                        || wire::first_host_recovery_key_epoch(key) == Some(epoch)
                }))
        {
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
            if self.recovery_epoch.is_some() {
                object.insert(
                    "firstHostRecoveryMode".into(),
                    Value::String("epoch-v1".into()),
                );
            }
        }
        #[cfg(unix)]
        let directory = open_parent(
            &self.file,
            self.generation.is_none()
                && !self.receipts_unknown
                && self.recovery_epoch.is_none()
                && receipts.is_empty(),
        )
        .map_err(|error| format!("could not save the machine list: {error:#}"))?;
        if let Err(error) = saved::write_private(&self.file, &text.to_string()) {
            self.publication_ambiguous = rename_may_be_ambiguous(&self.file, &error);
            return Err(format!("could not save the machine list: {error:#}"));
        }
        #[cfg(unix)]
        let result = directory.map_or(Ok(()), |directory| {
            directory.sync_all().map_err(anyhow::Error::from)
        });
        #[cfg(not(unix))]
        let result = saved::sync_parent(&self.file);
        #[cfg(test)]
        let result = if self.fail_after_publication {
            Err(anyhow::anyhow!("simulated error after publication"))
        } else {
            result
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

#[cfg(test)]
thread_local! {
    static SENTINEL_READ_FAILURES: std::cell::RefCell<std::collections::VecDeque<Option<std::io::ErrorKind>>> = const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

fn read_sentinel(path: &Path) -> std::io::Result<String> {
    #[cfg(test)]
    if let Some(Some(kind)) =
        SENTINEL_READ_FAILURES.with(|failures| failures.borrow_mut().pop_front())
    {
        return Err(std::io::Error::new(kind, "simulated sentinel read failure"));
    }
    std::fs::read_to_string(path)
}

#[cfg(unix)]
fn open_parent(
    path: &Path,
    allow_permission_denied: bool,
) -> anyhow::Result<Option<std::fs::File>> {
    use anyhow::Context as _;
    match std::fs::File::open(path.parent().context("missing state directory")?) {
        Ok(directory) => Ok(Some(directory)),
        Err(error)
            if allow_permission_denied && error.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

/// Publish and synchronize each preparation boundary before advancing.
fn publish(path: &Path, text: &str) -> anyhow::Result<()> {
    #[cfg(unix)]
    let directory = open_parent(path, false)?.expect("required parent");
    saved::write_private(path, text)?;
    #[cfg(unix)]
    {
        directory.sync_all()?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        saved::sync_parent(path)
    }
}

fn fingerprint(value: &Value) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, value.to_string().as_bytes());
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn validate_legacy(value: &Value) -> Result<(), String> {
    let object = value.as_object().ok_or("invalid machine list")?;
    if wire::parse_machine_list(value).is_none()
        || object
            .get("machines")
            .is_some_and(|value| !value.is_array())
        || object
            .get("hostMoved")
            .is_some_and(|value| !value.is_null() && !value.is_string())
        || object.contains_key("firstHostGeneration")
        || object.contains_key("firstHostReceipts")
        || object.contains_key("firstHostReceiptsUnknown")
    {
        return Err("machine role state is unreadable or uncertain".into());
    }
    Ok(())
}

/// Resume only the two states bound to a new preparation: its original
/// legacy value or that value with the new empty receipt base published.
fn resume_initialization(file: &Path, sentinel: &Path, text: &str) -> anyhow::Result<()> {
    use anyhow::{Context as _, bail, ensure};
    let marker: Value = serde_json::from_str(text)?;
    let object = marker
        .as_object()
        .context("invalid initialization marker")?;
    ensure!(
        object.len() == 3 && object.get("state") == Some(&Value::String("initializing".into())),
        "invalid initialization marker"
    );
    let generation = object
        .get("generation")
        .and_then(Value::as_str)
        .filter(|s| wire::saved_id(s))
        .context("invalid generation")?;
    let original = object.get("original").context("missing original state")?;
    ensure!(
        original.is_null()
            || original.as_str().is_some_and(|s| s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())),
        "invalid original state"
    );
    let current = match std::fs::read_to_string(file) {
        Ok(text) => Some(serde_json::from_str::<Value>(&text)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let (mut legacy, already_based) = match current {
        None if original.is_null() => {
            let mut value = wire::machine_list(&MachineList::default());
            value.as_object_mut().unwrap().remove("type");
            (value, false)
        }
        None => bail!("original machine list is missing"),
        Some(mut value) => {
            let fields = value.as_object_mut().context("invalid machine list")?;
            let based = fields.contains_key("firstHostGeneration")
                || fields.contains_key("firstHostReceipts");
            if based {
                ensure!(
                    fields.remove("firstHostGeneration")
                        == Some(Value::String(generation.to_string())),
                    "generation mismatch"
                );
                ensure!(
                    fields.remove("firstHostReceipts") == Some(serde_json::json!({})),
                    "unexpected receipts"
                );
            }
            validate_legacy(&value).map_err(anyhow::Error::msg)?;
            if original.is_null() {
                let mut empty = wire::machine_list(&MachineList::default());
                empty.as_object_mut().unwrap().remove("type");
                ensure!(based && value == empty, "original state changed");
            } else {
                ensure!(
                    original.as_str() == Some(fingerprint(&value).as_str()),
                    "original state changed"
                );
            }
            (value, based)
        }
    };
    if !already_based {
        let fields = legacy.as_object_mut().context("invalid machine list")?;
        fields.insert(
            "firstHostGeneration".into(),
            Value::String(generation.to_string()),
        );
        fields.insert("firstHostReceipts".into(), serde_json::json!({}));
        #[cfg(test)]
        fail_at_boundary("before-base")?;
        publish(file, &legacy.to_string())?;
        #[cfg(test)]
        {
            terminate_at_boundary("base");
            fail_at_boundary("after-base")?;
        }
    }
    #[cfg(test)]
    fail_at_boundary("before-ready")?;
    publish(sentinel, &serde_json::to_string(generation)?)?;
    #[cfg(test)]
    {
        terminate_at_boundary("ready");
        fail_at_boundary("after-ready")?;
    }
    Ok(())
}

#[cfg(test)]
fn fail_at_boundary(boundary: &str) -> anyhow::Result<()> {
    if std::env::var("GSS_TEST_INITIALIZATION_FAILURE").as_deref() == Ok(boundary) {
        anyhow::bail!("simulated preparation failure at {boundary}");
    }
    Ok(())
}

#[cfg(test)]
fn terminate_at_boundary(boundary: &str) {
    if std::env::var("GSS_TEST_INITIALIZATION_BOUNDARY").as_deref() == Ok(boundary) {
        std::process::exit(73);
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
    fn sentinel_read_failures() {
        let dir = Scratch::new();
        let mut original = Role::load(&dir.0);
        assert_eq!(
            original
                .apply_first_host("existing", vec![serde_json::json!({"id":"existing"})])
                .unwrap(),
            FirstHostOutcome::Applied
        );
        let marker = dir.0.join("first-host-format.json");
        let data = dir.0.join("machines.json");
        let marker_before = std::fs::read(&marker).unwrap();
        let data_before = std::fs::read(&data).unwrap();

        SENTINEL_READ_FAILURES.with(|failures| {
            failures
                .borrow_mut()
                .extend([Some(std::io::ErrorKind::Other); 2])
        });
        let mut persistent = Role::load(&dir.0);
        assert_eq!(
            persistent.make_host(vec![]).unwrap_err(),
            "machine role publication is uncertain; reload required"
        );
        assert_eq!(
            persistent.resolve_or_cancel("existing").unwrap_err(),
            "machine role state is unreadable or uncertain"
        );
        assert_eq!(std::fs::read(&marker).unwrap(), marker_before);
        assert_eq!(std::fs::read(&data).unwrap(), data_before);

        SENTINEL_READ_FAILURES.with(|failures| {
            failures
                .borrow_mut()
                .push_back(Some(std::io::ErrorKind::Other))
        });
        let mut transient = Role::load(&dir.0);
        assert_eq!(
            transient.list().machines,
            vec![serde_json::json!({"id":"existing"})]
        );
        assert_eq!(
            transient.resolve_or_cancel("existing").unwrap(),
            FirstHostOutcome::Applied
        );
        transient
            .put(vec![serde_json::json!({"id":"updated"})])
            .unwrap();
        let mut reloaded = Role::load(&dir.0);
        assert_eq!(
            reloaded.list().machines,
            vec![serde_json::json!({"id":"updated"})]
        );
        assert_eq!(
            reloaded.resolve_or_cancel("existing").unwrap(),
            FirstHostOutcome::Applied
        );
        assert_eq!(std::fs::read(&marker).unwrap(), marker_before);
    }

    #[test]
    fn sentinel_error_then_missing_stays_uncertain() {
        let dir = Scratch::new();
        SENTINEL_READ_FAILURES.with(|failures| {
            failures.borrow_mut().extend([
                Some(std::io::ErrorKind::Other),
                Some(std::io::ErrorKind::NotFound),
            ])
        });
        let mut role = Role::load(&dir.0);
        assert_eq!(
            role.make_host(vec![]).unwrap_err(),
            "machine role publication is uncertain; reload required"
        );
        assert_eq!(
            role.resolve_or_cancel("attempt").unwrap_err(),
            "machine role state is unreadable or uncertain"
        );
        assert!(!dir.0.join("machines.json").exists());
        assert!(!dir.0.join("first-host-format.json").exists());
    }

    #[test]
    fn transient_sentinel_error_resumes_initialization() {
        let dir = Scratch::new();
        let marker = dir.0.join("first-host-format.json");
        std::fs::write(
            &marker,
            r#"{"state":"initializing","generation":"0123456789abcdef","original":null}"#,
        )
        .unwrap();
        SENTINEL_READ_FAILURES.with(|failures| {
            failures
                .borrow_mut()
                .push_back(Some(std::io::ErrorKind::Other))
        });
        let mut role = Role::load(&dir.0);
        assert_eq!(
            std::fs::read_to_string(&marker).unwrap(),
            "\"0123456789abcdef\""
        );
        assert_eq!(
            role.resolve_or_cancel("attempt").unwrap(),
            FirstHostOutcome::Cancelled
        );
        assert_eq!(
            Role::load(&dir.0)
                .apply_first_host("attempt", vec![])
                .unwrap(),
            FirstHostOutcome::Cancelled
        );
    }

    #[test]
    fn sentinel_final_read_failure_after_retry_stays_uncertain() {
        let dir = Scratch::new();
        let mut original = Role::load(&dir.0);
        assert_eq!(
            original
                .apply_first_host("existing", vec![serde_json::json!({"id":"existing"})])
                .unwrap(),
            FirstHostOutcome::Applied
        );
        let marker = dir.0.join("first-host-format.json");
        let data = dir.0.join("machines.json");
        let marker_before = std::fs::read(&marker).unwrap();
        let data_before = std::fs::read(&data).unwrap();
        SENTINEL_READ_FAILURES.with(|failures| {
            failures.borrow_mut().extend([
                Some(std::io::ErrorKind::Other),
                None,
                Some(std::io::ErrorKind::Other),
            ])
        });
        let mut role = Role::load(&dir.0);
        assert_eq!(
            role.make_host(vec![]).unwrap_err(),
            "machine role publication is uncertain; reload required"
        );
        assert_eq!(
            role.resolve_or_cancel("existing").unwrap_err(),
            "machine role state is unreadable or uncertain"
        );
        assert_eq!(std::fs::read(&marker).unwrap(), marker_before);
        assert_eq!(std::fs::read(&data).unwrap(), data_before);
    }

    #[test]
    fn preparation_failures_cannot_confirm_and_resume_after_restart() {
        const STATE: &str = "GSS_TEST_INITIALIZATION_FAILURE_STATE";
        if let Some(path) = std::env::var_os(STATE) {
            let mut role = Role::load(Path::new(&path));
            assert!(role.resolve_or_cancel("attempt").is_err());
            assert!(role.apply_first_host("attempt", vec![]).is_err());
            assert!(role.make_host(vec![]).is_err());
            return;
        }
        for boundary in [
            "after-marker",
            "before-base",
            "after-base",
            "before-ready",
            "after-ready",
        ] {
            let dir = Scratch::new();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "role::tests::preparation_failures_cannot_confirm_and_resume_after_restart",
                    "--nocapture",
                ])
                .env(STATE, &dir.0)
                .env("GSS_TEST_INITIALIZATION_FAILURE", boundary)
                .status()
                .unwrap();
            assert!(status.success(), "boundary {boundary}");
            let mut role = Role::load(&dir.0);
            assert_eq!(
                role.resolve_or_cancel("attempt").unwrap(),
                FirstHostOutcome::Cancelled
            );
            assert_eq!(
                Role::load(&dir.0)
                    .apply_first_host("attempt", vec![])
                    .unwrap(),
                FirstHostOutcome::Cancelled
            );
        }
    }

    #[test]
    fn process_termination_at_initialization_boundaries_can_resume() {
        const STATE: &str = "GSS_TEST_INITIALIZATION_STATE";
        if let Some(path) = std::env::var_os(STATE) {
            let mut role = Role::load(Path::new(&path));
            let _ = role.resolve_or_cancel("attempt");
            panic!("child did not terminate at the selected boundary");
        }
        for boundary in ["marker", "base", "ready"] {
            let dir = Scratch::new();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "role::tests::process_termination_at_initialization_boundaries_can_resume",
                    "--nocapture",
                ])
                .env(STATE, &dir.0)
                .env("GSS_TEST_INITIALIZATION_BOUNDARY", boundary)
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(73), "boundary {boundary}");
            let mut role = Role::load(&dir.0);
            assert_eq!(
                role.resolve_or_cancel("attempt").unwrap(),
                FirstHostOutcome::Cancelled
            );
            assert_eq!(
                Role::load(&dir.0)
                    .apply_first_host("attempt", vec![])
                    .unwrap(),
                FirstHostOutcome::Cancelled
            );
        }
    }

    #[test]
    fn interrupted_new_initialization_can_resume() {
        let dir = Scratch::new();
        std::fs::write(
            dir.0.join("first-host-format.json"),
            r#"{"state":"initializing","generation":"0123456789abcdef","original":null}"#,
        )
        .unwrap();
        let mut role = Role::load(&dir.0);
        assert_eq!(
            std::fs::read_to_string(dir.0.join("first-host-format.json")).unwrap(),
            "\"0123456789abcdef\""
        );
        assert_eq!(
            role.resolve_or_cancel("attempt").unwrap(),
            FirstHostOutcome::Cancelled
        );
        let mut reloaded = Role::load(&dir.0);
        assert_eq!(
            reloaded.apply_first_host("attempt", vec![]).unwrap(),
            FirstHostOutcome::Cancelled
        );
    }

    #[test]
    fn initializing_legacy_role_resumes_before_and_after_base_publication() {
        for based in [false, true] {
            let dir = Scratch::new();
            let mut legacy = wire::machine_list(&MachineList {
                host: true,
                moved: None,
                machines: vec![serde_json::json!({"id":"existing"})],
            });
            legacy.as_object_mut().unwrap().remove("type");
            let marker = serde_json::json!({"state":"initializing", "generation":"0123456789abcdef", "original":fingerprint(&legacy)});
            std::fs::write(dir.0.join("first-host-format.json"), marker.to_string()).unwrap();
            if based {
                let object = legacy.as_object_mut().unwrap();
                object.insert(
                    "firstHostGeneration".into(),
                    serde_json::json!("0123456789abcdef"),
                );
                object.insert("firstHostReceipts".into(), serde_json::json!({}));
            }
            std::fs::write(dir.0.join("machines.json"), legacy.to_string()).unwrap();
            let mut role = Role::load(&dir.0);
            assert!(role.list().host);
            assert_eq!(
                role.list().machines,
                vec![serde_json::json!({"id":"existing"})]
            );
            assert_eq!(
                role.resolve_or_cancel("attempt").unwrap(),
                FirstHostOutcome::Cancelled
            );
            assert_eq!(
                Role::load(&dir.0)
                    .apply_first_host("attempt", vec![])
                    .unwrap(),
                FirstHostOutcome::Cancelled
            );
        }
    }

    #[test]
    fn unreadable_initialization_base_stays_uncertain() {
        let dir = Scratch::new();
        let marker = r#"{"state":"initializing","generation":"0123456789abcdef","original":null}"#;
        let sentinel = dir.0.join("first-host-format.json");
        std::fs::write(&sentinel, marker).unwrap();
        std::fs::create_dir(dir.0.join("machines.json")).unwrap();
        let mut role = Role::load(&dir.0);
        assert!(role.resolve_or_cancel("attempt").is_err());
        assert!(role.make_host(vec![]).is_err());
        assert_eq!(std::fs::read_to_string(sentinel).unwrap(), marker);
        assert!(dir.0.join("machines.json").is_dir());
    }

    #[test]
    fn mismatched_initializing_preserves_both_files_across_reloads() {
        let dir = Scratch::new();
        let original = serde_json::json!({
            "host": true, "hostMoved": null, "machines": [{"id": "original"}]
        });
        let changed = serde_json::json!({
            "host": true, "hostMoved": null, "machines": [{"id": "changed"}]
        });
        let marker = serde_json::json!({
            "state": "initializing", "generation": "0123456789abcdef",
            "original": fingerprint(&original)
        })
        .to_string();
        let marker_path = dir.0.join("first-host-format.json");
        let data_path = dir.0.join("machines.json");
        std::fs::write(&marker_path, &marker).unwrap();
        std::fs::write(&data_path, changed.to_string()).unwrap();
        let before = std::fs::read(&data_path).unwrap();
        for _ in 0..2 {
            let mut role = Role::load(&dir.0);
            assert_eq!(
                role.resolve_or_cancel("key").unwrap_err(),
                "machine role state is unreadable or uncertain"
            );
            assert_eq!(
                role.make_host(vec![]).unwrap_err(),
                "machine role publication is uncertain; reload required"
            );
            assert_eq!(std::fs::read(&marker_path).unwrap(), marker.as_bytes());
            assert_eq!(std::fs::read(&data_path).unwrap(), before);
        }
    }

    #[test]
    fn malformed_legacy_machine_list_is_not_rewritten() {
        let dir = Scratch::new();
        let file = dir.0.join("machines.json");
        let before = br#"{"host":true,"machines":"broken"}"#;
        std::fs::write(&file, before).unwrap();
        let mut role = Role::load(&dir.0);
        assert!(role.resolve_or_cancel("attempt").is_err());
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert!(!dir.0.join("first-host-format.json").exists());
    }

    #[test]
    fn initializing_rejects_changed_or_receipt_bearing_state() {
        for value in [
            serde_json::json!({"host":true,"machines":[]}),
            serde_json::json!({"host":false,"machines":[],"firstHostGeneration":"0123456789abcdef","firstHostReceipts":{"attempt":false}}),
        ] {
            let dir = Scratch::new();
            std::fs::write(
                dir.0.join("first-host-format.json"),
                r#"{"state":"initializing","generation":"0123456789abcdef","original":null}"#,
            )
            .unwrap();
            let file = dir.0.join("machines.json");
            std::fs::write(&file, value.to_string()).unwrap();
            let before = std::fs::read(&file).unwrap();
            let mut role = Role::load(&dir.0);
            assert!(role.resolve_or_cancel("attempt").is_err());
            assert!(role.apply_first_host("attempt", vec![]).is_err());
            assert!(role.make_host(vec![]).is_err());
            assert_eq!(std::fs::read(&file).unwrap(), before);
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
    fn missing_recovery_mode_never_enables_fresh_attempts() {
        let dir = Scratch::new();
        let mut initial = Role::load(&dir.0);
        initial.resolve_or_cancel("old").unwrap();
        let file = dir.0.join("machines.json");
        let mut value: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        value["firstHostReceipts"] = serde_json::json!({});
        value["firstHostReceiptsUnknown"] = Value::Bool(true);
        let before = value.to_string();
        std::fs::write(&file, &before).unwrap();
        let mut role = Role::load(&dir.0);
        assert!(role.recovery_epoch().is_none());
        let fresh =
            wire::first_host_recovery_key("0123456789abcdef0123456789abcdef", "0123456789abcdef")
                .unwrap();
        assert!(role.resolve_or_cancel(&fresh).is_err());
        assert!(role.apply_first_host(&fresh, vec![]).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    }

    #[test]
    fn rollback_owner_update_preserves_recovery_receipt() {
        let dir = Scratch::new();
        let mut role = Role::load(&dir.0);
        role.resolve_or_cancel("old").unwrap();
        let file = dir.0.join("machines.json");
        std::fs::write(&file, r#"{"host":false,"hostMoved":null,"machines":[]}"#).unwrap();
        let mut role = Role::load(&dir.0);
        let key = wire::first_host_recovery_key(role.recovery_epoch().unwrap(), "0123456789abcdef")
            .unwrap();
        assert_eq!(
            role.apply_first_host(&key, vec![]).unwrap(),
            FirstHostOutcome::Applied
        );
        // 80a17ec9 reloads the role and writes its known fields on owner update.
        let mut old: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("firstHostRecoveryMode");
        old["machines"] = serde_json::json!([{ "id": "updated" }]);
        std::fs::write(&file, old.to_string()).unwrap();
        let mut upgraded = Role::load(&dir.0);
        assert_eq!(
            upgraded.list().machines,
            vec![serde_json::json!({"id":"updated"})]
        );
        assert_eq!(
            upgraded.resolve_or_cancel(&key).unwrap(),
            FirstHostOutcome::Applied
        );
        let saved = std::fs::read(&file).unwrap();
        assert!(upgraded.recovery_epoch().is_none());
        let fresh =
            wire::first_host_recovery_key("0123456789abcdef0123456789abcdef", "fedcba9876543210")
                .unwrap();
        assert!(upgraded.resolve_or_cancel(&fresh).is_err());
        assert!(upgraded.apply_first_host(&fresh, vec![]).is_err());
        assert!(upgraded.resolve_or_cancel("unknown").is_err());
        assert_eq!(std::fs::read(&file).unwrap(), saved);
        for invalid in [
            old.to_string().replace(
                "\"firstHostReceiptsUnknown\":true",
                "\"firstHostReceiptsUnknown\":false",
            ),
            old.to_string().replace(
                "\"firstHostGeneration\":",
                "\"firstHostGeneration\":\"wrong\",\"firstHostGeneration\":",
            ),
            old.to_string().replace(
                &format!("\"{key}\":true"),
                &format!("\"{key}\":true,\"{key}\":true"),
            ),
        ] {
            std::fs::write(&file, &invalid).unwrap();
            let mut rejected = Role::load(&dir.0);
            assert!(rejected.resolve_or_cancel(&key).is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), invalid);
        }
    }

    #[test]
    fn rollback_new_epoch_fences_stale_attempts_and_preserves_receipts() {
        let dir = Scratch::new();
        let mut role = Role::load(&dir.0);
        role.resolve_or_cancel("old").unwrap();
        let file = dir.0.join("machines.json");
        std::fs::write(&file, r#"{"host":false,"hostMoved":null,"machines":[]}"#).unwrap();
        let before = std::fs::read(&file).unwrap();
        let mut role = Role::load(&dir.0);
        assert_eq!(std::fs::read(&file).unwrap(), before);
        let epoch = role.recovery_epoch().unwrap().to_owned();
        let key = wire::first_host_recovery_key(&epoch, "0123456789abcdef").unwrap();
        assert!(role.resolve_or_cancel("old").is_err());
        assert_eq!(
            role.resolve_or_cancel(&key).unwrap(),
            FirstHostOutcome::Cancelled
        );
        let mut restarted = Role::load(&dir.0);
        assert_ne!(restarted.recovery_epoch().unwrap(), epoch);
        assert_eq!(
            restarted.apply_first_host(&key, vec![]).unwrap(),
            FirstHostOutcome::Cancelled
        );
        let stale = wire::first_host_recovery_key(&epoch, "fedcba9876543210").unwrap();
        let saved = std::fs::read(&file).unwrap();
        assert!(restarted.resolve_or_cancel(&stale).is_err());
        assert!(restarted.apply_first_host(&stale, vec![]).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), saved);
    }

    #[test]
    fn malformed_recovered_state_rejects_old_keys_without_writing() {
        let dir = Scratch::new();
        let mut initial = Role::load(&dir.0);
        initial.resolve_or_cancel("old").unwrap();
        let file = dir.0.join("machines.json");
        let original: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        for unknown in [
            None,
            Some(Value::Bool(false)),
            Some(Value::String("true".into())),
        ] {
            let mut value = original.clone();
            value["firstHostRecoveryMode"] = Value::String("epoch-v1".into());
            if let Some(unknown) = unknown {
                value["firstHostReceiptsUnknown"] = unknown;
            }
            let before = value.to_string();
            std::fs::write(&file, &before).unwrap();
            let mut role = Role::load(&dir.0);
            assert!(role.recovery_epoch().is_none());
            assert!(role.resolve_or_cancel("old").is_err());
            assert!(role.apply_first_host("new", vec![]).is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        }
        let mut value = original;
        value["firstHostRecoveryMode"] = Value::String("epoch-v1".into());
        value["firstHostReceiptsUnknown"] = Value::Bool(true);
        let before = value.to_string();
        std::fs::write(&file, &before).unwrap();
        let mut role = Role::load(&dir.0);
        assert!(role.recovery_epoch().is_none());
        assert!(role.resolve_or_cancel("old").is_err());
        assert!(role.apply_first_host("new", vec![]).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    }

    #[test]
    fn rollback_requires_unambiguous_legacy_file_and_fresh_epoch_each_time() {
        let dir = Scratch::new();
        let mut initial = Role::load(&dir.0);
        initial.resolve_or_cancel("old").unwrap();
        let file = dir.0.join("machines.json");
        for invalid in [
            r#"{"host":false,"machines":[],"extra":true}"#,
            r#"{"host":false,"host":false,"machines":[]}"#,
            r#"{"host":false,"machines":[],"firstHostReceiptsUnknown":true}"#,
            r#"{"host":false,"machines":[],"firstHostGeneration":"wrong"}"#,
            "broken",
        ] {
            std::fs::write(&file, invalid).unwrap();
            let mut role = Role::load(&dir.0);
            assert!(role.recovery_epoch().is_none(), "{invalid}");
            assert!(role.resolve_or_cancel("old").is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), invalid);
        }
        let legacy = r#"{"host":false,"hostMoved":null,"machines":[]}"#;
        std::fs::write(&file, legacy).unwrap();
        let mut role = Role::load(&dir.0);
        let epoch = role.recovery_epoch().unwrap().to_owned();
        let key = wire::first_host_recovery_key(&epoch, "0123456789abcdef").unwrap();
        role.resolve_or_cancel(&key).unwrap();
        std::fs::write(&file, legacy).unwrap();
        let mut second = Role::load(&dir.0);
        assert_ne!(second.recovery_epoch().unwrap(), epoch);
        assert!(second.resolve_or_cancel(&key).is_err());
        assert!(second.apply_first_host(&key, vec![]).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), legacy);
        let new_epoch = second.recovery_epoch().unwrap();
        let new_key = wire::first_host_recovery_key(new_epoch, "fedcba9876543210").unwrap();
        assert_eq!(
            second.apply_first_host(&new_key, vec![]).unwrap(),
            FirstHostOutcome::Applied
        );
        assert_eq!(
            Role::load(&dir.0).resolve_or_cancel(&new_key).unwrap(),
            FirstHostOutcome::Applied
        );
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

    #[cfg(unix)]
    struct RestorePermissions(PathBuf, std::fs::Permissions);

    #[cfg(unix)]
    impl Drop for RestorePermissions {
        fn drop(&mut self) {
            std::fs::set_permissions(&self.0, self.1.clone()).unwrap();
        }
    }

    #[cfg(unix)]
    fn write_only_directory(dir: &Path) -> Option<RestorePermissions> {
        use std::os::unix::fs::PermissionsExt as _;
        let restore = RestorePermissions(
            dir.to_path_buf(),
            std::fs::metadata(dir).unwrap().permissions(),
        );
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o300)).unwrap();
        match std::fs::File::open(dir) {
            Ok(_) => {
                eprintln!(
                    "skipping write-only directory test: directory read permission is bypassed"
                );
                None
            }
            Err(error) => {
                assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
                Some(restore)
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn legacy_role_changes_in_write_only_directory() {
        let dir = Scratch::new();
        let mut role = Role::load(&dir.0);
        let Some(_restore) = write_only_directory(&dir.0) else {
            return;
        };
        let first = vec![serde_json::json!({"id":"first"})];
        role.make_host(first.clone()).unwrap();
        assert_eq!(role.list().machines, first);
        assert_eq!(Role::load(&dir.0).list().machines, first);
        let second = vec![serde_json::json!({"id":"second"})];
        role.put(second.clone()).unwrap();
        assert_eq!(role.list().machines, second);
        assert_eq!(Role::load(&dir.0).list().machines, second);
        role.step_down("other".into()).unwrap();
        assert_eq!(role.list().moved.as_deref(), Some("other"));
        assert_eq!(Role::load(&dir.0).list().moved.as_deref(), Some("other"));
    }

    #[cfg(unix)]
    #[test]
    fn recovery_parent_open_failure_preserves_state_and_allows_retry() {
        let dir = Scratch::new();
        let mut role = Role::load(&dir.0);
        assert_eq!(
            role.resolve_or_cancel("prior").unwrap(),
            FirstHostOutcome::Cancelled
        );
        let file = dir.0.join("machines.json");
        let marker = dir.0.join("first-host-format.json");
        let before = std::fs::read(&file).unwrap();
        let marker_before = std::fs::read(&marker).unwrap();
        let Some(restore) = write_only_directory(&dir.0) else {
            return;
        };
        assert!(
            role.apply_first_host("new", vec![serde_json::json!({"id":"new"})])
                .is_err()
        );
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert_eq!(std::fs::read(&marker).unwrap(), marker_before);
        assert!(!role.list().host);
        assert!(role.list().machines.is_empty());
        assert_eq!(
            role.resolve_or_cancel("prior").unwrap(),
            FirstHostOutcome::Cancelled
        );
        drop(restore);
        assert_eq!(
            role.apply_first_host("new", vec![serde_json::json!({"id":"new"})])
                .unwrap(),
            FirstHostOutcome::Applied
        );
        let mut reloaded = Role::load(&dir.0);
        assert_eq!(
            reloaded.resolve_or_cancel("prior").unwrap(),
            FirstHostOutcome::Cancelled
        );
        assert_eq!(
            reloaded.resolve_or_cancel("new").unwrap(),
            FirstHostOutcome::Applied
        );
        assert_eq!(
            reloaded.list().machines,
            vec![serde_json::json!({"id":"new"})]
        );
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
