// SPDX-License-Identifier: GPL-3.0-or-later
/* goal excal-core: the Excalidraw core plugin's "Allow network access" grant.
   The grant lives APP-SIDE only (~/.opensidian.json "excalidrawNet"), keyed by the canonical vault
   path and bound to the directory's identity (plugins::dir_identity, as the trust entry is): a vault
   file can never carry it (a cloned or downloaded vault with .obsidian/excalidraw-core.json
   {"allowNetwork":true} grants nothing; that file is not read at all), and a vault re-created at the
   same path (new identity) is offline again. Written ONLY by main.rs excal_net_set: ON after the
   native consent (consent::Kind::ExcalNet, default Keep offline), OFF without asking. */
use crate::cfgstore::Op;
use crate::plugins::TrustKey;
use serde_json::{json, Value};

pub const KEY: &str = "excalidrawNet";

/// the vault's grant: a record {"id": <identity>} whose identity matches the directory now.
/// No identity (a filesystem without one) = never granted: there is nothing to bind it to.
pub fn granted(cfg: &Value, key: &TrustKey) -> bool {
    match (&key.id, cfg[KEY][&key.path]["id"].as_str()) {
        (Some(id), Some(rec)) => id == rec,
        _ => false,
    }
}

/// the one write: on = the record for this identity; off = null (the key stays, nothing grants)
pub fn op(key: &TrustKey, on: bool) -> Result<Op, String> {
    if !on {
        return Ok(Op::SetIn(KEY.into(), key.path.clone(), Value::Null));
    }
    let id = key.id.clone().ok_or("this vault folder has no identity: network access cannot be bound to it")?;
    Ok(Op::SetIn(KEY.into(), key.path.clone(), json!({ "id": id })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cfgstore::apply;

    fn k(id: Option<&str>) -> TrustKey {
        TrustKey { path: "/v/a".into(), id: id.map(String::from) }
    }

    #[test]
    fn excalnet_off_by_default_and_bound_to_identity() {
        let mut cfg = json!({});
        assert!(!granted(&cfg, &k(Some("1:2"))), "no record = offline");
        apply(&mut cfg, &[op(&k(Some("1:2")), true).unwrap()]);
        assert!(granted(&cfg, &k(Some("1:2"))));
        assert!(!granted(&cfg, &k(Some("9:9"))), "same path, another directory = offline");
        assert!(!granted(&cfg, &k(None)), "no identity now = offline");
        assert!(!granted(&cfg, &TrustKey { path: "/v/b".into(), id: Some("1:2".into()) }), "another vault = offline");
        apply(&mut cfg, &[op(&k(Some("1:2")), false).unwrap()]);
        assert!(!granted(&cfg, &k(Some("1:2"))), "off clears it");
    }

    #[test]
    fn excalnet_refuses_shapes_that_are_not_ours() {
        let id = Some("1:2");
        for bad in [json!({"excalidrawNet": {"/v/a": true}}), json!({"excalidrawNet": {"/v/a": {"id": 12}}}),
                    json!({"excalidrawNet": {"/v/a": "1:2"}}), json!({"excalidrawNet": true}), json!({"allowNetwork": true})] {
            assert!(!granted(&bad, &k(id)), "{bad}");
        }
        assert!(op(&k(None), true).is_err(), "no identity: ON is refused");
        assert!(op(&k(None), false).is_ok(), "OFF always works");
    }
}

#[cfg(test)]
mod question_tests {
    #[test]
    fn excalnet_question_names_what_it_enables_and_quotes_the_vault() {
        let t = crate::consent::excal_net_text("/v/\"x\"\n");
        assert!(t.contains("https://libraries.excalidraw.com"), "{t}");
        assert!(t.contains("system browser"), "{t}");
        assert!(t.contains(r#""/v/\"x\"\n""#), "the vault path is Debug-quoted: {t}");
        assert_eq!(crate::consent::EXCAL_NET_TITLE, "opensidian: allow Excalidraw network access?");
    }
}
