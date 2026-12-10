//! Group a current and historical analysis using the same project rules.
use crate::{
    progress::Progress,
    scan::{Kind, Snapshot},
    PathKey, Result,
};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const GROUPS: usize = 6;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUsage {
    totals: [u64; GROUPS],
    before: Option<[u64; GROUPS]>,
    folders: Vec<Folder>,
    partial: bool,
}

#[derive(Serialize)]
pub struct Folder {
    path: PathKey,
    size: u64,
    before: Option<u64>,
}

/// Rules are ordered by category. Bare names match directories, *.ext matches files.
pub fn report(
    current: &Snapshot,
    baseline: Option<&Snapshot>,
    rules: &[String; GROUPS - 1],
    progress: &Progress,
) -> Result<ProjectUsage> {
    let mut names = HashMap::new();
    let mut extensions = HashMap::new();
    for (index, rule) in rules.iter().enumerate() {
        for pattern in rule
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase)
        {
            if let Some(extension) = pattern.strip_prefix("*.") {
                extensions.entry(extension.to_owned()).or_insert(index);
            } else {
                names.entry(pattern).or_insert(index);
            }
        }
    }
    let classify = |snapshot: &Snapshot| -> Result<([u64; GROUPS], HashMap<PathBuf, u64>)> {
        let mut totals = [0; GROUPS];
        let mut folders = HashMap::new();
        let mut stack = Vec::<(usize, PathBuf, Option<usize>)>::new();
        let mut at = 1;
        while let Some(item) = snapshot.nodes.get(at) {
            progress.check()?;
            while stack.last().is_some_and(|(end, _, _)| at >= *end) {
                stack.pop();
            }
            let (parent, inherited) = stack
                .last()
                .map_or((snapshot.root.as_path(), None), |(_, dir, category)| {
                    (dir.as_path(), *category)
                });
            if item.kind == Kind::Dir {
                let dir = parent.join(&item.name);
                let category = names
                    .get(&item.name.to_string_lossy().to_lowercase())
                    .copied()
                    .or(inherited);
                folders.insert(dir.clone(), item.size);
                if item.below > 0 {
                    stack.push((at + item.below as usize + 1, dir, category));
                }
            } else if item.kind == Kind::File {
                let category = inherited
                    .or_else(|| {
                        Path::new(&item.name)
                            .extension()
                            .and_then(|e| extensions.get(&e.to_string_lossy().to_lowercase()))
                            .copied()
                    })
                    .unwrap_or(GROUPS - 1);
                totals[category] += item.size;
            }
            at += 1;
        }
        Ok((totals, folders))
    };
    let (totals, folders) = classify(current)?;
    let (previous, mut before) = match baseline.map(classify).transpose()? {
        Some((totals, folders)) => (Some(totals), folders),
        None => (None, HashMap::new()),
    };
    let mut changes: Vec<_> = folders
        .into_iter()
        .map(|(path, size)| Folder {
            before: previous.map(|_| before.remove(&path).unwrap_or(0)),
            path: PathKey(path),
            size,
        })
        .collect();
    changes.extend(before.into_iter().map(|(path, size)| Folder {
        path: PathKey(path),
        size: 0,
        before: Some(size),
    }));
    changes.sort_unstable_by(|a, b| {
        let order = |f: &Folder| f.before.map_or(f.size, |before| f.size.abs_diff(before));
        order(b)
            .cmp(&order(a))
            .then_with(|| a.path.0.cmp(&b.path.0))
    });
    changes.truncate(20);
    Ok(ProjectUsage {
        totals,
        before: previous,
        folders: changes,
        partial: std::iter::once(current)
            .chain(baseline)
            .any(|snap| snap.nodes.first().is_some_and(|root| root.incomplete)),
    })
}
