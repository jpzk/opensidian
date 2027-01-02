// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use State::{Attached, Changed, NotLocated, Orphaned};

const NOTE: &str = "The trail is closed in winter. The hut opens in May and sleeps twelve. Bring a sleeping bag.\n";
const HUT: &str = "The hut opens in May";
const FAMILY: &str = "👩\u{200d}👩\u{200d}👧";

/// A comment made on `at` of `old`, in bytes of the file.
struct Comment {
    old: NoteText,
    scope: Scope,
    quote: String,
}

fn on_range(old: &str, at: Range<usize>) -> Comment {
    let old = NoteText::new(old);
    let r = old.from_file(&(at.start as u64..at.end as u64)).unwrap();
    let (scope, quote) = describe(&old, &r).unwrap();
    Comment { old, scope, quote }
}

/// On the `n`-th `what` (from 0).
fn on_nth(old: &str, what: &str, n: usize) -> Comment {
    let i = old.match_indices(what).nth(n).unwrap().0;
    on_range(old, i..i + what.len())
}

fn on(old: &str, what: &str) -> Comment {
    on_nth(old, what, 0)
}

fn plenty() -> Budget {
    Budget::steps(200_000_000)
}

impl Comment {
    fn run(&self, now: &str, with_base: bool, mut budget: Budget) -> (State, String, u64) {
        let t = NoteText::new(now);
        let base = with_base.then(|| Base::new(self.old.clone(), &t, &mut plenty()).unwrap());
        let l = resolve(&t, base.as_ref(), Some(&self.scope), Some(&self.quote), &mut budget);
        assert_eq!(l.range.is_some(), matches!(l.state, Attached | Changed));
        let Some(r) = l.range else { return (l.state, String::new(), 0) };
        let file = t.to_file(&r);
        let raw = &now[file.start as usize..file.end as usize];
        assert_eq!(raw, t.raw(&r), "file positions name the same text");
        let units: Vec<u16> = t.text().encode_utf16().collect();
        assert_eq!(String::from_utf16(&units[t.to_editor(&r)]).unwrap(), t.text()[r.clone()], "editor positions too");
        assert_eq!(t.widen(&r), r, "no visible character is cut");
        (l.state, raw.to_string(), file.start)
    }
    /// The version commented on is in the history.
    fn diff(&self, now: &str) -> (State, String, u64) {
        self.run(now, true, plenty())
    }
    /// It is not: other device, history cleared.
    fn hints(&self, now: &str) -> (State, String, u64) {
        self.run(now, false, plenty())
    }
    /// Both ways give this answer.
    fn both(&self, now: &str, state: State, text: &str) {
        for (way, got) in [("diff", self.diff(now)), ("hints", self.hints(now))] {
            assert_eq!((got.0, got.1.as_str()), (state, text), "{way}");
        }
    }
}

#[test]
fn the_stored_values_are_those_of_the_issue() {
    let c = on(NOTE, HUT);
    let want = Scope {
        base_range: Some((31, 51)),
        before: "The trail is closed in winter. ".into(),
        start: HUT.into(),
        end: HUT.into(),
        after: " and sleeps twelve. Bring a slee".into(),
        length: Some(20),
    };
    assert_eq!((c.scope, c.quote.as_str()), (want, HUT));
    assert!(describe(&NoteText::new(NOTE), &(5..5)).is_none());
    assert!(describe(&NoteText::new(NOTE), &(5..5000)).is_none());
}

#[test]
fn unchanged_and_moved() {
    let c = on(NOTE, HUT);
    c.both(NOTE, Attached, HUT);
    c.both(&format!("# New title\n\nMore text.\n\n{NOTE}"), Attached, HUT);
    // the passage itself was cut and pasted at another place
    let moved = format!("{}\nLater: {HUT}, they say.\n", NOTE.replace(&format!("{HUT} "), ""));
    c.both(&moved, Attached, HUT);
    // whole paragraphs swapped
    let (a, b) = ("First paragraph, about the way up.\n", "Second paragraph, about the hut.\n");
    on(&format!("{a}\n{b}"), a.trim_end()).both(&format!("{b}\n{a}"), Attached, a.trim_end());
    on(&format!("{a}\n{b}"), b.trim_end()).both(&format!("{b}\n{a}"), Attached, b.trim_end());
}

#[test]
fn changed_text_is_found_and_says_so() {
    let c = on(NOTE, HUT);
    c.both(&NOTE.replace("in May", "in June"), Changed, "The hut opens in June");
    c.both(&NOTE.replace("The hut opens", "The old hut opens"), Changed, "The old hut opens in May");
    // one word that is replaced completely, the sentence around it stands
    on(NOTE, "May").both(&NOTE.replace("May", "October"), Changed, "October");
    // back to the first text: attached again
    c.both(NOTE, Attached, HUT);
}

