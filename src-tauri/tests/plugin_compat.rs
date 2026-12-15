// SPDX-License-Identifier: GPL-3.0-or-later
//! Regression checks for community plugins which query the host at startup.

#[test]
fn hider_bridge_only_applies_while_its_stylesheet_is_mounted() {
    let css = include_str!("../../ui/plugins/plugins.css");
    let live = r#"html:has(head style[data-plugin="obsidian-hider"])"#;
    for flag in [
        "tabs",
        "sidebar-buttons",
        "file-nav-header",
        "vault",
        "status",
        "instructions",
        "search-counts",
        "meta",
        "scroll",
    ] {
        let target = format!("body.hider-{flag} ");
        let rules: Vec<_> = css
            .split('}')
            .filter(|rule| rule.contains(&target))
            .collect();
        assert!(!rules.is_empty(), "missing {target}");
        assert!(
            rules.iter().all(|rule| rule.contains(live)),
            "stale {target} survives unload"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn enabled_is_not_the_same_as_loaded_during_startup() {
    use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
    let c = javascriptcore::Context::new();
    let eval = |s: &str| {
        let v = c.evaluate(s);
        if let Some(e) = c.exception() {
            panic!("plugin manager: {}", e.to_str());
        }
        v.map(|x| x.to_str().to_string()).unwrap_or_default()
    };
    eval("var window = {};");
    eval(include_str!("../../ui/plugins/api-core.js"));
    eval(
        r#"
        var K = {host:{status:new Map([['failed',{state:'failed'}]])}, registry:new Map([['first',{}]]),
            st:{trusted:true, layoutReady:false, enabledIds:['first','later','failed','unapproved','missing'],
                manifests:{first:{},later:{},failed:{},unapproved:{}}, pins:{first:'ok',later:'ok',failed:'ok',unapproved:'new'}}};
        window.__osApiParts['core:commands'](K);
        function enabled() { return Array.from(K.plugins.enabledPlugins).join(','); }
    "#,
    );
    assert_eq!(eval("enabled()"), "first,later");
    assert_eq!(eval("K.plugins.getPlugin('later') === null"), "true");
    assert_eq!(eval("K.st.trusted=false; enabled()"), "first");
    assert_eq!(
        eval("K.st.trusted=true; K.st.layoutReady=true; enabled()"),
        "first"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn explorer_sort_respects_plugin_order_and_restores_native_order() {
    use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
    let src = include_str!("../../ui/main.js");
    let view =
        &src[src.find("class ExplorerView {").unwrap()..src.find("let explorerLeaf;").unwrap()];
    let c = javascriptcore::Context::new();
    let code = format!(
        "{view}\n{}",
        r#"
        const PLG = {app:{vault:{root:{path:'/'}}}};
        const view = Object.create(ExplorerView.prototype);
        const rows = [], parent = {
          get firstElementChild(){return rows[0]},
          insertBefore(el, next){rows.splice(rows.indexOf(el),1); rows.splice(rows.indexOf(next),0,el)}
        };
        for (const path of ['A','B','C']) rows.push({path,parentNode:parent,
          get nextElementSibling(){return rows[rows.indexOf(this)+1]}});
        view.byFolder = new Map([['/',rows.map(el=>({el}))]]);
        const order = () => rows.map(row=>row.path).join('');
        view.getSortedFolderItems = folder => ExplorerView.prototype.getSortedFolderItems.call(view,folder).slice().reverse();
        view.sort(); const pinned = order(); delete view.getSortedFolderItems; view.sort();
        pinned + '/' + order();
    "#
    );
    let v = c.evaluate(&code);
    if let Some(e) = c.exception() {
        panic!("explorer: {}", e.to_str());
    }
    assert_eq!(v.unwrap().to_str().to_string(), "CBA/ABC");
}

#[cfg(target_os = "linux")]
#[test]
fn plugins_can_walk_to_the_vault_root() {
    use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
    let c = javascriptcore::Context::new();
    c.evaluate("var window = {}, K = {Events: class {}, host: {}, exportClasses: {}}; class TextEncoder {} class TextDecoder {} class URL {} class URLSearchParams {}");
    c.evaluate(include_str!("../../ui/plugins/api-vault.js"));
    let v = c.evaluate(r#"
        window.__osApiParts['vault:model'](K);
        const vault = K.vault;
        vault.root === vault.getRoot() && vault.getDirectParent({ parent: vault.root }) === vault.root
          && vault.getDirectParent(vault.root) === null;
    "#);
    if let Some(e) = c.exception() {
        panic!("vault: {}", e.to_str());
    }
    assert_eq!(v.unwrap().to_str().to_string(), "true");
}
