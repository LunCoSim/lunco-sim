//! Files listed as the directories they are in.

use std::{
    collections::BTreeMap,
    path::{Component, Path},
};

use lunco_ui::TreeRow;

struct Directory<T> {
    files: Vec<T>,
    inside: BTreeMap<String, Directory<T>>,
}

impl<T> Default for Directory<T> {
    fn default() -> Self {
        Self {
            files: Vec::new(),
            inside: BTreeMap::new(),
        }
    }
}

/// Push a row for each file and each directory around one, first the directories
/// of a directory and then its files. `directory` is given the relative path of a
/// directory with `/` between its parts.
pub(crate) fn push_rows<T>(
    rows: &mut Vec<TreeRow>,
    depth: usize,
    files: impl IntoIterator<Item = (impl AsRef<Path>, T)>,
    directory: impl Fn(&str, usize, &str) -> TreeRow,
    file: impl Fn(&T, usize, &str) -> TreeRow,
) {
    let mut files: Vec<_> = files.into_iter().collect();
    files.sort_by(|(a, _), (b, _)| a.as_ref().cmp(b.as_ref()));
    let mut root = Directory::default();
    for (path, leaf) in files {
        let mut names: Vec<_> = path
            .as_ref()
            .components()
            .filter_map(|part| match part {
                Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        let Some(name) = names.pop() else {
            continue;
        };
        let mut current = &mut root;
        for name in names {
            current = current.inside.entry(name).or_default();
        }
        current.files.push((name, leaf));
    }
    push_directory(rows, &root, "", depth, &directory, &file);
}

fn push_directory<T>(
    rows: &mut Vec<TreeRow>,
    current: &Directory<(String, T)>,
    path: &str,
    depth: usize,
    directory: &impl Fn(&str, usize, &str) -> TreeRow,
    file: &impl Fn(&T, usize, &str) -> TreeRow,
) {
    for (name, inside) in &current.inside {
        let path = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}/{name}")
        };
        rows.push(directory(&path, depth, name));
        push_directory(rows, inside, &path, depth + 1, directory, file);
    }
    for (name, leaf) in &current.files {
        rows.push(file(leaf, depth, name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directories_come_before_files_at_each_depth() {
        let mut rows = Vec::new();
        push_rows(
            &mut rows,
            1,
            ["z.usda", "models/tank.mo", "models/hot/plate.mo", "a.usda"].map(|path| (path, path)),
            |path, depth, name| TreeRow::branch(format!("dir:{path}"), depth, name),
            |path, depth, name| TreeRow::leaf(*path, depth, name),
        );
        let shown: Vec<_> = rows
            .iter()
            .map(|row| (row.key.as_str(), row.depth))
            .collect();
        assert_eq!(
            shown,
            [
                ("dir:models", 1),
                ("dir:models/hot", 2),
                ("models/hot/plate.mo", 3),
                ("models/tank.mo", 2),
                ("a.usda", 1),
                ("z.usda", 1),
            ]
        );
    }
}
