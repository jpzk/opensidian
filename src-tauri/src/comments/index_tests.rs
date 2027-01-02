// SPDX-License-Identifier: GPL-3.0-or-later
use super::super::folder::Folder;
use super::*;
use crate::index::Index;

const HUT: &str = "c-k7m2qx9d";

/// A comment file on `note` that quotes a tag, a link and a task.
fn on(note: &str) -> String {
    format!("---\ntype: comment\nv: 1\nnote: \"[[{note}]]\"\nstart: \"x\"\n---\n> - [ ] ask #quoted [[Target]]\n\ntext #said [[Target]]\n")
}

fn vault() -> Index {
    let mut ix = Index::default();
    ix.upsert("trips/hut", "The hut #real [[Target]]\n");
    ix.upsert("Target", "t\n");
    ix.upsert(&format!("comments/{HUT}"), &on("trips/hut"));
    ix
}

#[test]
fn comments_index_files_are_no_notes() {
    let mut ix = vault();
    assert_eq!(ix.names(), ["Target", "trips/hut"]);
    assert_eq!(ix.docs().count(), 2, "search reads this list");
    assert_eq!(ix.tag_counts().into_keys().collect::<Vec<_>>(), ["real"]);
    assert_eq!(ix.backlinks("Target"), ["trips/hut"]);
    assert_eq!(ix.graph().graph.nodes.len(), 2);
    assert!(ix.content(&format!("comments/{HUT}")).is_none());
    assert_eq!(ix.text(&format!("comments/{HUT}")), Some(on("trips/hut").as_str()));
    // renaming the target rewrites the note, and not the quote in the comment
    let changed = ix.rename("Target", "Goal", None);
    assert_eq!(changed.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["trips/hut"]);
}

#[test]
fn comments_index_note_to_comments() {
    let mut ix = vault();
    ix.upsert("comments/c-00000001", &on("trips/hut"));
    ix.upsert("comments/c-00000002", &on("Target"));
    assert_eq!(ix.comments_on("trips/hut"), ["comments/c-00000001", &format!("comments/{HUT}")]);
    assert_eq!(ix.comments_on("Target"), ["comments/c-00000002"]);
    // the file changed: the old note has it no more
    ix.upsert("comments/c-00000001", &on("Target"));
    assert_eq!(ix.comments_on("trips/hut"), [format!("comments/{HUT}")]);
    assert_eq!(ix.comments_on("Target").len(), 2);
    ix.remove("comments/c-00000001");
    assert_eq!(ix.comments_on("Target"), ["comments/c-00000002"]);
    assert!(ix.text("comments/c-00000001").is_none());
}

#[test]
fn comments_index_a_missing_note_is_not_replaced_by_one_of_the_same_name() {
    let mut ix = Index::default();
    ix.upsert("shared/hut", "x");
    ix.upsert("comments/c-00000001", &on("private/hut"));
    ix.upsert("comments/c-00000002", &on("hut"));
    assert!(ix.comments_on("shared/hut").is_empty());
    assert_eq!(ix.comment_note("comments/c-00000001"), None);
    // the note comes later than its comments (sync)
    ix.upsert("private/hut", "y");
    assert_eq!(ix.comments_on("private/hut"), ["comments/c-00000001"]);
}

#[test]
fn comments_index_note_with_a_hash_or_an_alias_in_the_link() {
    let mut ix = Index::default();
    ix.upsert("C", "x");
    ix.upsert("comments/c-00000001", &on("C#4|alias"));
    ix.upsert("comments/c-00000002", &on("C#4"));
    assert_eq!(ix.comments_on("C").len(), 2, "a heading, as other programs write it");
    ix.upsert("C#4", "y");
    assert_eq!(ix.comments_on("C#4"), ["comments/c-00000001", "comments/c-00000002"], "the note with that very name comes first");
    assert!(ix.comments_on("C").is_empty(), "and a comment is on one note only");
}

