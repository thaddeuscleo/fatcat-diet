use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Size,
    Age,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    pub key: SortKey,
    pub desc: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            key: SortKey::Size,
            desc: true,
        }
    }
}

impl Sort {
    /// Same key flips direction. A new key starts at size/age desc or name asc.
    pub fn press(self, key: SortKey) -> Self {
        if self.key == key {
            Self {
                key,
                desc: !self.desc,
            }
        } else {
            Self {
                key,
                desc: key != SortKey::Name,
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetState {
    Measuring,
    Missing,
    Error,
    Ready {
        bytes: u64,
        mtime: Option<SystemTime>,
    },
}

impl TargetState {
    /// `None` while the walk has not finished. Missing and error are known zeros.
    pub fn known_bytes(&self) -> Option<u64> {
        match self {
            Self::Measuring => None,
            Self::Missing | Self::Error => Some(0),
            Self::Ready { bytes, .. } => Some(*bytes),
        }
    }

    pub fn mtime(&self) -> Option<SystemTime> {
        match self {
            Self::Ready { mtime, .. } => *mtime,
            _ => None,
        }
    }

    pub fn can_clean(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }
}

#[derive(Debug, Clone)]
pub struct Child {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub mtime: Option<SystemTime>,
    /// Symlink or not a directory. Shown, never deleted.
    pub undeletable: bool,
}

#[derive(Debug, Clone)]
pub struct Project {
    pub name: String,
    pub path: PathBuf,
    pub state: TargetState,
    pub marked: bool,
    pub children: Vec<Child>,
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut val = bytes as f64;
    let mut unit = 0;
    while val >= 1024.0 && unit < UNITS.len() - 1 {
        val /= 1024.0;
        unit += 1;
    }
    if val < 10.0 {
        format!("{val:.1} {}", UNITS[unit])
    } else {
        format!("{val:.0} {}", UNITS[unit])
    }
}

pub fn format_age(mtime: SystemTime, now: SystemTime) -> String {
    let secs = now
        .duration_since(mtime)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    if secs < 60 {
        return format!("{secs}s");
    }
    let mins = secs / 60;
    if mins < 60 {
        return format!("{mins}m");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours}h");
    }
    let days = hours / 24;
    if days < 365 {
        return format!("{days}d");
    }
    format!("{}y", days / 365)
}

pub fn size_text(state: &TargetState) -> String {
    match state {
        TargetState::Measuring => "…".to_string(),
        TargetState::Missing | TargetState::Error => "—".to_string(),
        TargetState::Ready { bytes, .. } => format_size(*bytes),
    }
}

pub fn age_text(mtime: Option<SystemTime>, now: SystemTime) -> String {
    match mtime {
        Some(t) => format_age(t, now),
        None => "—".to_string(),
    }
}

pub fn matches_query(name: &str, path: &Path, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let q = query.to_lowercase();
    name.to_lowercase().contains(&q) || path.to_string_lossy().to_lowercase().contains(&q)
}

pub fn visible_project_indices(projects: &[Project], query: &str, sort: Sort) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..projects.len())
        .filter(|&i| matches_query(&projects[i].name, &projects[i].path, query))
        .collect();
    idx.sort_by(|&a, &b| cmp_project(&projects[a], &projects[b], sort));
    idx
}

pub fn visible_child_indices(children: &[Child], query: &str, sort: Sort) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..children.len())
        .filter(|&i| matches_query(&children[i].name, &children[i].path, query))
        .collect();
    idx.sort_by(|&a, &b| cmp_child(&children[a], &children[b], sort));
    idx
}

/// Where the list is looking. `Top` is the virtual list of scan roots.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Folder {
    Top,
    Dir(PathBuf),
}

/// One row in the current folder. Built from projects already scanned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderRow {
    pub name: String,
    pub path: PathBuf,
    /// Set when this path is itself a project. Aggregate folders leave this empty.
    pub project: Option<usize>,
    pub bytes: u64,
    pub known: bool,
    pub mtime: Option<SystemTime>,
    pub error: bool,
    /// Enter descends. A leaf project opens `target/` instead.
    pub descend: bool,
}

impl FolderRow {
    pub fn size_label(&self) -> String {
        if !self.known {
            "\u{2026}".to_string()
        } else if self.bytes == 0 {
            "\u{2014}".to_string()
        } else {
            format_size(self.bytes)
        }
    }

