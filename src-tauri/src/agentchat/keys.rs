// SPDX-License-Identifier: GPL-3.0-or-later
/*! agent-core: the API key of each Agent endpoint — in the OS keyring ONLY (design §4a).

One keyring item per endpoint through secrets::run (Secret Service / Keychain / Credential
Manager), vault attribute VAULT_ATTR = "agentchat" and key id "ep-<endpoint id>". The vault
attribute of app.secretStorage is a canonical absolute vault path, so no vault — trusted or not
— can name this namespace through secrets_op: plugins never read an Agent key.

The key is read only by the request builder in Rust (the Authorization header) and never
returned to a page, logged, written to ~/.opensidian.json, the vault or a session file; the
page learns `keySet` (ids()) and nothing else. `Key` has a redacted Debug.
*/
use crate::secrets;

/// the keyring namespace of the Agent's keys (not a path: no vault can name it)
pub const VAULT_ATTR: &str = "agentchat";
/// longest key accepted (real keys are ~50-200 bytes)
pub const KEY_MAX: usize = 4096;

/// an API key: never printed
#[derive(Clone, PartialEq, Eq)]
pub struct Key(String);

impl Key {
    pub fn expose(&self) -> &str {
        &self.0
    }
    #[cfg(test)]
    pub fn for_test(s: &str) -> Key {
        Key(s.to_string())
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// the keyring id of an endpoint's key
pub fn key_id(endpoint: &str) -> String {
    format!("ep-{endpoint}")
}

/// a key as the user pasted it, trimmed; refused when it could break the header it goes into
/// (CR / LF / any control character: header injection) or is empty / huge. The error never
/// quotes the value.
pub fn check(raw: &str) -> Result<Key, String> {
    let k = raw.trim();
    if k.is_empty() {
        return Err("agent: the API key is empty".into());
    }
    if k.len() > KEY_MAX {
        return Err(format!("agent: the API key is longer than {KEY_MAX} bytes"));
    }
    if k.chars().any(|c| c.is_control() || !c.is_ascii()) {
        return Err("agent: the API key may only hold printable ASCII characters".into());
    }
    Ok(Key(k.to_string()))
}

/// where keys live: the OS keyring in the app, a map in tests
pub trait Store: Send + Sync {
    fn set(&self, id: &str, k: &Key) -> Result<(), String>;
    fn delete(&self, id: &str) -> Result<(), String>;
    fn get(&self, id: &str) -> Result<Option<Key>, String>;
    fn ids(&self) -> Result<Vec<String>, String>;
}

/// the OS keyring (secrets::run, session bus / Keychain / Credential Manager)
pub struct Os;

impl Store for Os {
    fn set(&self, id: &str, k: &Key) -> Result<(), String> {
        secrets::run(None, VAULT_ATTR, secrets::Op::Set(id, k.expose())).map(|_| ())
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        secrets::run(None, VAULT_ATTR, secrets::Op::Delete(id)).map(|_| ())
    }
    fn get(&self, id: &str) -> Result<Option<Key>, String> {
        let all = secrets::run(None, VAULT_ATTR, secrets::Op::Load)?;
        Ok(all["secrets"][id].as_str().map(|s| Key(s.to_string())))
    }
    fn ids(&self) -> Result<Vec<String>, String> {
        let r = secrets::run(None, VAULT_ATTR, secrets::Op::Ids)?;
        Ok(r["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default())
    }
}

/// store the key of `endpoint` (validated first: nothing reaches the keyring otherwise)
pub fn set(st: &dyn Store, endpoint: &str, raw: &str) -> Result<(), String> {
    let id = key_id(endpoint);
    if !secrets::valid_id(&id) {
        return Err(format!("agent: bad endpoint id {endpoint:?}"));
    }
    st.set(&id, &check(raw)?)
}

pub fn clear(st: &dyn Store, endpoint: &str) -> Result<(), String> {
    st.delete(&key_id(endpoint))
}

pub fn get(st: &dyn Store, endpoint: &str) -> Result<Option<Key>, String> {
    st.get(&key_id(endpoint))
}

/// the endpoints that have a key (from the id list: no value is read for this)
pub fn keyed(st: &dyn Store) -> Vec<String> {
    match st.ids() {
        Ok(ids) => ids.into_iter().filter_map(|i| i.strip_prefix("ep-").map(str::to_string)).collect(),
        Err(e) => {
            eprintln!("[agentchat] keyring: {e}");
            Vec::new()
        }
    }
}

#[cfg(test)]
pub mod test_store {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct Mem(pub Mutex<BTreeMap<String, String>>);

    impl Store for Mem {
        fn set(&self, id: &str, k: &Key) -> Result<(), String> {
            self.0.lock().unwrap().insert(id.into(), k.expose().into());
            Ok(())
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            self.0.lock().unwrap().remove(id);
            Ok(())
        }
        fn get(&self, id: &str) -> Result<Option<Key>, String> {
            Ok(self.0.lock().unwrap().get(id).map(|s| Key(s.clone())))
        }
        fn ids(&self) -> Result<Vec<String>, String> {
            Ok(self.0.lock().unwrap().keys().cloned().collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_store::Mem;
    use super::*;

    #[test]
    fn a_key_that_could_break_its_header_is_refused_without_echo() {
        for bad in ["", "   ", "sk-a\r\nX-Evil: 1", "sk-\u{0}", "sk-é"] {
            let e = check(bad).unwrap_err();
            assert!(!e.contains("sk-"), "the error must not quote the key: {e}");
        }
        assert_eq!(check("  sk-test-123  ").unwrap().expose(), "sk-test-123");
        assert!(check(&"a".repeat(KEY_MAX + 1)).is_err());
    }

    #[test]
    fn a_key_never_prints() {
        let k = check("sk-test-secret").unwrap();
        assert_eq!(format!("{k:?}"), "<redacted>");
        assert!(!format!("{:?}", Some(k)).contains("secret"));
    }

    #[test]
    fn keys_are_per_endpoint_and_listed_by_id_only() {
        let st = Mem::default();
        set(&st, "e1", "sk-one").unwrap();
        set(&st, "e2", "sk-two").unwrap();
        assert_eq!(keyed(&st), ["e1", "e2"]);
        assert_eq!(get(&st, "e2").unwrap().unwrap().expose(), "sk-two");
        clear(&st, "e1").unwrap();
        assert_eq!(keyed(&st), ["e2"]);
        assert!(get(&st, "e1").unwrap().is_none());
        assert!(set(&st, "E/1", "sk-x").is_err(), "an id the keyring cannot carry");
    }

    #[test]
    fn the_namespace_is_no_vault_path() {
        // secrets_op passes a canonical absolute vault path; ours is a bare word
        assert!(!VAULT_ATTR.contains('/') && !VAULT_ATTR.contains('\\') && !VAULT_ATTR.contains(':'));
    }
}