#[test]
fn deleted_text_is_orphaned() {
    let c = on(NOTE, HUT);
    c.both(&NOTE.replace(&format!("{HUT} "), ""), Orphaned, "");
    c.both("", Orphaned, "");
    c.both("Another note altogether, about boats and the sea.\n", Orphaned, "");
    // a similar sentence elsewhere is not the passage
    let old = format!("{NOTE}\nLast year: the hut opened in June, too late for us.\n");
    on(&old, HUT).both(&old.replace(&format!("{HUT} "), ""), Orphaned, "");
}

#[test]
fn duplicate_text_is_told_apart_or_orphaned() {
    // different surroundings: always the right one
    let old = "North side: bring a rope and a helmet.\nSouth side: bring a rope and a map.\n";
    for (n, place) in [(0, 12), (1, 51)] {
        let c = on_nth(old, "bring a rope", n);
        for got in [c.diff(old), c.hints(old)] {
            assert_eq!((got.0, got.2), (Attached, place));
        }
        let more = format!("Title\n{old}");
        for got in [c.diff(&more), c.hints(&more)] {
            assert_eq!((got.0, got.2), (Attached, place + 6));
        }
    }
    // The same line over and over. By its hints nobody can tell: a tie.
    let line = "- check the rope before every climb\n";
    let same = line.repeat(9);
    let c = on_nth(&same, "check the rope", 4);
    assert_eq!(c.hints(&same).0, Orphaned);
    assert_eq!(c.diff(&same), (Attached, "check the rope".into(), 4 * line.len() as u64 + 2), "the known version tells");
    assert_eq!(c.diff(&line.repeat(8)).0, Orphaned, "one of nine equal lines is gone, nobody knows which");
}

#[test]
fn the_other_copy_does_not_take_the_place_of_a_deleted_one() {
    let old = "Bring a sleeping bag to the hut.\nSome text.\nBring a sleeping bag to the hut.\nEnd.\n";
    let c = on_nth(old, "Bring a sleeping bag to the hut.", 1);
    let now = "Bring a sleeping bag to the hut.\nSome text.\nEnd.\n";
    assert_eq!(c.diff(now).0, Orphaned);
}

#[test]
fn whole_note() {
    for now in [NOTE, "", "\u{feff}x\r\n"] {
        let t = NoteText::new(now);
        let l = resolve(&t, None, None, None, &mut Budget::steps(0));
        assert_eq!(l, Located { state: Attached, range: Some(t.all()) });
    }
}

#[test]
fn one_character() {
    let c = on(NOTE, "h");
    assert_eq!(c.scope.length, Some(1));
    let one = on_range(NOTE, 35..36);
    assert_eq!(one.quote, "h");
    for got in [one.diff(NOTE), one.hints(NOTE)] {
        assert_eq!(got, (Attached, "h".into(), 35));
    }
    let more = format!("Oh, hello.\n{NOTE}");
    for got in [one.diff(&more), one.hints(&more)] {
        assert_eq!(got, (Attached, "h".into(), 46));
    }
    one.both("nothing like it: h\n", Orphaned, "");
    on("x", "x").both("x", Attached, "x");
}

#[test]
fn more_than_a_thousand_lines() {
    let note: String = (0..3000).map(|i| format!("Line {i} of a long note.\n")).collect();
    let (a, b) = (note.find("Line 500 ").unwrap(), note.find("Line 2000 ").unwrap());
    let c = on_range(&note, a..b);
    assert_eq!(c.quote.lines().count(), 1500);
    assert!(c.scope.start.chars().count() <= 64 && c.scope.end.chars().count() <= 64);
    c.both(&note, Attached, &note[a..b]);
    let now = format!("Top\n{}", note.replace("Line 1000 of a long", "Line 1000 of a very long"));
    let (a, b) = (now.find("Line 500 ").unwrap(), now.find("Line 2000 ").unwrap());
    c.both(&now, Changed, &now[a..b]);
}

#[test]
fn emoji_accents_and_cjk_before_and_inside() {
    let notes = [
        (format!("Start {FAMILY} and 😀. The {FAMILY} hut 😀 opens. End.\n"), format!("{FAMILY} hut 😀")),
        ("Cafe\u{301} à côté. Le refuge e\u{301}tait fermé déjà. Fin.\n".to_string(), "refuge e\u{301}tait fermé".to_string()),
        ("山道は冬に閉鎖されます。小屋は五月に開きます。寝袋を持参してください。\n".to_string(), "小屋は五月に開きます。".to_string()),
        ("Flags 🇩🇪🇨🇭🇦🇹 and skin 👍🏽 here, then more text.\n".to_string(), "🇨🇭".to_string()),
    ];
    for (note, what) in &notes {
        let c = on_nth(note, what, 0);
        assert_eq!(&c.quote, what);
        c.both(note, Attached, what);
        c.both(&format!("{FAMILY} é 漢\n{note}"), Attached, what);
        c.both(&note.replace('\n', "\r\n"), Attached, what);
    }
}