    pub fn is_dim(&self) -> bool {
        !self.known || self.bytes == 0
    }
}

pub fn start_folder(roots: &[PathBuf]) -> Folder {
    if roots.len() == 1 {
        Folder::Dir(roots[0].clone())
    } else {
        Folder::Top
    }
}

/// Parent project or scan root. Skips directories with no `Cargo.toml`.
pub fn parent_folder(roots: &[PathBuf], projects: &[Project], folder: &Folder) -> Option<Folder> {
    let Folder::Dir(path) = folder else {
        return None;
    };
    if roots.len() == 1 && roots[0] == *path {
        return None;
    }
    if roots.len() > 1 && roots.iter().any(|root| root == path) {
        return Some(Folder::Top);
    }
    let mut cur = path.parent()?;
    loop {
        if projects.iter().any(|project| project.path == cur) {
            return Some(Folder::Dir(cur.to_path_buf()));
        }
        if roots.iter().any(|root| root == cur) {
            return if roots.len() > 1 {
                Some(Folder::Top)
            } else {
                Some(Folder::Dir(cur.to_path_buf()))
            };
        }
        if !roots.iter().any(|root| cur.starts_with(root)) {
            return None;
        }
        cur = cur.parent()?;
    }
}

/// Nearest ancestor project or scan root that lists `project`. Stays inside the roots.
pub fn folder_containing(roots: &[PathBuf], projects: &[Project], project: &Path) -> Folder {
    if roots.iter().any(|root| root == project) {
        return if roots.len() > 1 {
            Folder::Top
        } else {
            Folder::Dir(project.to_path_buf())
        };
    }
    let mut cur = project.parent();
    while let Some(path) = cur {
        if projects.iter().any(|row| row.path == path) || roots.iter().any(|root| root == path) {
            return Folder::Dir(path.to_path_buf());
        }
        if !roots.iter().any(|root| path.starts_with(root)) {
            break;
        }
        cur = path.parent();
    }
    start_folder(roots)
}

pub fn cursor_index(rows: &[FolderRow], saved: Option<&Path>) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    saved
        .and_then(|path| rows.iter().position(|row| row.path == path))
        .or(Some(0))
}

pub fn folder_rows(
    projects: &[Project],
    roots: &[PathBuf],
    folder: &Folder,
    query: &str,
    sort: Sort,
) -> Vec<FolderRow> {
    let mut rows = match folder {
        Folder::Top => projects
            .iter()
            .enumerate()
            .filter(|(_, project)| {
                roots.iter().any(|root| project.path.starts_with(root))
                    && !projects.iter().any(|other| {
                        other.path != project.path && project.path.starts_with(&other.path)
                    })
            })
            .map(|(i, project)| {
                let mut row = project_row(projects, i, has_nested(projects, &project.path));
                row.name = project.path.display().to_string();
                if row.descend {
                    row.name.push('/');
                }
                row
            })
            .collect(),
        Folder::Dir(cwd) => rows_in_dir(projects, cwd),
    };
    rows.retain(|row| {
        let bare = row.name.trim_end_matches('/');
        matches_query(bare, &row.path, query) || matches_query(&row.name, &row.path, query)
    });
    rows.sort_by(|a, b| cmp_folder(a, b, sort));
    rows
}

fn rows_in_dir(projects: &[Project], cwd: &Path) -> Vec<FolderRow> {
    let mut rows = Vec::new();
    if let Some(i) = projects.iter().position(|project| project.path == cwd) {
        rows.push(project_row(projects, i, false));
    }
    for (i, project) in projects.iter().enumerate() {
        if project.path == cwd || !project.path.starts_with(cwd) {
            continue;
        }
        let between = projects.iter().any(|other| {
            other.path != project.path
                && other.path != cwd
                && project.path.starts_with(&other.path)
                && other.path.starts_with(cwd)
        });
        if between {
            continue;
        }
        let mut row = project_row(projects, i, has_nested(projects, &project.path));
        if project.path.parent() != Some(cwd)
            && let Ok(rel) = project.path.strip_prefix(cwd) {
                row.name = rel.display().to_string();
            }
        if row.descend {
            row.name.push('/');
        }
        rows.push(row);
    }
    rows
}

