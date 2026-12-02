//! What changed in a folder between two analyses.

use crate::scan::{Kind, NodeId};
use serde::Serialize;
use std::ffi::OsString;

/// An item directly in the compared folder.
#[derive(Clone, Debug)]
pub struct Item {
    pub name: OsString,
    pub kind: Kind,
    pub size: u64,
    /// The item in the current results, if it is there.
    pub id: Option<NodeId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Change {
    Added,
    Removed,
    Grew,
    Shrank,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffRow {
    pub id: Option<NodeId>,
    pub name: String,
    pub kind: Kind,
    pub before: Option<u64>,
    pub after: Option<u64>,
    pub delta: i64,
    pub change: Change,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub scan: u64,
    pub node: NodeId,
    pub saved_ms: i64,
    /// The folder's total then, if it was there.
    pub before: Option<u64>,
    pub after: u64,
    /// Changed items; `rows` holds the largest changes first.
    pub total: usize,
    pub rows: Vec<DiffRow>,
}

/// Items that were added, removed or changed in size, the largest change
/// first. An item that turned from a file into a folder counts as removed and
/// added.
pub fn diff(before: Vec<Item>, after: Vec<Item>) -> Vec<DiffRow> {
    let mut then: std::collections::HashMap<(OsString, bool), Item> =
        before.into_iter().map(|i| ((i.name.clone(), i.kind == Kind::Dir), i)).collect();
    let mut rows = Vec::new();
    for now in after {
        let old = then.remove(&(now.name.clone(), now.kind == Kind::Dir));
        let delta = now.size as i64 - old.as_ref().map_or(0, |o| o.size as i64);
        let change = match &old {
            None => Change::Added,
            Some(_) if delta > 0 => Change::Grew,
            Some(_) if delta < 0 => Change::Shrank,
            Some(_) => continue,
        };
        rows.push(DiffRow {
            id: now.id,
            name: now.name.to_string_lossy().into_owned(),
            kind: now.kind,
            before: old.map(|o| o.size),
            after: Some(now.size),
            delta,
            change,
        });
    }
    rows.extend(then.into_values().map(|old| DiffRow {
        id: None,
        name: old.name.to_string_lossy().into_owned(),
        kind: old.kind,
        before: Some(old.size),
        after: None,
        delta: -(old.size as i64),
        change: Change::Removed,
    }));
    rows.sort_by(|a, b| b.delta.unsigned_abs().cmp(&a.delta.unsigned_abs()).then_with(|| a.name.cmp(&b.name)));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, kind: Kind, size: u64) -> Item {
        Item { name: name.into(), kind, size, id: None }
    }

    #[test]
    fn changes_come_largest_first_and_unchanged_items_are_left_out() {
        let before = vec![
            item("same", Kind::File, 10),
            item("grew", Kind::Dir, 100),
            item("shrank", Kind::Dir, 500),
            item("gone", Kind::File, 50),
            item("turned", Kind::File, 5),
        ];
        let after = vec![
            item("same", Kind::File, 10),
            item("grew", Kind::Dir, 1_100),
            item("shrank", Kind::Dir, 200),
            item("new", Kind::File, 70),
            item("turned", Kind::Dir, 8),
        ];
        let rows = diff(before, after);
        let got: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.change, r.delta)).collect();
        assert_eq!(
            got,
            [
                ("grew", Change::Grew, 1_000),
                ("shrank", Change::Shrank, -300),
                ("new", Change::Added, 70),
                ("gone", Change::Removed, -50),
                ("turned", Change::Added, 8),
                ("turned", Change::Removed, -5),
            ]
        );
        assert_eq!((rows[0].before, rows[0].after), (Some(100), Some(1_100)));
        assert_eq!((rows[3].before, rows[3].after), (Some(50), None));
    }
}