#[test]
fn a_changed_emoji_is_taken_as_a_whole() {
    let old = format!("There we are, {FAMILY} on the way to the hut.\n");
    let now = old.replace('👧', "👦");
    on(&old, FAMILY).both(&now, Changed, "👩\u{200d}👩\u{200d}👦");
    // a selection that cuts through it takes all of it
    assert_eq!(on_range(&old, 14..18).quote, FAMILY);
    // `e` is not found inside `é` written as two code points
    let c = on("He was here.\n", "e");
    assert_eq!(c.hints("H\u{e9} was h\u{e9}re\u{301}.\n").0, Orphaned);
}

#[test]
fn crlf_and_bom() {
    let lf_note = format!("Title é\n\n{NOTE}\nSecond line of it.\nEnd.\n");
    let what = "sleeping bag.\n\nSecond line";
    let crlf = format!("\u{feff}{}", lf_note.replace('\n', "\r\n"));
    let what_crlf = what.replace('\n', "\r\n");
    let c = on(&crlf, &what_crlf);
    let at = crlf.find(&what_crlf).unwrap() as u64;
    assert_eq!(c.scope.base_range, Some((at, at + what_crlf.len() as u64)), "bytes of the file, with BOM and CRLF");
    assert_eq!(c.scope.length, Some(what_crlf.len() as u64));
    for got in [c.diff(&crlf), c.hints(&crlf)] {
        assert_eq!(got, (Attached, what_crlf.clone(), at));
    }
    // the line ends were converted by another program: still the same text
    c.both(&lf_note, Attached, what);
    on(&lf_note, what).both(&crlf, Attached, &what_crlf);
}

#[test]
fn an_older_version_is_restored() {
    let older = "The trail is closed in winter. Bring a sleeping bag.\n";
    let c = on(NOTE, HUT);
    c.both(older, Orphaned, "");
    c.both(NOTE, Attached, HUT);
    let older = NOTE.replace("The hut opens in May", "The hut opens in spring");
    c.both(&older, Changed, "The hut opens in spring");
}

#[test]
fn base_version_missing_uses_the_hints_as_last_stored() {
    let mut c = on(NOTE, HUT);
    // the passage was changed, and the hints were stored again with the note
    let now = NOTE.replace("opens in May", "is open from June to September");
    let t = NoteText::new(&now);
    let i = now.find("The hut").unwrap();
    c.scope = describe(&t, &(i..i + "The hut is open from June to September".len())).unwrap().0;
    let got = c.hints(&format!("Title\n{now}"));
    assert_eq!((got.0, got.1.as_str()), (Changed, "The hut is open from June to September"), "compared with the original quote");
    // a base-range that does not fit the version is no reason to give up
    let mut c = on(NOTE, HUT);
    for r in [Some((31, 9999)), Some((40, 40)), None] {
        c.scope.base_range = r;
        assert_eq!(c.diff(NOTE).0, Attached);
    }
}

#[test]
fn the_time_limit_is_not_an_orphan() {
    let c = on(NOTE, HUT);
    let long = format!("{}{NOTE}", "Some other text. ".repeat(1000));
    assert_eq!(c.run(&long, false, Budget::steps(500)).0, NotLocated);
    assert_eq!(c.run(&long, false, plenty()).0, Attached, "the retry");
    // an edit in the passage and one in the text before it: only the third step finds it
    let edited = long.replace("hut opens", "hat opens").replace("is closed", "was closed");
    assert_eq!(c.run(&edited, false, plenty()).1, "The hat opens in May");
    assert_eq!(c.run(&edited, false, Budget::steps(60_000)).0, NotLocated, "in the search for similar text");
    assert_eq!(c.run(&edited, false, Budget::new(u64::MAX, Duration::ZERO)).0, NotLocated);
}

#[test]
fn hints_from_a_hostile_file_do_no_harm() {
    let t = NoteText::new(NOTE);
    let odd = [
        Scope { start: "\0".into(), end: "x".into(), ..Scope::default() },
        Scope { base_range: Some((0, u64::MAX)), length: Some(u64::MAX), start: "The".into(), end: ".".into(), ..Scope::default() },
        Scope { base_range: Some((1, 2)), ..Scope::default() },
        Scope { start: "a".repeat(100_000), end: "é".into(), before: "\u{301}".into(), after: "\u{200d}".into(), ..Scope::default() },
    ];
    for s in &odd {
        let _ = resolve(&t, None, Some(s), None, &mut Budget::steps(1_000_000));
    }
    assert_eq!(resolve(&t, None, Some(&odd[2]), None, &mut plenty()).state, Orphaned);
}