fn has_nested(projects: &[Project], path: &Path) -> bool {
    projects
        .iter()
        .any(|project| project.path != path && project.path.starts_with(path))
}

fn project_row(projects: &[Project], index: usize, descend: bool) -> FolderRow {
    let project = &projects[index];
    let (bytes, known, mtime, error) = summarize(projects, &[index]);
    FolderRow {
        name: project.name.clone(),
        path: project.path.clone(),
        project: Some(index),
        bytes,
        known,
        mtime,
        error,
        descend,
    }
}

fn summarize(projects: &[Project], idxs: &[usize]) -> (u64, bool, Option<SystemTime>, bool) {
    let mut bytes = 0u64;
    let mut known = true;
    let mut mtime = None;
    let mut error = false;
    for &i in idxs {
        match &projects[i].state {
            TargetState::Measuring => known = false,
            TargetState::Error => error = true,
            TargetState::Missing => {}
            TargetState::Ready {
                bytes: n,
                mtime: t,
            } => {
                bytes = bytes.saturating_add(*n);
                if let Some(t) = *t
                    && mtime.is_none_or(|cur| t > cur) {
                        mtime = Some(t);
                    }
            }
        }
    }
    (bytes, known, mtime, error)
}

fn cmp_folder(a: &FolderRow, b: &FolderRow, sort: Sort) -> Ordering {
    let primary = match sort.key {
        SortKey::Name => cmp_name(&a.name, &b.name, sort.desc),
        SortKey::Size => cmp_opt(a.known.then_some(a.bytes), b.known.then_some(b.bytes), sort.desc),
        SortKey::Age => cmp_opt(a.mtime, b.mtime, sort.desc),
    };
    primary
        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        .then_with(|| a.path.cmp(&b.path))
}

fn cmp_project(a: &Project, b: &Project, sort: Sort) -> Ordering {
    let primary = match sort.key {
        SortKey::Name => cmp_name(&a.name, &b.name, sort.desc),
        SortKey::Size => cmp_opt(a.state.known_bytes(), b.state.known_bytes(), sort.desc),
        SortKey::Age => cmp_opt(a.state.mtime(), b.state.mtime(), sort.desc),
    };
    primary
        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        .then_with(|| a.path.cmp(&b.path))
}

fn cmp_child(a: &Child, b: &Child, sort: Sort) -> Ordering {
    let primary = match sort.key {
        SortKey::Name => cmp_name(&a.name, &b.name, sort.desc),
        SortKey::Size => cmp_opt(Some(a.bytes), Some(b.bytes), sort.desc),
        SortKey::Age => cmp_opt(a.mtime, b.mtime, sort.desc),
    };
    primary.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
}

fn cmp_name(a: &str, b: &str, desc: bool) -> Ordering {
    let ord = a.to_lowercase().cmp(&b.to_lowercase());
    if desc { ord.reverse() } else { ord }
}

