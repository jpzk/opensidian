// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* Bases P2 (SPEC §3 D-1): the per-vault grant "Bases: allow remote content", modelled 1:1 on the
   Excalidraw network grant (excalnet.rs). The grant lives APP-SIDE only (~/.opensidian.json
   "basesNet"), keyed by the canonical vault path and bound to the directory's identity
   (plugins::dir_identity): a vault file can never carry it, and a vault re-created at the same path
   (new identity) is blocked again. Written ONLY by main.rs bases_net_set: ON after the native
   consent (consent::Kind::BasesNet, default Keep blocked), OFF without asking.

   A remote load in Bases needs BOTH the grant AND Settings › Security "Load external resources"
   (security::effective — which offline mode and lockdown already force off). Without both, no
   Bases render model carries a remote source: only the placeholder (basescmd::cell_json). */
use crate::cfgstore::Op;
use crate::plugins::TrustKey;
use serde_json::{json, Value};

pub const KEY: &str = "basesNet";

/// the vault's grant: a record {"id": <identity>} whose identity matches the directory now.
/// No identity (a filesystem without one) = never granted: there is nothing to bind it to.
pub fn granted(cfg: &Value, key: &TrustKey) -> bool {
    match (&key.id, cfg[KEY][&key.path]["id"].as_str()) {
        (Some(id), Some(rec)) => id == rec,
        _ => false,
    }
}

/// may a Bases view of this vault load a remote image now? grant AND remote media (the latter is
/// off by default and forced off by offline mode and lockdown in security::effective)
pub fn allowed(cfg: &Value, key: &TrustKey) -> bool {
    granted(cfg, key) && crate::security::effective(cfg).sec.remote_media
}

/// the one write: on = the record for this identity; off = null (the key stays, nothing grants)
pub fn op(key: &TrustKey, on: bool) -> Result<Op, String> {
    if !on {
        return Ok(Op::SetIn(KEY.into(), key.path.clone(), Value::Null));
    }
    let id = key.id.clone().ok_or("this vault folder has no identity: remote content cannot be bound to it")?;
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
    fn basesnet_off_by_default_and_bound_to_identity() {
        let mut cfg = json!({});
        assert!(!granted(&cfg, &k(Some("1:2"))), "no record = blocked");
        apply(&mut cfg, &[op(&k(Some("1:2")), true).unwrap()]);
        assert!(granted(&cfg, &k(Some("1:2"))));
        assert!(!granted(&cfg, &k(Some("9:9"))), "same path, another directory = blocked");
        assert!(!granted(&cfg, &k(None)), "no identity now = blocked");
        assert!(!granted(&cfg, &TrustKey { path: "/v/b".into(), id: Some("1:2".into()) }), "another vault = blocked");
        assert!(!granted(&json!({"excalidrawNet": {"/v/a": {"id": "1:2"}}}), &k(Some("1:2"))), "the Excalidraw grant is not this one");
        apply(&mut cfg, &[op(&k(Some("1:2")), false).unwrap()]);
        assert!(!granted(&cfg, &k(Some("1:2"))), "off clears it");
        for bad in [json!({"basesNet": {"/v/a": true}}), json!({"basesNet": {"/v/a": {"id": 12}}}), json!({"basesNet": true}), json!({"allowRemote": true})] {
            assert!(!granted(&bad, &k(Some("1:2"))), "{bad}");
        }
        assert!(op(&k(None), true).is_err(), "no identity: ON is refused");
    }

    #[test]
    fn basesnet_needs_remote_media_and_is_forced_off_by_offline_and_lockdown() {
        let grant = json!({"basesNet": {"/v/a": {"id": "1:2"}}});
        assert!(!allowed(&grant, &k(Some("1:2"))), "remote media is off by default");
        let mut on = grant.clone();
        on["security"] = json!({"remoteMedia": true});
        assert!(allowed(&on, &k(Some("1:2"))), "grant + remote media");
        let mut off = on.clone();
        off["security"]["offline"] = json!(true);
        assert!(!allowed(&off, &k(Some("1:2"))), "offline mode forces it off");
        let no_grant = json!({"security": {"remoteMedia": true}});
        assert!(!allowed(&no_grant, &k(Some("1:2"))), "remote media alone is not enough");
    }

    #[test]
    fn basesnet_question_names_what_it_enables_and_quotes_the_vault() {
        let t = crate::consent::bases_net_text("/v/\"x\"\n");
        assert!(t.contains("Load external resources"), "{t}");
        assert!(t.contains("iframes"), "{t}");
        assert!(t.contains(r#""/v/\"x\"\n""#), "the vault path is Debug-quoted: {t}");
        assert_eq!(crate::consent::BASES_NET_TITLE, "opensidian: allow remote content in Bases?");
    }
}
