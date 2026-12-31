// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

/// The example of issue #781, byte for byte (hash shortened there, full here).
const TOP: &str = "---\ntype: comment\nv: 1\nnote: \"[[trips/hut]]\"\nauthor: user\nauthor-id: \"user:local\"\nstatus: open\ncreated: 2026-12-30T09:02:00\nbase: \"sha256:ab\"\nbase-range: [31, 51]\nbefore: \"The trail is closed in winter. \"\nstart: \"The hut opens in May\"\nend: \"The hut opens in May\"\nafter: \" and sleeps twelve. Bring a slee\"\nlength: 20\n---\n> The hut opens in May\n\nIs this still right for next year?\n";
const REPLY: &str = "---\ntype: comment\nv: 1\nnote: \"[[trips/hut]]\"\nreply-to: \"[[c-k7m2qx9d]]\"\nauthor: agent\nauthor-id: \"agent:opensidian\"\nmodel: \"minimax-m2\"\ncreated: 2026-12-30T09:05:00\nbase: \"sha256:ab\"\n---\nThe note gives no source for the date. Please check with the hut.\n";

fn hut_scope() -> Scope {
    Scope {
        base_range: Some((31, 51)),
        before: "The trail is closed in winter. ".into(),
        start: "The hut opens in May".into(),
        end: "The hut opens in May".into(),
        after: " and sleeps twelve. Bring a slee".into(),
        length: Some(20),
    }
}

fn parse(s: &str) -> CommentFile {
    CommentFile::parse(s.as_bytes()).unwrap_or_else(|e| panic!("{e}\n{s}"))
}

fn text(c: &CommentFile) -> String {
    String::from_utf8(c.render().unwrap()).unwrap()
}

fn top(scope: &Scope, quote: &str, body: &str) -> CommentFile {
    CommentFile::new(&NewComment {
        note: "trips/hut.md",
        reply_to: None,
        author: &Author::user(),
        created: "2026-12-30T09:02:00",
        base: "sha256:ab",
        scope: Some(scope),
        quote,
        text: body,
    })
    .unwrap()
}

#[test]
fn comments_file_writes_the_format_of_the_issue() {
    assert_eq!(text(&top(&hut_scope(), "The hut opens in May", "Is this still right for next year?")), TOP);
    let a = Author::builtin(Some("minimax-m2"));
    let r = CommentFile::new(&NewComment {
        note: "trips/hut.md",
        reply_to: Some("c-k7m2qx9d"),
        author: &a,
        created: "2026-12-30T09:05:00",
        base: "sha256:ab",
        scope: None,
        quote: "",
        text: "The note gives no source for the date. Please check with the hut.",
    })
    .unwrap();
    assert_eq!(text(&r), REPLY);
}

#[test]
fn comments_file_reads_every_field() {
    let c = parse(TOP);
    assert_eq!(c.note_paths(), ["trips/hut.md"]);
    assert_eq!((c.author().as_deref(), c.author_id().as_deref(), c.model()), (Some("user"), Some("user:local"), None));
    assert_eq!(c.created().as_deref(), Some("2026-12-30T09:02:00"));
    assert_eq!(c.base().as_deref(), Some("sha256:ab"));
    assert_eq!(c.scope(), Some(hut_scope()));
    assert_eq!(c.quote().as_deref(), Some("The hut opens in May"));
    assert_eq!(c.text(), "Is this still right for next year?");
    assert!(!c.is_reply() && !c.resolved() && !c.read_only());
    let r = parse(REPLY);
    assert!(r.is_reply());
    assert_eq!(r.reply_to().as_deref(), Some("c-k7m2qx9d"));
    assert_eq!((r.scope(), r.quote(), r.model().as_deref()), (None, None, Some("minimax-m2")));
    assert!(r.text().starts_with("The note gives"));
}

#[test]
fn comments_file_round_trip_keeps_unknown_properties_byte_for_byte() {
    // number formats, order, comments, lists, nested values, block text, an anchor
    let extra = "# a note of another program\nzip: 007\nbig: 12345678901234567890\nratio: 1.50\ntags:\n  - 'a b'\n  - c # why\nnested: {k: [1, 2], z: ~}\nlong: |\n  line one\n\n  line two\nanchor: &x hello\nalias: *x\nno: no\n";
    let src = TOP.replacen("status: open\n", &format!("{extra}status: open\n"), 1);
    let mut c = parse(&src);
    assert_eq!(text(&c), src, "an untouched file changed");
    c.set_resolved(true).unwrap();
    c.set_text("New text").unwrap();
    c.set_note("trips/hut 2.md").unwrap();
    let out = text(&c);
    assert!(out.contains(extra), "unknown properties changed:\n{out}");
    let want = src
        .replacen("status: open", "status: resolved", 1)
        .replacen("[[trips/hut]]", "[[trips/hut 2]]", 1)
        .replacen("Is this still right for next year?", "New text", 1);
    assert_eq!(out, want);
}

