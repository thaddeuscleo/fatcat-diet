use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant, SystemTime};

use crate::model::{Child, Project, TargetState};

pub const CARGO_DIRS: &[&str] = &[
    "registry/cache",
    "registry/src",
    "registry/index",
    "git/checkouts",
    "git/db",
];

const SKIP_DIRS: &[&str] = &["target", ".git", "node_modules"];

#[derive(Debug, Clone)]
pub struct CargoDir {
    pub rel: String,
    pub path: PathBuf,
    pub bytes: u64,
}

#[derive(Debug, Clone)]
pub enum Expect {
    ProjectTarget { project: PathBuf },
    TargetChild { project: PathBuf },
    CargoDir { cargo_home: PathBuf },
}

#[derive(Debug, Clone)]
pub struct CleanJob {
    pub label: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub expect: Expect,
}

pub enum ScanMsg {
    Found(Project),
    Measured {
        path: PathBuf,
        state: TargetState,
        children: Vec<Child>,
    },
    Progress(PathBuf),
    Cargo(Vec<CargoDir>),
    Error(String),
    Done,
    Stopped,
}

pub enum CleanMsg {
    Cleaning(String),
    Removed(CleanJob),
    Failed { path: PathBuf, error: String },
    Finished { freed: u64 },
}

pub fn cargo_home() -> PathBuf {
    if let Ok(p) = std::env::var("CARGO_HOME")
        && !p.is_empty() {
            return PathBuf::from(p);
        }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".cargo");
    }
    PathBuf::from(".cargo")
}

pub fn run_scan(
    roots: &[PathBuf],
    cargo_home: Option<&Path>,
    stop: &AtomicBool,
    current_gen: &AtomicU64,
    generation: u64,
    tx: &Sender<ScanMsg>,
) {
    // shortcut: target walks are sequential; parallelize per project if large scans feel slow.
    let mut ctx = Ctx {
        stop,
        current_gen,
        generation,
        tx,
        last_progress: Instant::now() - Duration::from_secs(1),
    };
    for root in roots {
        if !ctx.alive() {
            let _ = tx.send(ScanMsg::Stopped);
            return;
        }
        if !walk(root, &mut ctx) {
            let _ = tx.send(ScanMsg::Stopped);
            return;
        }
    }
    if let Some(home) = cargo_home {
        if !ctx.alive() {
            let _ = tx.send(ScanMsg::Stopped);
            return;
        }
        if !measure_cargo(home, &mut ctx) {
            let _ = tx.send(ScanMsg::Stopped);
            return;
        }
    }
    let _ = tx.send(if ctx.alive() {
        ScanMsg::Done
    } else {
        ScanMsg::Stopped
    });
}

struct Ctx<'a> {
    stop: &'a AtomicBool,
    current_gen: &'a AtomicU64,
    generation: u64,
    tx: &'a Sender<ScanMsg>,
    last_progress: Instant,
}

impl Ctx<'_> {
    fn alive(&self) -> bool {
        !self.stop.load(Ordering::Relaxed)
            && self.current_gen.load(Ordering::Relaxed) == self.generation
    }

    fn send(&self, msg: ScanMsg) -> bool {
        self.tx.send(msg).is_ok()
    }

    /// Coalesce: the UI only keeps the latest path. Throttle so a big target cannot fill the channel.
    fn progress(&mut self, path: &Path) {
        let now = Instant::now();
        if now.duration_since(self.last_progress) < Duration::from_millis(50) {
            return;
        }
        self.last_progress = now;
        let _ = self.tx.send(ScanMsg::Progress(path.to_path_buf()));
    }
}

