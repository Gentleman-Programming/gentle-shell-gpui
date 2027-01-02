use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom as _, SystemRandom};
use serde_json::{Value, json};

use crate::saved::write_private;

const CODE_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_GRANTS: usize = 16;
const MAX_PENDING: usize = 8;
const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

#[derive(Clone)]
struct Grant {
    id: String,
    hash: String,
    created: u64,
}

struct Pending {
    id: String,
    code: String,
    expires: Instant,
    allowed: Option<(String, String)>,
}

struct Inner {
    grants: Vec<Grant>,
    pending: Vec<Pending>,
}

pub struct Grants {
    file: PathBuf,
    inner: Mutex<Inner>,
}

fn hash(token: &str) -> String {
    digest(&SHA256, token.as_bytes())
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn random(bytes: &mut [u8]) -> Result<(), String> {
    SystemRandom::new()
        .fill(bytes)
        .map_err(|_| "the system has no randomness".to_string())
}

fn new_code() -> Result<String, String> {
    let mut bytes = [0u8; 8];
    random(&mut bytes)?;
    let chars: String = bytes
        .iter()
        .map(|byte| ALPHABET[*byte as usize % ALPHABET.len()] as char)
        .collect();
    Ok(format!("{}-{}", &chars[..4], &chars[4..]))
}

fn normalize(code: &str) -> String {
    code.chars()
        .filter(|c| *c != '-' && !c.is_whitespace())
        .flat_map(char::to_uppercase)
        .collect()
}

impl Grants {
    pub fn load(dir: &Path) -> Self {
        let file = dir.join("phone-terminals.json");
        let saved = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .unwrap_or(Value::Null);
        let grants = saved["grants"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|grant| {
                let id = grant["id"]
                    .as_str()
                    .filter(|id| !id.is_empty() && id.len() <= 64)?;
                Some(Grant {
                    id: id.to_string(),
                    hash: grant["hash"].as_str()?.to_string(),
                    created: grant["created"].as_u64().unwrap_or(0),
                })
            })
            .collect();
        Self {
            file,
            inner: Mutex::new(Inner {
                grants,
                pending: Vec::new(),
            }),
        }
    }

    fn save(&self, grants: &[Grant]) -> Result<(), String> {
        let saved = json!({"grants": grants
            .iter()
            .map(|grant| json!({"id": grant.id, "hash": grant.hash, "created": grant.created}))
            .collect::<Vec<_>>()});
        write_private(&self.file, &saved.to_string()).map_err(|error| format!("{error:#}"))
    }

    pub fn request(&self) -> Result<Value, String> {
        let mut inner = self.inner.lock().unwrap();
        let now = Instant::now();
        inner.pending.retain(|pending| pending.expires > now);
        if inner.pending.len() >= MAX_PENDING {
            return Err("too many phones are asking; try again in a few minutes".into());
        }
        let code = new_code()?;
        let id = crate::saved::new_id();
        inner.pending.push(Pending {
            id: id.clone(),
            code: code.clone(),
            expires: now + CODE_TTL,
            allowed: None,
        });
        Ok(json!({"id": id, "code": code}))
    }

    pub fn allow(&self, code: &str) -> Result<String, String> {
        self.allow_at(code, Instant::now())
    }

    fn allow_at(&self, code: &str, now: Instant) -> Result<String, String> {
        let wanted = normalize(code);
        let mut inner = self.inner.lock().unwrap();
        inner.pending.retain(|pending| pending.expires > now);
        let at = inner
            .pending
            .iter()
            .position(|pending| normalize(&pending.code) == wanted && pending.allowed.is_none())
            .ok_or("no phone is asking with that code")?;
        if inner.grants.len() >= MAX_GRANTS {
            return Err("too many phones are allowed; revoke one first".into());
        }
        let token = crate::local::token().map_err(|error| format!("{error:#}"))?;
        let grant = crate::saved::new_id();
        let mut grants = inner.grants.clone();
        grants.push(Grant {
            id: grant.clone(),
            hash: hash(&token),
            created: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
        });
        self.save(&grants)?;
        inner.grants = grants;
        inner.pending[at].allowed = Some((token, grant.clone()));
        Ok(grant)
    }

    pub fn claim(&self, request: &str) -> Option<(String, String)> {
        let mut inner = self.inner.lock().unwrap();
        let at = inner
            .pending
            .iter()
            .position(|pending| pending.id == request && pending.allowed.is_some())?;
        inner.pending.remove(at).allowed
    }

    pub fn authorize(&self, token: &str) -> Option<String> {
        use subtle::ConstantTimeEq as _;
        let hash = hash(token);
        let inner = self.inner.lock().unwrap();
        let grant = inner
            .grants
            .iter()
            .find(|grant| bool::from(grant.hash.as_bytes().ct_eq(hash.as_bytes())))?;
        Some(grant.id.clone())
    }

    pub fn list(&self) -> Vec<Value> {
        self.inner
            .lock()
            .unwrap()
            .grants
            .iter()
            .map(|grant| json!({"id": grant.id, "created": grant.created}))
            .collect()
    }

    pub fn revoke(&self, grant: &str) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        if !inner.grants.iter().any(|saved| saved.id == grant) {
            return Err("there is no phone with that id".into());
        }
        let grants: Vec<Grant> = inner
            .grants
            .iter()
            .filter(|saved| saved.id != grant)
            .cloned()
            .collect();
        self.save(&grants)?;
        inner.grants = grants;
        inner
            .pending
            .retain(|pending| pending.allowed.as_ref().is_none_or(|(_, id)| id != grant));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gss-grants-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn pair(grants: &Grants) -> (String, String, String) {
        let asked = grants.request().unwrap();
        let id = asked["id"].as_str().unwrap().to_string();
        let grant = grants.allow(asked["code"].as_str().unwrap()).unwrap();
        let (token, claimed) = grants.claim(&id).unwrap();
        assert_eq!(claimed, grant);
        (id, grant, token)
    }

    #[test]
    fn a_grant_needs_a_pending_code_and_saves_only_its_hash() {
        let dir = scratch("hash");
        let grants = Grants::load(&dir);
        let asking = Err("no phone is asking with that code".to_string());
        assert_eq!(grants.authorize("guess"), None);
        assert_eq!(grants.allow("AAAA-AAAA"), asking);
        let asked = grants.request().unwrap();
        let (request, code) = (
            asked["id"].as_str().unwrap(),
            asked["code"].as_str().unwrap(),
        );
        assert_eq!(grants.claim(request), None);
        assert_eq!(grants.allow("ZZZZ-ZZZZ"), asking);
        let grant = grants
            .allow(&code.to_lowercase().replace('-', " "))
            .unwrap();
        assert_eq!(grants.list().len(), 1);
        let (token, claimed) = grants.claim(request).unwrap();
        assert_eq!(claimed, grant);
        assert_eq!(token.len(), 64);
        assert_eq!(grants.authorize(&token), Some(grant));
        assert_eq!(grants.authorize(&token[..63]), None);
        let saved = std::fs::read_to_string(dir.join("phone-terminals.json")).unwrap();
        assert!(!saved.contains(&token), "{saved}");
        assert!(saved.contains(&hash(&token)), "{saved}");
        assert_eq!(grants.claim(request), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn codes_expire_and_revoking_stops_only_that_token() {
        let dir = scratch("revoke");
        let grants = Grants::load(&dir);
        let asked = grants.request().unwrap();
        let code = asked["code"].as_str().unwrap();
        assert_eq!(
            grants.allow_at(code, Instant::now() + CODE_TTL + Duration::from_secs(1)),
            Err("no phone is asking with that code".into())
        );
        let (_, grant, token) = pair(&grants);
        let (_, _, other) = pair(&grants);
        grants.revoke(&grant).unwrap();
        assert_eq!(grants.authorize(&token), None);
        assert!(grants.authorize(&other).is_some());
        assert!(grants.revoke(&grant).is_err());
        let reloaded = Grants::load(&dir);
        assert_eq!(reloaded.authorize(&token), None);
        assert!(reloaded.authorize(&other).is_some());
        for _ in 0..MAX_PENDING {
            assert!(reloaded.request().is_ok());
        }
        assert!(reloaded.request().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