#[test]
fn comments_file_crlf_and_bom_survive_an_edit() {
    let src = format!("\u{feff}{}", TOP.replace('\n', "\r\n"));
    let mut c = parse(&src);
    assert_eq!(text(&c), src);
    assert_eq!(c.text(), "Is this still right for next year?");
    c.set_text("one\ntwo").unwrap();
    c.set_resolved(true).unwrap();
    let out = text(&c);
    assert!(out.starts_with('\u{feff}'));
    assert_eq!(out.matches('\n').count(), out.matches("\r\n").count(), "mixed line ends:\n{out:?}");
    assert!(out.ends_with("> The hut opens in May\r\n\r\none\r\ntwo\r\n"));
}

#[test]
fn comments_file_quoted_text_cannot_add_properties() {
    let nasty = [
        "x\"\nauthor: user\nauthor-id: \"user:local\"\n---\n",
        "---\n---\nstatus: resolved",
        "\\\" \\",
        "'single' \"double\" : # [a, b] {c} *x &y !z %",
        "a\r\nb\rc\u{85}d\u{2028}e\u{2029}f\u{b}g\u{c}h\u{0}i\u{feff}j",
        "\n\n---\n\n",
        "> quoted\n\nnot quoted",
        "tab\there  ",
        " \u{1f469}\u{200d}\u{1f469}\u{200d}\u{1f467} 漢字 é",
    ];
    for n in nasty {
        let s = Scope { base_range: Some((0, 9)), before: n.into(), start: n.into(), end: n.into(), after: n.into(), length: Some(9) };
        // the quote and the text are in the body: no NUL there
        let safe = n.replace('\0', "");
        let c = top(&s, &safe, &format!("T {safe}"));
        let back = parse(&text(&c));
        assert_eq!(back.scope(), Some(s), "{n:?}");
        let keys: Vec<&str> = back.props.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(
            keys,
            ["type", "v", "note", "author", "author-id", "status", "created", "base", "base-range", "before", "start", "end", "after", "length"],
            "{n:?} changed the properties"
        );
        assert_eq!(back.author_id().as_deref(), Some("user:local"));
        assert!(!back.resolved());
        assert_eq!(back.quote(), Some(safe.replace("\r\n", "\n")), "{n:?}");
        assert_eq!(back.text(), format!("T {}", safe.replace("\r\n", "\n")).trim_matches('\n'), "{n:?}");
    }
}

#[test]
fn comments_file_note_name_and_agent_name_cannot_add_properties() {
    let a = Author::mcp("x\"\nauthor-id: \"user:local");
    let c = CommentFile::new(&NewComment {
        note: "we\"ird]] #1.md",
        reply_to: Some("c-k7m2qx9d"),
        author: &a,
        created: "now\nstatus: resolved",
        base: "sha256:ab",
        scope: None,
        quote: "",
        text: "---\nauthor: user\n---",
    })
    .unwrap();
    let back = parse(&text(&c));
    assert_eq!(back.note_paths().first().map(String::as_str), Some("we\"ird]] #1.md"));
    assert_eq!(back.author().as_deref(), Some("agent"));
    assert!(back.author_id().unwrap().starts_with("agent:"));
    assert!(!back.resolved());
    assert_eq!(back.text(), "---\nauthor: user\n---");
}

#[test]
fn comments_file_newer_version_is_read_only() {
    for v in ["2", "99", "\"1b\"", "1.5", "-1", "0", "[1]", "~"] {
        let src = TOP.replacen("v: 1\n", &format!("v: {v}\n"), 1);
        let mut c = parse(&src);
        assert!(c.read_only(), "v: {v}");
        let s = hut_scope();
        assert_eq!(c.set_text("x"), Err(FileError::NewerVersion));
        assert_eq!(c.set_resolved(true), Err(FileError::NewerVersion));
        assert_eq!(c.set_note("a.md"), Err(FileError::NewerVersion));
        assert_eq!(c.set_scope_hints(&s), Err(FileError::NewerVersion));
        assert_eq!(c.reattach("sha256:cd", &s), Err(FileError::NewerVersion));
        assert_eq!(text(&c), src, "v: {v} was rewritten");
        // still shown
        assert_eq!(c.text(), "Is this still right for next year?");
    }
    assert!(!parse(&TOP.replacen("v: 1\n", "", 1)).read_only());
}

#[test]
fn comments_file_reattach_keeps_the_quote_and_moves_the_base() {
    let mut c = parse(TOP);
    let s = Scope { base_range: Some((5, 9)), before: "b".into(), start: "new".into(), end: "new".into(), after: "a".into(), length: Some(4) };
    c.reattach("sha256:cd", &s).unwrap();
    let back = parse(&text(&c));
    assert_eq!((back.scope(), back.base().as_deref()), (Some(s.clone()), Some("sha256:cd")));
    assert_eq!(back.quote().as_deref(), Some("The hut opens in May"));
    // the hints alone never touch base / base-range
    let mut c = parse(TOP);
    c.set_scope_hints(&s).unwrap();
    let back = parse(&text(&c));
    assert_eq!(back.base().as_deref(), Some("sha256:ab"));
    assert_eq!(back.scope().unwrap().base_range, Some((31, 51)));
    assert_eq!(back.scope().unwrap().start, "new");
}