/// `None` is unknown and always sorts last, both directions.
fn cmp_opt<T: Ord>(a: Option<T>, b: Option<T>, desc: bool) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => {
            let ord = a.cmp(&b);
            if desc { ord.reverse() } else { ord }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_size_boundaries() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1.0 KiB");
        assert_eq!(format_size(1536), "1.5 KiB");
        assert_eq!(format_size(10 * 1024), "10 KiB");
    }

    fn project(name: &str, path: &str, state: TargetState, marked: bool) -> Project {
        Project {
            name: name.to_string(),
            path: PathBuf::from(path),
            state,
            marked,
            children: Vec::new(),
        }
    }

    #[test]
    fn sort_size_desc_unknown_last_and_filter() {
        let projects = vec![
            project(
                "b",
                "/p/b",
                TargetState::Ready {
                    bytes: 10,
                    mtime: None,
                },
                true,
            ),
            project("a", "/p/a", TargetState::Measuring, false),
            project(
                "c",
                "/p/c",
                TargetState::Ready {
                    bytes: 50,
                    mtime: None,
                },
                false,
            ),
            project("d", "/other/d", TargetState::Missing, false),
        ];
        let names: Vec<_> = visible_project_indices(&projects, "", Sort::default())
            .into_iter()
            .map(|i| projects[i].name.as_str())
            .collect();
        assert_eq!(names, ["c", "b", "d", "a"]);

        let asc = Sort {
            key: SortKey::Size,
            desc: false,
        };
        let names: Vec<_> = visible_project_indices(&projects, "", asc)
            .into_iter()
            .map(|i| projects[i].name.as_str())
            .collect();
        assert_eq!(names, ["d", "b", "c", "a"]);

        let hit = visible_project_indices(&projects, "C", Sort::default());
        assert_eq!(hit.len(), 1);
        assert_eq!(projects[hit[0]].name, "c");

        let by_path = visible_project_indices(&projects, "other", Sort::default());
        assert_eq!(by_path.len(), 1);
        assert_eq!(projects[by_path[0]].name, "d");

        let hidden = visible_project_indices(&projects, "nope", Sort::default());
        assert!(hidden.is_empty());
        assert!(projects[0].marked, "filter must not clear marks");
    }

    #[test]
    fn folder_rows_group_sum_and_stop_at_root() {
        let root = PathBuf::from("/src");
        let other = PathBuf::from("/other");
        let projects = vec![
            project(
                "src",
                "/src",
                TargetState::Ready {
                    bytes: 5,
                    mtime: None,
                },
                false,
            ),
            project(
                "api",
                "/src/api",
                TargetState::Ready {
                    bytes: 20,
                    mtime: None,
                },
                false,
            ),
            project(
                "util",
                "/src/api/util",
                TargetState::Ready {
                    bytes: 7,
                    mtime: None,
                },
                false,
            ),
            project(
                "ui",
                "/src/web/ui",
                TargetState::Ready {
                    bytes: 3,
                    mtime: None,
                },
                false,
            ),
            project(
                "gone",
                "/src/gone",
                TargetState::Measuring,
                false,
            ),
            project(
                "x",
                "/other/x",
                TargetState::Ready {
                    bytes: 100,
                    mtime: None,
                },
                false,
            ),
        ];
        let rows = folder_rows(&projects, std::slice::from_ref(&root), &Folder::Dir(root.clone()), "", Sort::default());
        let names: Vec<_> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["api/", "src", "web/ui", "gone"]);
        let api = rows.iter().find(|row| row.name == "api/").unwrap();
        assert_eq!(api.bytes, 20);
        assert!(api.descend);
        assert_eq!(api.project, Some(1));
        let here = rows.iter().find(|row| row.name == "src").unwrap();
        assert_eq!(here.bytes, 5);
        assert!(!here.descend);
        assert!(rows.iter().all(|row| row.project.is_some()));
        assert!(rows.iter().find(|row| row.name == "gone").unwrap().size_label() == "\u{2026}");
        assert!(rows.iter().all(|row| !row.path.starts_with(&other)));

        let inside = folder_rows(
            &projects,
            std::slice::from_ref(&root),
            &Folder::Dir(PathBuf::from("/src/api")),
            "",
            Sort::default(),
        );
        assert_eq!(
            inside.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
            ["api", "util"]
        );
        assert_eq!(inside[0].bytes, 20);
        assert_eq!(inside[1].bytes, 7);

        let roots = [root.clone()];
        assert_eq!(
            parent_folder(&roots, &projects, &Folder::Dir(root.clone())),
            None
        );
        assert_eq!(
            parent_folder(
                &[root.clone(), other.clone()],
                &projects,
                &Folder::Dir(root.clone())
            ),
            Some(Folder::Top)
        );
        assert_eq!(
            parent_folder(&roots, &projects, &Folder::Dir(PathBuf::from("/src/api"))),
            Some(Folder::Dir(root.clone()))
        );
        assert_eq!(
            parent_folder(&roots, &projects, &Folder::Dir(PathBuf::from("/src/web/ui"))),
            Some(Folder::Dir(root.clone()))
        );
        assert_eq!(
            folder_containing(&roots, &projects, Path::new("/src/web/ui")),
            Folder::Dir(root.clone())
        );
        assert_eq!(
            cursor_index(&rows, Some(Path::new("/src/web/ui"))),
            rows.iter().position(|row| row.path == Path::new("/src/web/ui"))
        );
        assert_eq!(cursor_index(&rows, Some(Path::new("/missing"))), Some(0));
    }
}
