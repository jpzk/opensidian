// SPDX-License-Identifier: GPL-3.0-or-later
/* filterui tests against stock's captures: run10-ui.json (operator menus per
   type, OPS-* rows, SEL-* operator changes and the expression written to
   disk), fuzz r08/p_q45 (the six negations run10 lost), run9 W17 (how every
   row of run9-filter-input.base opens in the filter editor). */

use super::*;
use crate::bases::write::{semantic, yaml_str, V};

macro_rules! fx { ($n:literal) => { include_str!(concat!("../../../tests/fixtures/bases_uiw/", $n)) }; }

fn ty(p: &str) -> PType {
    match p {
        "num" => PType::Number,
        "day" => PType::Date,
        "ts" => PType::Datetime,
        "tags" => PType::List,
        "ok" => PType::Checkbox,
        _ => PType::Text,
    }
}

fn ty_named(s: &str) -> PType {
    match s {
        "text" => PType::Text, "number" => PType::Number, "date" => PType::Date, "datetime" => PType::Datetime,
        "list" => PType::List, "checkbox" => PType::Checkbox, "file" => PType::File,
        o => panic!("type {o}"),
    }
}

fn json(s: &str) -> serde_json::Value { serde_json::from_str(s).expect("fixture json") }

/// the single `filters.and` item of a run10 / q45 document, and its line
fn first_filter(doc: &str) -> (String, String) {
    let v = semantic(doc).expect("doc parses");
    let e = v.get("filters").and_then(|f| f.get("and")).and_then(|a| if let V::Seq(s) = a { s.first().cloned() } else { None });
    let Some(V::Str(e)) = e else { panic!("no filters.and[0] in {doc}") };
    (e, doc.split('\n').nth(2).unwrap().to_string())
}

fn row(i: Item) -> Row { if let Item::Row(r) = i { r } else { panic!("not a row: {i:?}") } }