fn walk(dir: &Path, ctx: &mut Ctx) -> bool {
    if !ctx.alive() {
        return false;
    }
    ctx.progress(dir);
    if dir.join("Cargo.toml").is_file() {
        let name = dir
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| dir.display().to_string());
        if !ctx.send(ScanMsg::Found(Project {
            name,
            path: dir.to_path_buf(),
            state: TargetState::Measuring,
            marked: false,
            children: Vec::new(),
        })) {
            return false;
        }
        match measure_target(dir, ctx) {
            Control::Stop => return false,
            Control::Done(state, children) => {
                if !ctx.send(ScanMsg::Measured {
                    path: dir.to_path_buf(),
                    state,
                    children,
                }) {
                    return false;
                }
            }
        }
    }
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) => {
            let _ = ctx.send(ScanMsg::Error(format!(
                "cannot read {}: {err}",
                dir.display()
            )));
            return true;
        }
    };
    for entry in rd {
        if !ctx.alive() {
            return false;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                let _ = ctx.send(ScanMsg::Error(format!(
                    "cannot read {}: {err}",
                    dir.display()
                )));
                continue;
            }
        };
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(err) => {
                let _ = ctx.send(ScanMsg::Error(format!(
                    "cannot read {}: {err}",
                    entry.path().display()
                )));
                continue;
            }
        };
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let name = entry.file_name();
        if SKIP_DIRS.iter().any(|skip| name == *skip) {
            continue;
        }
        if !walk(&entry.path(), ctx) {
            return false;
        }
    }
    true
}

enum Control {
    Stop,
    Done(TargetState, Vec<Child>),
}

fn measure_target(project: &Path, ctx: &mut Ctx) -> Control {
    let target = project.join("target");
    let meta = match std::fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Control::Done(TargetState::Missing, Vec::new());
        }
        Err(_) => return Control::Done(TargetState::Error, Vec::new()),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Control::Done(TargetState::Error, Vec::new());
    }
    match allocated(&target, true, ctx) {
        Alloc::Stop => Control::Stop,
        Alloc::Fail => Control::Done(TargetState::Error, Vec::new()),
        Alloc::Ok(stat) => Control::Done(
            TargetState::Ready {
                bytes: stat.bytes,
                mtime: stat.mtime,
            },
            stat.children,
        ),
    }
}

struct Stat {
    bytes: u64,
    mtime: Option<SystemTime>,
    children: Vec<Child>,
}

enum Alloc {
    Stop,
    Fail,
    Ok(Stat),
}

fn allocated(path: &Path, top: bool, ctx: &mut Ctx) -> Alloc {
    if !ctx.alive() {
        return Alloc::Stop;
    }
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(_) => return Alloc::Fail,
    };
    use std::os::unix::fs::MetadataExt;
    let own = meta.blocks().saturating_mul(512);
    let mtime = meta.modified().ok();
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Alloc::Ok(Stat {
            bytes: own,
            mtime,
            children: Vec::new(),
        });
    }
    ctx.progress(path);
    let rd = match std::fs::read_dir(path) {
        Ok(rd) => rd,
        Err(_) if top => return Alloc::Fail,
        Err(_) => {
            return Alloc::Ok(Stat {
                bytes: own,
                mtime,
                children: Vec::new(),
            });
        }
    };
    let mut bytes = own;
    let mut newest = mtime;
    let mut children = Vec::new();
    for entry in rd {
        if !ctx.alive() {
            return Alloc::Stop;
        }
        let Ok(entry) = entry else {
            continue;
        };
        let child_path = entry.path();
        match allocated(&child_path, false, ctx) {
            Alloc::Stop => return Alloc::Stop,
            Alloc::Fail => continue,
            Alloc::Ok(sub) => {
                bytes = bytes.saturating_add(sub.bytes);
                newest = newer(newest, sub.mtime);
                if top {
                    children.push(Child {
                        name: entry.file_name().to_string_lossy().into_owned(),
                        path: child_path.clone(),
                        bytes: sub.bytes,
                        mtime: sub.mtime,
                        undeletable: !is_real_dir(&child_path),
                    });
                }
            }
        }
    }
    Alloc::Ok(Stat {
        bytes,
        mtime: newest,
        children,
    })
}

fn newer(a: Option<SystemTime>, b: Option<SystemTime>) -> Option<SystemTime> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, b) => b,
    }
}