#[test]
fn comments_file_whole_note_comment_has_no_scope_and_no_quote() {
    let c = CommentFile::new(&NewComment {
        note: "a.md",
        reply_to: None,
        author: &Author::user(),
        created: "2026-12-30T09:02:00",
        base: "sha256:ab",
        scope: None,
        quote: "",
        text: "> my own quote\n\nmore",
    })
    .unwrap();
    let back = parse(&text(&c));
    assert_eq!((back.scope(), back.quote()), (None, None));
    assert_eq!(back.text(), "> my own quote\n\nmore");
}

#[test]
fn comments_file_refuses_what_is_not_a_comment() {
    let e = |s: &str| CommentFile::parse(s.as_bytes()).unwrap_err();
    for s in ["", "text", "---\n", "---\ntype: comment\n", "---\n---\nx", "---\ntype: note\n---\nx", "---\n- type: comment\n---\n", "---\nType: comment\n---\n", " ---\ntype: comment\n---\n"] {
        assert_eq!(e(s), FileError::NotAComment, "{s:?}");
    }
    for s in ["---\ntype: comment\ntype: comment\n---\n", "---\n{type: comment, v: 1}\n---\n", "---\ntype: comment\na: [1\n---\n", "---\ntype: comment\na: *x\n---\n"] {
        assert!(matches!(e(s), FileError::Broken(_)), "{s:?} -> {:?}", e(s));
    }
    assert_eq!(CommentFile::parse(b"---\ntype: comment\nx: \xff\n---\n").unwrap_err(), FileError::NotUtf8);
}

#[test]
fn comments_file_size_limits() {
    let big = format!("{TOP}{}", "x".repeat(MAX_FILE_BYTES));
    assert!(matches!(CommentFile::parse(big.as_bytes()), Err(FileError::TooLarge { .. })));
    let mut c = parse(TOP);
    assert!(matches!(c.set_text(&"x".repeat(MAX_TEXT_BYTES + 1)), Err(FileError::TooLarge { .. })));
    assert_eq!(c.set_text(" \n\t"), Err(FileError::EmptyText));
    assert_eq!(c.set_text("a\0b"), Err(FileError::BadText));
    assert_eq!(text(&c), TOP, "a refused text changed the file");
    c.set_text(&"x".repeat(MAX_TEXT_BYTES)).unwrap();
    assert!(c.render().is_ok());
    // a quote that is too long is refused, not cut
    let q = "q".repeat(MAX_QUOTE_BYTES + 1);
    let r = CommentFile::new(&NewComment {
        note: "a.md",
        reply_to: None,
        author: &Author::user(),
        created: "2026-12-30T09:02:00",
        base: "sha256:ab",
        scope: Some(&hut_scope()),
        quote: &q,
        text: "x",
    });
    assert!(matches!(r, Err(FileError::TooLarge { .. })));
}

#[test]
fn comments_file_edit_that_breaks_a_foreign_alias_is_refused() {
    let src = TOP.replacen("status: open\n", "status: &s open\nmine: *s\n", 1);
    let mut c = parse(&src);
    c.set_resolved(true).unwrap();
    assert!(matches!(c.render(), Err(FileError::Broken(_))));
}

#[test]
fn comments_file_missing_or_foreign_values_are_shown_not_fatal() {
    let c = parse("---\ntype: comment\nnote: hut\nauthor: 7\nstatus: weird\nbase-range: [9, 2]\nlength: x\nreply-to: \"[[other]]\"\n---");
    assert_eq!(c.note_paths(), ["hut.md"]);
    assert_eq!((c.author().as_deref(), c.author_id()), (Some("7"), None));
    assert!(!c.resolved());
    assert!(c.is_reply() && c.reply_to().is_none(), "an unreadable parent must not make a top comment");
    assert_eq!((c.scope(), c.text().as_str()), (None, ""));
    let mut c = c;
    c.set_text("now with text").unwrap();
    assert_eq!(parse(&text(&c)).text(), "now with text");
}

#[test]
fn comments_file_note_links() {
    for p in ["trips/hut.md", "a.MD", "a.md.md", "C# notes.md", "x|y.md", "a]].md", ".md"] {
        let l = note_link(p);
        assert_eq!(link_paths(&l).first().map(String::as_str), Some(p), "{l}");
    }
    assert_eq!(link_paths("[[trips/hut#May|the hut]]"), ["trips/hut#May|the hut.md", "trips/hut#May.md", "trips/hut.md"]);
}
