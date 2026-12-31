// SPDX-License-Identifier: GPL-3.0-or-later
//! Which messages belong together. Only `reply-to` is stored; the threads are
//! worked out from it here. No message is ever dropped: a reply whose parent is
//! missing (deleted, not synced yet) and messages that answer each other in a
//! circle stay visible, and the thread says what is wrong with it.

use super::file::CommentFile;
use std::collections::{BTreeMap, HashMap};

/// What a message answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parent {
    /// a top comment
    None,
    Id(String),
    /// `reply-to` is there but is not a link to a comment
    Unreadable,
}

impl Parent {
    pub fn of(c: &CommentFile) -> Parent {
        match c.reply_to() {
            Some(id) => Parent::Id(id),
            None if c.is_reply() => Parent::Unreadable,
            None => Parent::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// starts with a top comment
    Top,
    /// starts with a reply whose parent is not there
    MissingParent,
    /// the messages answer each other in a circle
    Loop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    /// the top comment; with a missing parent the first message there is; in a
    /// circle its smallest id, so that every device picks the same one
    pub root: String,
    pub kind: Kind,
    /// every other message, sorted by id
    pub replies: Vec<String>,
}

/// Threads of `msgs` (id -> what it answers), sorted by root.
pub fn threads(msgs: &BTreeMap<String, Parent>) -> Vec<Thread> {
    // id -> (root, kind); each message is walked over once, however long the chain
    let mut done: HashMap<&str, (&str, Kind)> = HashMap::with_capacity(msgs.len());
    for start in msgs.keys() {
        let mut path: Vec<&str> = Vec::new();
        let mut on_path: HashMap<&str, usize> = HashMap::new();
        let mut cur: &str = start;
        let found = loop {
            if let Some(&r) = done.get(cur) {
                break r;
            }
            if let Some(&at) = on_path.get(cur) {
                let root = path[at..].iter().copied().min().unwrap_or(cur);
                break (root, Kind::Loop);
            }
            on_path.insert(cur, path.len());
            path.push(cur);
            match msgs.get(cur) {
                Some(Parent::Id(p)) => match msgs.get_key_value(p) {
                    Some((k, _)) => cur = k,
                    None => break (cur, Kind::MissingParent),
                },
                Some(Parent::Unreadable) => break (cur, Kind::MissingParent),
                Some(Parent::None) | None => break (cur, Kind::Top),
            }
        };
        for id in path {
            done.insert(id, found);
        }
    }
    let mut out: BTreeMap<&str, Thread> = BTreeMap::new();
    for id in msgs.keys() {
        let (root, kind) = done[id.as_str()];
        let t = out.entry(root).or_insert_with(|| Thread { root: root.to_string(), kind, replies: Vec::new() });
        if id != root {
            t.replies.push(id.clone());
        }
    }
    out.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(list: &[(&str, &str)]) -> BTreeMap<String, Parent> {
        list.iter()
            .map(|(id, p)| {
                let p = match *p {
                    "" => Parent::None,
                    "?" => Parent::Unreadable,
                    p => Parent::Id(p.into()),
                };
                (id.to_string(), p)
            })
            .collect()
    }

    fn show(list: &[(&str, &str)]) -> Vec<String> {
        threads(&m(list)).iter().map(|t| format!("{} {:?} [{}]", t.root, t.kind, t.replies.join(" "))).collect()
    }

    #[test]
    fn comments_thread_reply_to_a_reply() {
        assert_eq!(show(&[("a", ""), ("b", "a"), ("c", "b"), ("d", "")]), ["a Top [b c]", "d Top []"]);
    }

    #[test]
    fn comments_thread_missing_parent_stays_visible() {
        assert_eq!(show(&[("b", "gone"), ("c", "b"), ("x", "?")]), ["b MissingParent [c]", "x MissingParent []"]);
    }

    #[test]
    fn comments_thread_reply_loops_end_and_lose_nothing() {
        assert_eq!(show(&[("a", "a")]), ["a Loop []"]);
        // z hangs on the circle a -> b -> c -> a; the start of the walk does not matter
        assert_eq!(show(&[("a", "b"), ("b", "c"), ("c", "a"), ("z", "c")]), ["a Loop [b c z]"]);
        assert_eq!(show(&[("c", "d"), ("d", "c"), ("a", "d")]), ["c Loop [a d]"]);
    }

    #[test]
    fn comments_thread_long_chain_is_linear() {
        let n = 20_000;
        let mut msgs = BTreeMap::new();
        for i in 0..n {
            msgs.insert(format!("{i:06}"), if i + 1 == n { Parent::None } else { Parent::Id(format!("{:06}", i + 1)) });
        }
        let t = threads(&msgs);
        assert_eq!((t.len(), t[0].replies.len()), (1, n - 1));
    }
}