#[test]
fn comments_index_what_counts_as_a_comment_file() {
    let c = on("a");
    for yes in [HUT, "comments/c-k7m2qx9d", "old folder/c-k7m2qx9d", "comments/C-K7M2QX9D", "comments/c-k7m2\u{200b}qx9d"] {
        assert!(is_comment_file(yes, &c), "{yes}");
    }
    for no in ["comments/readme", "c-k7m2qx9", "c-k7m2qx9d/note", "c-meetings"] {
        assert!(!is_comment_file(no, &c), "{no}");
    }
    // the content decides too: people do call notes like that
    for text in ["", "# Standard\n", "---\ntags: [a]\n---\ntype: comment\n", "---\nx:\n  type: comment\n---\n", "---\ntype: commentary\n---\n"] {
        assert!(!is_comment_file("comments/c-standard", text), "{text:?}");
    }
    // damaged, but it says what it is
    for text in ["---\ntype: comment\nnote: [\n---\nx\n", "\u{feff}---\r\ntype: \"comment\"\r\nnote: {\r\n---\r\n", &format!("{c}{}", "x".repeat(super::super::MAX_FILE_BYTES))] {
        assert!(is_comment_file(HUT, text), "{:?}", &text[..30]);
    }
}

#[test]
fn comments_index_a_file_changes_sides() {
    let mut ix = vault();
    let n = "comments/c-standard";
    ix.upsert(n, "# Standard #tagged\n");
    assert!(ix.names().iter().any(|x| x == n) && ix.tag_counts().contains_key("tagged"));
    ix.upsert(n, &on("Target"));
    assert!(!ix.names().iter().any(|x| x == n) && !ix.tag_counts().contains_key("tagged"));
    assert_eq!(ix.comments_on("Target"), [n]);
    ix.upsert(n, "# Standard\n");
    assert_eq!(ix.content(n), Some("# Standard\n"));
    assert!(ix.comments_on("Target").is_empty() && ix.comments().text(n).is_none());
    // moves: out of the names of comments, and back
    ix.move_key(&format!("comments/{HUT}"), "plain", None);
    assert!(ix.content("plain").is_some() && ix.comments_on("trips/hut").is_empty());
    ix.move_key("plain", &format!("comments/{HUT}"), None);
    assert!(ix.content("plain").is_none());
    assert_eq!(ix.comments_on("trips/hut"), [format!("comments/{HUT}")]);
}

#[test]
fn comments_index_ids_are_unused_in_the_whole_vault() {
    let mut ix = vault();
    ix.upsert("else/c-standard", "a note\n");
    ix.upsert("old/c-00000001", &on("Target"));
    for used in [HUT, "c-standard", "c-00000001"] {
        assert!(ix.id_taken(used), "{used}");
    }
    assert!(!ix.id_taken("c-00000002"));
}

#[test]
fn comments_index_build_finds_them_on_disk() {
    let d = std::env::temp_dir().join(format!("comments-index-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("comments")).unwrap();
    std::fs::write(d.join("Target.md"), "t").unwrap();
    std::fs::write(d.join(Folder::default().file(HUT)), on("Target")).unwrap();
    std::fs::write(d.join("comments/readme.md"), "about").unwrap();
    let ix = Index::build(&d);
    assert_eq!(ix.names(), ["Target", "comments/readme"]);
    assert_eq!(ix.comments_on("Target"), [format!("comments/{HUT}")]);
    let _ = std::fs::remove_dir_all(&d);
}

/// A note is exactly `x.md`. `a.MD` is a file without a note, next to `a.md`, so a
/// comment on it is not shown on the note `a`.
#[test]
fn comments_index_a_comment_on_an_uppercase_extension_is_not_one_on_the_note() {
    let mut ix = Index::default();
    ix.upsert("a", "x");
    ix.upsert("comments/c-00000001", &on("a.MD"));
    ix.upsert("comments/c-00000002", &on("a.md"));
    assert_eq!(ix.comments_on("a"), ["comments/c-00000002"]);
    assert_eq!(ix.comment_note("comments/c-00000001"), None);
}
