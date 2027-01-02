// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

fn mapping(old: &str, new: &str) -> Mapping {
    let m = Mapping::new(old, new, &mut Budget::steps(50_000_000)).unwrap();
    for r in &m.runs {
        assert_eq!(old[r.old..r.old + r.len], new[r.new..r.new + r.len], "a run is equal text");
    }
    assert!(m.runs.windows(2).all(|w| w[0].old + w[0].len <= w[1].old && w[0].new + w[0].len <= w[1].new), "runs ascend");
    m
}

/// The new text of the first `what` in `old`; `?` in front: another place is as likely.
fn at(old: &str, new: &str, what: &str) -> String {
    let i = old.find(what).unwrap();
    match mapping(old, new).map(&(i..i + what.len()), old, new) {
        Mapped::At { range, tie } => format!("{}{}", if tie { "?" } else { "" }, &new[range]),
        Mapped::Gone => "gone".into(),
        Mapped::Unknown => "unknown".into(),
    }
}

#[test]
fn a_range_follows_edits_around_and_inside_it() {
    let old = "The trail is closed in winter. The hut opens in May and sleeps twelve.\n";
    assert_eq!(at(old, &format!("New first line.\n{old}"), "The hut opens in May"), "The hut opens in May");
    assert_eq!(at(old, &old.replace("in May", "in early May"), "The hut opens in May"), "The hut opens in early May");
    assert_eq!(at(old, &old.replace("opens", "closes"), "opens in May"), "closes in May", "a replaced first word");
    assert_eq!(at(old, &old.replace("May", "June"), "opens in May"), "opens in June", "a replaced last word");
    assert_eq!(at(old, &old.replace("May", "July"), "May"), "July", "all of it, inside its line");
    assert_eq!(at(old, &old.replace("The hut opens in May ", ""), "The hut opens in May"), "gone");
    assert_eq!(at(old, "", "The hut"), "gone");
}

#[test]
fn text_typed_next_to_the_range_is_not_part_of_it() {
    assert_eq!(at("one second three\n", "one new second more three\n", "second"), "second");
    assert_eq!(at("a\nsecond\nc\n", "a\nx\nsecond\ny\nc\n", "second\n"), "second\n");
}

#[test]
fn another_paragraph_in_the_same_place_is_not_the_range() {
    let old = "# Hut\n\nThe hut opens in May and sleeps twelve.\n\nEnd\n";
    let new = "# Hut\n\nBring your own sleeping bag, please!\n\nEnd\n";
    assert_eq!(at(old, new, "The hut opens in May and sleeps twelve."), "gone");
}

#[test]
fn a_repeat_next_to_a_deletion_or_insertion_is_a_tie() {
    assert_eq!(at("x\nfoo\nfoo\ny\n", "x\nfoo\ny\n", "foo\n"), "?foo\n");
    assert_eq!(at("x\nfoo\ny\n", "x\nfoo\nfoo\ny\n", "foo\n"), "?foo\n");
    // the second of the two
    let (old, new) = ("x\nfoo\nfoo\ny\n", "x\nfoo\ny\n");
    assert_ne!(mapping(old, new).map(&(6..10), old, new), Mapped::At { range: 2..6, tie: false });
    // not next to it: no doubt
    assert_eq!(at("x\nfoo\ny\nfoo\n", "x\nfoo\ny\nz\nfoo\n", "foo\n"), "foo\n");
}

#[test]
fn many_lines_with_changes_at_both_ends() {
    let old: String = (0..20_000).map(|i| format!("line number {i}\n")).collect();
    let new = format!("top\n{}bottom\n", old.replace("number 5\n", "number five\n").replace("number 19990\n", "no 19990\n"));
    assert_eq!(at(&old, &new, "line number 12345\n"), "line number 12345\n");
    // the same few lines again and again: nothing is unique, still no large table
    let old = "a\nb\nc\n".repeat(5_000);
    let new = format!("x\n{}y\n", "c\nb\na\n".repeat(5_000));
    let m = mapping(&old, &new);
    assert!(m.runs.iter().map(|r| r.len).sum::<usize>() <= old.len());
}

#[test]
fn the_limit_ends_a_comparison() {
    let old: String = (0..1000).map(|i| format!("{i}\n")).collect();
    assert_eq!(Mapping::new(&old, "x", &mut Budget::steps(100)).unwrap_err(), OutOfTime);
}

#[test]
fn unrelated_large_texts_are_unknown_not_gone() {
    let (old, new) = ("漢".repeat(3000), "字".repeat(3000));
    assert_eq!(mapping(&old, &new).map(&(3..9), &old, &new), Mapped::Unknown);
}

#[test]
fn a_letter_that_happens_to_be_there_is_no_landmark() {
    let (old, new) = ("bring the rope\n", "nothing like it: h\n");
    let i = old.find('h').unwrap();
    assert!(!matches!(mapping(old, new).map(&(i..i + 1), old, new), Mapped::At { .. }));
}