fn measure_cargo(home: &Path, ctx: &mut Ctx) -> bool {
    let mut dirs = Vec::new();
    for rel in CARGO_DIRS {
        if !ctx.alive() {
            return false;
        }
        let path = home.join(rel);
        if !cargo_dir_allowed(&path, home) {
            continue;
        }
        match allocated(&path, false, ctx) {
            Alloc::Stop => return false,
            Alloc::Fail => continue,
            Alloc::Ok(stat) => dirs.push(CargoDir {
                rel: (*rel).to_string(),
                path,
                bytes: stat.bytes,
            }),
        }
    }
    ctx.send(ScanMsg::Cargo(dirs))
}

pub fn collect_projects(roots: &[PathBuf]) -> (Vec<Project>, Vec<String>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let stop = AtomicBool::new(false);
    let generation = AtomicU64::new(1);
    run_scan(roots, None, &stop, &generation, 1, &tx);
    drop(tx);
    let mut projects = Vec::new();
    let mut errors = Vec::new();
    while let Ok(msg) = rx.recv() {
        match msg {
            ScanMsg::Found(project) => projects.push(project),
            ScanMsg::Measured {
                path,
                state,
                children,
            } => {
                if let Some(project) = projects.iter_mut().find(|project| project.path == path) {
                    project.state = state;
                    project.children = children;
                }
            }
            ScanMsg::Error(err) => errors.push(err),
            ScanMsg::Done | ScanMsg::Stopped => break,
            ScanMsg::Progress(_) | ScanMsg::Cargo(_) => {}
        }
    }
    (projects, errors)
}

fn lexical(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => return None,
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}

pub fn is_real_dir(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => meta.is_dir() && !meta.file_type().is_symlink(),
        Err(_) => false,
    }
}

fn chain_real(start: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(start) else {
        return false;
    };
    let mut cur = start.to_path_buf();
    for component in rel.components() {
        cur.push(component);
        if symlink_at(&cur) {
            return false;
        }
    }
    true
}