/// BASES-UI-39 (= BASES-FMT-44): the operator list of every property type matches stock run10-ui.json
#[test]
fn bases_filterui_menus() {
    let ui = json(fx!("run10-ui.json"));
    let mut n = 0;
    for (name, list) in ui["ops"].as_object().unwrap() {
        let want: Vec<&str> = list.as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
        let got: Vec<&str> = ops(ty_named(name)).iter().map(|o| o.label()).collect();
        assert_eq!(got, want, "menu of {name}");
        for o in ops(ty_named(name)) {
            assert_eq!(Op::from_label(ty_named(name), o.label()), Some(*o));
            assert_eq!(Op::from_key(ty_named(name), o.key()), Some(*o));
        }
        n += 1;
    }
    assert_eq!(n, 7);
    assert_eq!([TEXT.len(), NUMBER.len(), DATE.len(), LIST.len(), CHECKBOX.len(), FILE.len()], [14, 8, 8, 10, 2, 8]);
    // OPS-*: the before row opens with stock's operator, a datetime row has none
    let mut n = 0;
    for s in ui["steps"].as_array().unwrap().iter().filter(|s| s["name"].as_str().unwrap().starts_with("OPS-")) {
        let (e, _) = first_filter(s["before"].as_str().unwrap());
        let prop = s["prop"].as_str().unwrap();
        let op0 = s["op0"].as_str().unwrap();
        let want: Vec<&str> = s["ops"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
        match row_of(&e, &ty) {
            Item::Row(r) => {
                assert_eq!((r.prop.as_str(), r.op.label()), (prop, op0), "{e}");
                let t = builtin_type(prop).unwrap_or_else(|| ty(prop));
                assert_eq!(ops(t).iter().map(|o| o.label()).collect::<Vec<_>>(), want);
            }
            Item::Raw { prop: p, .. } => assert_eq!((p.as_deref(), op0, want.len()), (Some(prop), "", 0), "{e}"),
            o => panic!("{o:?}"),
        }
        n += 1;
    }
    assert_eq!(n, 7);
}

#[test]
fn bases_filterui_operator_writes() {
    // every operator of every type: the row read from `before`, switched to
    // the operator, writes exactly stock's item line (FMT-45 incl. quoting)
    let ui = json(fx!("run10-ui.json"));
    let q45 = json(fx!("q45-r08-steps.json"));
    let mut cases: Vec<(String, String, String, String, bool)> = Vec::new(); // (ty, op, before, disk, written)
    for s in ui["steps"].as_array().unwrap() {
        let name = s["name"].as_str().unwrap();
        let Some(rest) = name.strip_prefix("SEL-") else { continue };
        if s["row"] == "gone" { continue; } // capture lost the row: covered by q45 below
        let (t, op) = rest.split_once('-').unwrap();
        cases.push((t.into(), op.into(), s["before"].as_str().unwrap().into(), s["disk"].as_str().unwrap().into(), !s["same"].as_bool().unwrap()));
    }
    for s in q45["steps"].as_array().unwrap() {
        cases.push((s["ty"].as_str().unwrap().into(), s["op"].as_str().unwrap().into(), s["before"].as_str().unwrap().into(), s["disk"].as_str().unwrap().into(), !s["same"].as_bool().unwrap()));
    }
    let mut seen = std::collections::BTreeSet::new();
    for (t, op, before, disk, written) in &cases {
        let t = ty_named(t);
        let (e0, _) = first_filter(before);
        let r0 = row(row_of(&e0, &ty));
        assert_eq!(builtin_type(&r0.prop).unwrap_or_else(|| ty(&r0.prop)), t);
        let op = Op::from_label(t, op).unwrap_or_else(|| panic!("{op} not in {t:?}"));
        let r = r0.with_op(op);
        let e = expr_of(&r).unwrap();
        let (e1, line) = first_filter(disk);
        assert_eq!(e, e1, "{t:?} {}", op.label());
        if *written {
            assert_eq!(format!("    - {}", yaml_str(&e)), line, "{t:?} {}: item quoting", op.label());
        }
        // the written expression reopens as the same row
        assert!(matches!(row_of(&e, &ty), Item::Row(ref x) if x.same(&r)), "{e}");
        seen.insert((format!("{t:?}"), op.key()));
    }
    assert_eq!(seen.len(), 14 + 8 + 8 + 10 + 2 + 8, "every operator of every type pinned: {seen:?}");
}

/// BASES-FMT-42: the view filter of run9-filter-input.base and the stock editor's rows (conjunction
/// labels, expression → property/operator rows, unmappable → raw formula rows)
#[test]
fn bases_filterui_w17_rows() {
    let doc = semantic(fx!("run9-filter-input.base")).unwrap();
    let V::Seq(views) = doc.get("views").unwrap() else { panic!() };
    let vf = views[0].get("filters").unwrap();
    let ui = json(fx!("run9-ui.json"));
    let st = ui["steps"].as_array().unwrap().iter().find(|s| s["name"] == "W17-filter-ui").unwrap();
    let rows: Vec<&str> = st["rows"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).filter(|x| !x.is_empty()).collect();
    let groups: Vec<&str> = st["groups"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
    assert_eq!(groups, ["and", "or", "and", "not"]);

    let disp = |p: &str| match p { "file.name" => "file name".to_string(), "file.ext" => "file extension".to_string(), p => p.to_string() };
    let check = |conj: &str, it: &Item, stock: &str| match it {
        Item::Row(r) => {
            let want = format!("{conj} {} {}", disp(&r.prop), r.op.label());
            assert!(stock == want || stock.starts_with(&format!("{want} ")), "{stock:?} vs {want:?}");
        }
        Item::Raw { expr, .. } => assert_eq!(stock, format!("{conj} {expr}")),
        o => panic!("{o:?}"),
    };
    let g = from_v(doc.get("filters"), &ty);
    assert_eq!((g.root.conj, g.root.items.len(), g.bare), (Conj::And, 1, false));
    check("where", &g.root.items[0], rows[0]);

    let f = from_v(Some(vf), &ty);
    assert_eq!((f.root.conj, f.root.items.len()), (Conj::Or, 29));
    for (i, it) in f.root.items[..28].iter().enumerate() {
        check(if i == 0 { "where" } else { "or" }, it, rows[1 + i]);
    }
    let raws: Vec<&str> = f.root.items.iter().filter_map(|i| if let Item::Raw { expr, .. } = i { Some(expr.as_str()) } else { None }).collect();
    assert_eq!(raws, ["day > date(\"2024-06-01\")", "day == date(\"2024-01-31\")", "lst.contains(1)", "num + 1 > 2"]);
    // values the stock rows carry
    assert_eq!(row(f.root.items[0].clone()).value, Value::Num(5.0));
    assert_eq!(row(f.root.items[6].clone()).value, Value::Str("x".into()));
    assert_eq!(row(f.root.items[15].clone()).value, Value::Bool(false));
    assert_eq!((row(f.root.items[17].clone()).op, row(f.root.items[17].clone()).value), (Op::Before, Value::Str("2024-06-01".into())));
    // nested group: and [num > 1, not [ok]] — `ok` alone is a formula row
    let Item::Group(n) = &f.root.items[28] else { panic!() };
    assert_eq!(n.conj, Conj::And);
    check("where", &n.items[0], "where num >");
    let Item::Group(nn) = &n.items[1] else { panic!() };
    assert_eq!(nn.conj, Conj::Not);
    check("where", &nn.items[0], rows[rows.len() - 1]);

    // unchanged: written back as read; regenerated (src dropped): stock's after-state
    assert_eq!(to_v(&f, &ty).unwrap().as_ref(), Some(vf));
    fn strip(g: &mut Group) {
        for i in &mut g.items {
            match i { Item::Row(r) => r.src = None, Item::Group(g) => strip(g), _ => {} }
        }
    }
    let mut f2 = f.clone();
    strip(&mut f2.root);
    let after = semantic(fx!("run9-W17-filter-ui.base")).unwrap();
    let V::Seq(av) = after.get("views").unwrap() else { panic!() };
    assert_eq!(to_v(&f2, &ty).unwrap().as_ref(), av[0].get("filters"));
}

#[test]
fn bases_filterui_quoting_fmt45() {
    assert_eq!(yaml_str("!str.isEmpty()"), "\"!str.isEmpty()\"");
    assert_eq!(yaml_str("!str.contains(\"o\")"), "'!str.contains(\"o\")'");
    assert_eq!(yaml_str("str.contains(\"o\")"), "str.contains(\"o\")");
    assert_eq!(yaml_str("day < \"2024-06-01\""), "day < \"2024-06-01\"");
    assert_eq!(yaml_str("num > 5"), "num > 5");
}

#[test]
fn bases_filterui_shapes() {
    let raw = |e: &str| matches!(row_of(e, &ty), Item::Raw { prop: None, .. });
    for e in ["num + 1 > 2", "str ==", "this.x == 1", "num > \"5\"", "str > \"a\"", "str.contains(1)", "!(str == \"x\")", "ok", "file == \"x\"", "str.lower() == \"a\"", "ok == 1", "str.contains(\"a\", \"b\")", "num.isEmpty(1)"] {
        assert!(raw(e), "{e} → {:?}", row_of(e, &ty));
    }
    assert_eq!(row_of("ts < \"2024-06-01\"", &ty), Item::Raw { expr: "ts < \"2024-06-01\"".into(), prop: Some("ts".into()) });
    assert_eq!(row_of("file.mtime > \"2024\"", &ty), Item::Raw { expr: "file.mtime > \"2024\"".into(), prop: Some("file.mtime".into()) });
    // property ids and their written left-hand sides
    let r = row(row_of("note[\"my prop\"] == \"a\"", &ty));
    assert_eq!((r.prop.as_str(), expr_of(&Row { src: None, ..r.clone() }).unwrap()), ("note.my prop", "note[\"my prop\"] == \"a\"".into()));
    assert_eq!(row(row_of("note.str == \"a\"", &ty)).prop, "str");
    assert_eq!(expr_of(&Row::new("note.file", Op::Is, Value::Str("x".into()))).unwrap(), "note.file == \"x\"");
    assert_eq!(row(row_of("formula.f.contains(\"a\")", &ty)).prop, "formula.f");
    assert_eq!(row(row_of("(num >= -2)", &ty)).value, Value::Num(-2.0));
    assert_eq!(expr_of(&Row::new("num", Op::Ge, Value::Num(-2.0))).unwrap(), "num >= -2");
    assert_eq!(expr_of(&Row::new("num", Op::Lt, Value::Num(1.5))).unwrap(), "num < 1.5");
    assert!(matches!(expr_of(&Row::new("num", Op::Lt, Value::Num(1e21))), Err(RowError::Invalid(_))));
    // BASES-SEM-32 (write side): a typed value with `"` and `\` is escaped in the written expression
    assert_eq!(expr_of(&Row::new("str", Op::Is, Value::Str("a\"b\\".into()))).unwrap(), "str == \"a\\\"b\\\\\"");
    // lists of values
    let r = row(row_of("tags.containsAny(\"a\", \"b\")", &ty));
    assert_eq!(r.value, Value::Strs(vec!["a".into(), "b".into()]));
    assert_eq!(expr_of(&r).unwrap(), "tags.containsAny(\"a\", \"b\")");
    assert_eq!(expr_of(&r.with_op(Op::Contains)).unwrap(), "tags.contains(\"a\")");
    assert_eq!(expr_of(&r.with_op(Op::IsNotEmpty)).unwrap(), "!tags.isEmpty()");
    let r = row(row_of("tags == [\"a\", \"b\"]", &ty));
    assert_eq!((r.op, expr_of(&r.with_op(Op::IsNotExactly)).unwrap()), (Op::IsExactly, "tags != [\"a\", \"b\"]".into()));
    // value-less rows that need one are not persisted; unary ones are
    assert_eq!(expr_of(&Row::new("str", Op::Contains, Value::None)), Err(RowError::Incomplete));
    assert_eq!(expr_of(&Row::new("", Op::IsEmpty, Value::None)), Err(RowError::Incomplete));
    assert_eq!(expr_of(&Row::new("str", Op::IsEmpty, Value::Str("x".into()))).unwrap(), "str.isEmpty()");
}

#[test]
fn bases_filterui_tree() {
    // empty rows / groups are not persisted (FMT-46, UI-41); an empty root removes `filters`
    let f = Filters { root: Group { conj: Conj::And, items: vec![
        Item::Row(Row::new("", Op::Is, Value::None)),
        Item::Group(Group { conj: Conj::Or, items: vec![] }),
        Item::Raw { expr: "  ".into(), prop: None },
    ] }, bare: false };
    assert_eq!(to_v(&f, &ty), Ok(None));
    assert_eq!(to_v(&from_v(None, &ty), &ty), Ok(None));
    // add a row to an empty filter
    let mut f = from_v(None, &ty);
    f.root.items.push(Item::Row(Row::new("file", Op::InFolder, Value::Str("Fx".into()))));
    assert_eq!(to_v(&f, &ty), Ok(Some(V::Map(vec![("and".into(), V::Seq(vec![V::s("file.inFolder(\"Fx\")")]))]))));
    // a bare string filter stays a string while it is one row
    let v = V::s("num > 5");
    let mut f = from_v(Some(&v), &ty);
    assert!(f.bare);
    assert_eq!(to_v(&f, &ty), Ok(Some(v.clone())));
    if let Item::Row(r) = &mut f.root.items[0] { *r = r.with_op(Op::Le); }
    assert_eq!(to_v(&f, &ty), Ok(Some(V::s("num <= 5"))));
    f.root.items.push(Item::Raw { expr: "ok".into(), prop: None });
    assert_eq!(to_v(&f, &ty), Ok(Some(V::Map(vec![("and".into(), V::Seq(vec![V::s("num <= 5"), V::s("ok")]))]))));
    // opaque YAML is carried through untouched
    let v = V::Map(vec![("or".into(), V::Seq(vec![V::Num(1.0), V::Map(vec![("x".into(), V::Null)]), V::s("str.isEmpty()")]))]);
    let f = from_v(Some(&v), &ty);
    assert!(matches!(f.root.items[0], Item::Opaque(_)) && matches!(f.root.items[1], Item::Opaque(_)));
    assert_eq!(to_v(&f, &ty), Ok(Some(v)));
    // an unchanged row keeps its source text, an edited one is regenerated
    let v = V::Map(vec![("and".into(), V::Seq(vec![V::s("( note.str  ==  'o' )")]))]);
    let mut f = from_v(Some(&v), &ty);
    assert_eq!(to_v(&f, &ty), Ok(Some(v)));
    if let Item::Row(r) = &mut f.root.items[0] { r.value = Value::Str("p".into()); }
    assert_eq!(to_v(&f, &ty), Ok(Some(V::Map(vec![("and".into(), V::Seq(vec![V::s("str == \"p\"")]))]))));
}