fn symlink_at(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

pub fn project_target_allowed(path: &Path, project: &Path) -> bool {
    let (Some(path), Some(project)) = (lexical(path), lexical(project)) else {
        return false;
    };
    if path != project.join("target") || !chain_real(&project, &path) || !is_real_dir(&path) {
        return false;
    }
    project.join("Cargo.toml").is_file()
}

pub fn target_child_allowed(path: &Path, project: &Path) -> bool {
    let (Some(path), Some(project)) = (lexical(path), lexical(project)) else {
        return false;
    };
    let target = project.join("target");
    if path.parent() != Some(target.as_path()) {
        return false;
    }
    chain_real(&project, &path) && is_real_dir(&target) && is_real_dir(&path)
}

pub fn cargo_dir_allowed(path: &Path, cargo_home: &Path) -> bool {
    let (Some(path), Some(home)) = (lexical(path), lexical(cargo_home)) else {
        return false;
    };
    if !CARGO_DIRS.iter().any(|rel| path == home.join(rel)) {
        return false;
    }
    chain_real(&home, &path) && is_real_dir(&path)
}

pub fn job_allowed(job: &CleanJob) -> bool {
    match &job.expect {
        Expect::ProjectTarget { project } => project_target_allowed(&job.path, project),
        Expect::TargetChild { project } => target_child_allowed(&job.path, project),
        Expect::CargoDir { cargo_home } => cargo_dir_allowed(&job.path, cargo_home),
    }
}

pub fn delete_checked(job: &CleanJob) -> Result<(), String> {
    if !job_allowed(job) {
        return Err(format!("refused to delete {}", job.path.display()));
    }
    std::fs::remove_dir_all(&job.path).map_err(|err: io::Error| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Tmp(PathBuf);

    impl Tmp {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "fatcat-diet-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn discovery_nested_skips_target_git_and_flags_symlink() {
        let tmp = Tmp::new("disc");
        let root = tmp.0.join("scan");
        std::fs::create_dir_all(root.join("ws/member")).unwrap();
        std::fs::create_dir_all(root.join("ws/target/hidden")).unwrap();
        std::fs::create_dir_all(root.join("ws/.git/hidden")).unwrap();
        std::fs::create_dir_all(root.join("ws/node_modules/hidden")).unwrap();
        std::fs::write(root.join("ws/Cargo.toml"), "[package]\nname=\"ws\"\n").unwrap();
        std::fs::write(root.join("ws/member/Cargo.toml"), "").unwrap();
        std::fs::write(root.join("ws/target/hidden/Cargo.toml"), "").unwrap();
        std::fs::write(root.join("ws/.git/hidden/Cargo.toml"), "").unwrap();
        std::fs::write(root.join("ws/node_modules/hidden/Cargo.toml"), "").unwrap();

        let outside = tmp.0.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("Cargo.toml"), "").unwrap();
        symlink(&outside, root.join("ws/skip-link")).unwrap();

        std::fs::create_dir_all(root.join("broken")).unwrap();
        std::fs::write(root.join("broken/Cargo.toml"), "").unwrap();
        std::fs::create_dir_all(root.join("link-dest")).unwrap();
        symlink(root.join("link-dest"), root.join("broken/target")).unwrap();

        let (projects, _errors) = collect_projects(&[root]);
        let names: Vec<_> = projects.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"ws"), "{names:?}");
        assert!(names.contains(&"member"), "{names:?}");
        assert!(names.contains(&"broken"), "{names:?}");
        assert!(!names.contains(&"hidden"), "{names:?}");
        assert!(!names.contains(&"elsewhere"), "{names:?}");

        let broken = projects.iter().find(|p| p.name == "broken").unwrap();
        assert!(matches!(broken.state, TargetState::Error));
        let ws = projects.iter().find(|p| p.name == "ws").unwrap();
        assert!(matches!(ws.state, TargetState::Ready { .. }));
        let member = projects.iter().find(|p| p.name == "member").unwrap();
        assert!(matches!(member.state, TargetState::Missing));
    }

    #[test]
    fn delete_path_check_rejects_dotdot_symlink_and_outside() {
        let tmp = Tmp::new("del");
        let root = tmp.0.join("proj");
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        symlink(root.join("src"), root.join("target/link")).unwrap();

        assert!(project_target_allowed(&root.join("target"), &root));
        assert!(target_child_allowed(&root.join("target/debug"), &root));
        assert!(!target_child_allowed(&root.join("target/link"), &root));
        assert!(!target_child_allowed(
            &root.join("target/debug/deps"),
            &root
        ));
        assert!(!project_target_allowed(
            &root.join("target").join("..").join("target"),
            &root
        ));
        assert!(!target_child_allowed(
            &root.join("target").join("..").join("target").join("debug"),
            &root
        ));
        assert!(!project_target_allowed(&root.join("src"), &root));
        assert!(!target_child_allowed(&root.join("src"), &root));
        assert!(!project_target_allowed(&root.join("target/debug"), &root));

        let linked = tmp.0.join("linked");
        std::fs::create_dir_all(&linked).unwrap();
        std::fs::write(linked.join("Cargo.toml"), "").unwrap();
        symlink(root.join("target"), linked.join("target")).unwrap();
        assert!(!project_target_allowed(&linked.join("target"), &linked));

        let home = tmp.0.join("cargo");
        std::fs::create_dir_all(home.join("registry/cache")).unwrap();
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::create_dir_all(home.join("git")).unwrap();
        symlink(home.join("registry/cache"), home.join("git/db")).unwrap();
        assert!(cargo_dir_allowed(&home.join("registry/cache"), &home));
        assert!(!cargo_dir_allowed(&home.join("git/db"), &home));
        assert!(!cargo_dir_allowed(&home.join("bin"), &home));
        assert!(!cargo_dir_allowed(
            &home
                .join("registry")
                .join("..")
                .join("registry")
                .join("cache"),
            &home
        ));
        assert!(!cargo_dir_allowed(&home.join("config.toml"), &home));
    }
}
