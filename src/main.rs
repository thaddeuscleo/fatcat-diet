mod model;
mod scan;
mod ui;

use std::collections::HashMap;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, SystemTime};

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::widgets::TableState;

use model::{
    Folder, FolderRow, Project, Sort, SortKey, TargetState, age_text, folder_containing,
    folder_rows, format_size, parent_folder, size_text, start_folder, visible_child_indices,
    visible_project_indices,
};
use scan::{
    CleanJob, CleanMsg, Expect, ScanMsg, cargo_dir_allowed, cargo_home, collect_projects,
    delete_checked, job_allowed,
};

const USAGE: &str = "\
fatcat-diet [DIR]...
fatcat-diet --no-delete [DIR]...

Find Rust projects and free disk by deleting rebuildable target/ directories.

  --no-delete   scan and browse; disable deletion
  -h, --help    show this help
";

enum Cli {
    Help,
    Run {
        roots: Vec<PathBuf>,
        no_delete: bool,
    },
}

pub(crate) struct Notice {
    pub text: String,
    pub error: bool,
}

pub(crate) enum View {
    List,
    Detail { path: PathBuf },
}

pub(crate) enum Modal {
    None,
    Help,
    Confirm { intro: String, jobs: Vec<CleanJob> },
}

pub(crate) struct App {
    pub roots: Vec<PathBuf>,
    pub no_delete: bool,
    pub cargo_home: PathBuf,
    pub projects: Vec<Project>,
    pub cargo: Option<Vec<scan::CargoDir>>,
    pub sort: Sort,
    pub detail_sort: Sort,
    pub filter: String,
    pub filter_editing: bool,
    pub view: View,
    pub folder: Folder,
    pub folder_cursor: HashMap<Folder, PathBuf>,
    pub modal: Modal,
    pub list_state: TableState,
    pub detail_state: TableState,
    pub selected_path: Option<PathBuf>,
    pub scanning: bool,
    pub progress: String,
    pub spinner: usize,
    pub notice: Option<Notice>,
    pub cleaning: bool,
    generation: u64,
}

impl App {
    pub(crate) fn new(roots: Vec<PathBuf>, no_delete: bool) -> Self {
        let folder = start_folder(&roots);
        Self {
            roots,
            no_delete,
            cargo_home: cargo_home(),
            projects: Vec::new(),
            cargo: None,
            sort: Sort::default(),
            detail_sort: Sort::default(),
            filter: String::new(),
            filter_editing: false,
            view: View::List,
            folder,
            folder_cursor: HashMap::new(),
            modal: Modal::None,
            list_state: TableState::default(),
            detail_state: TableState::default(),
            selected_path: None,
            scanning: false,
            progress: String::new(),
            spinner: 0,
            notice: None,
            cleaning: false,
            generation: 0,
        }
    }
}

struct Runtime {
    app: App,
    scan_rx: Option<(u64, Receiver<ScanMsg>)>,
    scan_stop: Option<Arc<AtomicBool>>,
    current_gen: Arc<AtomicU64>,
    clean_rx: Option<Receiver<CleanMsg>>,
}

enum Move {
    Prev,
    Next,
    First,
    Last,
}

fn main() {
    match parse_args() {
        Err(msg) => {
            eprintln!("fatcat-diet: {msg}");
            eprint!("{USAGE}");
            std::process::exit(2);
        }
        Ok(Cli::Help) => print!("{USAGE}"),
        Ok(Cli::Run { roots, no_delete }) => {
            if !io::stdout().is_terminal() {
                plain(&roots);
                return;
            }
            if let Err(err) = tui(roots, no_delete) {
                eprintln!("fatcat-diet: {err}");
                std::process::exit(1);
            }
        }
    }
}

fn parse_args() -> Result<Cli, String> {
    let mut help = false;
    let mut no_delete = false;
    let mut dirs = Vec::new();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "-h" | "--help" => help = true,
            "--no-delete" => no_delete = true,
            flag if flag.starts_with('-') => return Err(format!("unknown flag: {flag}")),
            dir => dirs.push(PathBuf::from(dir)),
        }
    }
    if help {
        return Ok(Cli::Help);
    }
    Ok(Cli::Run {
        roots: prepare_roots(dirs)?,
        no_delete,
    })
}

fn prepare_roots(dirs: Vec<PathBuf>) -> Result<Vec<PathBuf>, String> {
    let dirs = if dirs.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        dirs
    };
    let mut roots = Vec::new();
    for dir in dirs {
        let canon = std::fs::canonicalize(&dir)
            .map_err(|err| format!("cannot open {}: {err}", dir.display()))?;
        if !canon.is_dir() {
            return Err(format!("{} is not a directory", dir.display()));
        }
        roots.push(canon);
    }
    for (i, left) in roots.iter().enumerate() {
        for right in roots.iter().skip(i + 1) {
            if left == right {
                return Err(format!("{} given twice", left.display()));
            }
            if left.starts_with(right) {
                return Err(format!(
                    "{} is inside {}; refusing to scan both",
                    left.display(),
                    right.display()
                ));
            }
            if right.starts_with(left) {
                return Err(format!(
                    "{} is inside {}; refusing to scan both",
                    right.display(),
                    left.display()
                ));
            }
        }
    }
    Ok(roots)
}

fn plain(roots: &[PathBuf]) {
    let (projects, errors) = collect_projects(roots);
    for err in &errors {
        eprintln!("fatcat-diet: {err}");
    }
    let now = SystemTime::now();
    let idx = visible_project_indices(&projects, "", Sort::default());
    let name_w = idx
        .iter()
        .map(|&i| projects[i].name.len())
        .max()
        .unwrap_or(7)
        .max(7);
    println!(
        "{:<10} {:<5} {:<name_w$} PATH",
        "TARGET", "AGE", "PROJECT",
    );
    for i in idx {
        let project = &projects[i];
        if matches!(project.state, TargetState::Error) {
            eprintln!(
                "fatcat-diet: target is a symlink or unreadable: {}",
                project.path.join("target").display()
            );
        }
        println!(
            "{:<10} {:<5} {:<name_w$} {}",
            size_text(&project.state),
            age_text(project.state.mtime(), now),
            project.name,
            project.path.display(),
        );
    }
}

fn tui(roots: Vec<PathBuf>, no_delete: bool) -> io::Result<()> {
    let mut terminal = ratatui::try_init()?;
    let mut rt = Runtime {
        app: App::new(roots, no_delete),
        scan_rx: None,
        scan_stop: None,
        current_gen: Arc::new(AtomicU64::new(0)),
        clean_rx: None,
    };
    start_scan(&mut rt);
    let result = event_loop(&mut terminal, &mut rt);
    ratatui::restore();
    if result.as_ref().is_ok_and(|quit| *quit) {
        if let Some(stop) = &rt.scan_stop {
            stop.store(true, Ordering::Relaxed);
        }
        // process::exit so a scan still inside one directory cannot block shutdown.
        std::process::exit(0);
    }
    result.map(|_| ())
}

fn event_loop(terminal: &mut ratatui::DefaultTerminal, rt: &mut Runtime) -> io::Result<bool> {
    loop {
        if rt.app.scanning {
            rt.app.spinner = (rt.app.spinner + 1) % 4;
        }
        terminal.draw(|frame| ui::draw(frame, &mut rt.app))?;
        drain_scan(rt);
        drain_clean(rt);
        if event::poll(Duration::from_millis(50))?
            && let Event::Key(key) = event::read()?
                && key.kind == KeyEventKind::Press && handle_key(rt, key) {
                    return Ok(true);
                }
    }
}

fn start_scan(rt: &mut Runtime) {
    rt.app.generation = rt.app.generation.wrapping_add(1);
    let generation = rt.app.generation;
    rt.current_gen.store(generation, Ordering::Relaxed);
    if let Some(stop) = rt.scan_stop.take() {
        stop.store(true, Ordering::Relaxed);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let roots = rt.app.roots.clone();
    let home = rt.app.cargo_home.clone();
    let stop_thread = Arc::clone(&stop);
    let current = Arc::clone(&rt.current_gen);
    thread::spawn(move || {
        scan::run_scan(&roots, Some(&home), &stop_thread, &current, generation, &tx);
    });
    rt.scan_stop = Some(stop);
    rt.scan_rx = Some((generation, rx));
    rt.app.scanning = true;
    rt.app.progress.clear();
}

fn drain_scan(rt: &mut Runtime) {
    let Some((generation, rx)) = rt.scan_rx.as_ref() else {
        return;
    };
    if *generation != rt.app.generation {
        return;
    }
    let generation = *generation;
    let mut msgs = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        msgs.push(msg);
    }
    for msg in msgs {
        if generation != rt.app.generation {
            return;
        }
        match msg {
            ScanMsg::Found(project) => rt.app.projects.push(project),
            ScanMsg::Measured {
                path,
                state,
                children,
            } => {
                if let Some(project) = rt
                    .app
                    .projects
                    .iter_mut()
                    .find(|project| project.path == path)
                {
                    project.state = state;
                    project.children = children;
                }
            }
            ScanMsg::Progress(path) => {
                if rt.app.scanning {
                    rt.app.progress = path.display().to_string();
                }
            }
            ScanMsg::Cargo(dirs) => rt.app.cargo = Some(dirs),
            ScanMsg::Error(_) => {}
            ScanMsg::Done | ScanMsg::Stopped => rt.app.scanning = false,
        }
    }
}

fn drain_clean(rt: &mut Runtime) {
    let Some(rx) = rt.clean_rx.as_ref() else {
        return;
    };
    let mut msgs = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        msgs.push(msg);
    }
    for msg in msgs {
        match msg {
            CleanMsg::Cleaning(name) => {
                rt.app.cleaning = true;
                set_notice(&mut rt.app, format!("cleaning {name}…"), false);
            }
            CleanMsg::Removed(job) => apply_removed(&mut rt.app, &job),
            CleanMsg::Failed { path, error } => {
                rt.app.cleaning = false;
                set_notice(
                    &mut rt.app,
                    format!("failed to delete {}: {error}", path.display()),
                    true,
                );
                rt.clean_rx = None;
            }
            CleanMsg::Finished { freed } => {
                rt.app.cleaning = false;
                set_notice(
                    &mut rt.app,
                    format!("deleted {}", format_size(freed)),
                    false,
                );
                rt.clean_rx = None;
            }
        }
    }
}

fn apply_removed(app: &mut App, job: &CleanJob) {
    match &job.expect {
        Expect::ProjectTarget { project } => {
            if let Some(row) = app.projects.iter_mut().find(|row| row.path == *project) {
                row.state = TargetState::Missing;
                row.children.clear();
                row.marked = false;
            }
        }
        Expect::TargetChild { project } => {
            if let Some(row) = app.projects.iter_mut().find(|row| row.path == *project) {
                row.children.retain(|child| child.path != job.path);
                if let TargetState::Ready { bytes, .. } = &mut row.state {
                    *bytes = bytes.saturating_sub(job.bytes);
                }
            }
        }
        Expect::CargoDir { .. } => {
            if let Some(dirs) = &mut app.cargo {
                dirs.retain(|dir| dir.path != job.path);
            }
        }
    }
}

fn handle_key(rt: &mut Runtime, key: KeyEvent) -> bool {
    if !matches!(rt.app.modal, Modal::None) {
        handle_modal(rt, &key);
        return false;
    }
    if is_ctrl_c(&key) {
        return true;
    }
    if rt.app.filter_editing {
        edit_filter(&mut rt.app, &key);
        return false;
    }
    match key.code {
        KeyCode::Char('q') => return true,
        KeyCode::Char('j') | KeyCode::Down => move_sel(&mut rt.app, Move::Next),
        KeyCode::Char('k') | KeyCode::Up => move_sel(&mut rt.app, Move::Prev),
        KeyCode::Char('g') | KeyCode::Home => move_sel(&mut rt.app, Move::First),
        KeyCode::Char('G') | KeyCode::End => move_sel(&mut rt.app, Move::Last),
        KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right => {
            if matches!(rt.app.view, View::List) {
                open_selected(&mut rt.app);
            }
        }
        KeyCode::Char('t') => {
            if matches!(rt.app.view, View::List) {
                open_target_key(&mut rt.app);
            }
        }
        KeyCode::Char('h') | KeyCode::Left | KeyCode::Backspace => go_back(&mut rt.app),
        KeyCode::Char(' ') => {
            if matches!(rt.app.view, View::List) {
                toggle_mark(&mut rt.app);
            }
        }
        KeyCode::Char('a') => {
            if matches!(rt.app.view, View::List) {
                toggle_visible(&mut rt.app);
            }
        }
        KeyCode::Char('d') => clean_cursor(rt),
        KeyCode::Char('C') => clean_cargo(rt),
        KeyCode::Char('n') => sort_press(&mut rt.app, SortKey::Name),
        KeyCode::Char('s') => sort_press(&mut rt.app, SortKey::Size),
        KeyCode::Char('m') => sort_press(&mut rt.app, SortKey::Age),
        KeyCode::Char('/') => {
            rt.app.filter.clear();
            rt.app.filter_editing = true;
        }
        KeyCode::Char('r') => {
            if !rt.app.cleaning {
                rescan(rt);
            }
        }
        KeyCode::Esc => {
            if let Some(stop) = &rt.scan_stop {
                stop.store(true, Ordering::Relaxed);
            }
        }
        KeyCode::Char('?') => rt.app.modal = Modal::Help,
        _ => {}
    }
    false
}

fn handle_modal(rt: &mut Runtime, key: &KeyEvent) {
    let confirm = matches!(rt.app.modal, Modal::Confirm { .. });
    if is_ctrl_c(key) || key.code == KeyCode::Esc || key.code == KeyCode::Char('q') {
        rt.app.modal = Modal::None;
        return;
    }
    if !confirm {
        if key.code == KeyCode::Char('?') {
            rt.app.modal = Modal::None;
        }
        return;
    }
    match key.code {
        KeyCode::Char('y') => confirm_yes(rt),
        KeyCode::Char('n') => rt.app.modal = Modal::None,
        _ => {}
    }
}

fn is_ctrl_c(key: &KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

fn edit_filter(app: &mut App, key: &KeyEvent) {
    match key.code {
        KeyCode::Enter => app.filter_editing = false,
        KeyCode::Esc => {
            app.filter.clear();
            app.filter_editing = false;
        }
        KeyCode::Backspace => {
            app.filter.pop();
        }
        KeyCode::Char(ch)
            if !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT) =>
        {
            app.filter.push(ch);
        }
        _ => {}
    }
}

fn current_rows(app: &App) -> Vec<FolderRow> {
    folder_rows(
        &app.projects,
        &app.roots,
        &app.folder,
        &app.filter,
        app.sort,
    )
}

fn selected_folder_row(app: &App) -> Option<FolderRow> {
    let rows = current_rows(app);
    let saved = app.folder_cursor.get(&app.folder).or(app.selected_path.as_ref());
    let index = saved.and_then(|path| rows.iter().position(|row| &row.path == path))?;
    rows.get(index).cloned()
}

fn remember(app: &mut App, path: PathBuf) {
    app.folder_cursor.insert(app.folder.clone(), path.clone());
    app.selected_path = Some(path);
}

fn move_sel(app: &mut App, how: Move) {
    match &app.view {
        View::List => {
            let rows = current_rows(app);
            let cur = app
                .folder_cursor
                .get(&app.folder)
                .or(app.selected_path.as_ref())
                .and_then(|path| rows.iter().position(|row| &row.path == path));
            let Some(next) = step(cur, rows.len(), how) else {
                app.list_state.select(None);
                return;
            };
            app.list_state.select(Some(next));
            remember(app, rows[next].path.clone());
        }
        View::Detail { path } => {
            let Some(project) = app.projects.iter().find(|project| &project.path == path) else {
                return;
            };
            let vis = visible_child_indices(&project.children, &app.filter, app.detail_sort);
            let Some(next) = step(app.detail_state.selected(), vis.len(), how) else {
                app.detail_state.select(None);
                return;
            };
            app.detail_state.select(Some(next));
        }
    }
}

fn step(selected: Option<usize>, len: usize, how: Move) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let cur = selected.unwrap_or(0).min(len - 1);
    Some(match how {
        Move::Prev => cur.saturating_sub(1),
        Move::Next => (cur + 1).min(len - 1),
        Move::First => 0,
        Move::Last => len - 1,
    })
}

fn open_selected(app: &mut App) {
    let Some(row) = selected_folder_row(app) else {
        return;
    };
    if row.descend {
        enter_folder(app, row.path);
    } else if row.project.is_some() {
        open_target(app, row.path);
    }
}

fn open_target_key(app: &mut App) {
    let Some(row) = selected_folder_row(app) else {
        return;
    };
    if row.project.is_some() {
        open_target(app, row.path);
    }
}

fn enter_folder(app: &mut App, path: PathBuf) {
    app.folder = Folder::Dir(path);
    app.view = View::List;
    app.filter.clear();
    app.filter_editing = false;
    app.list_state.select(None);
    *app.list_state.offset_mut() = 0;
    app.selected_path = app.folder_cursor.get(&app.folder).cloned();
}

fn open_target(app: &mut App, path: PathBuf) {
    app.view = View::Detail { path };
    app.filter.clear();
    app.filter_editing = false;
    app.detail_state.select(None);
    *app.detail_state.offset_mut() = 0;
}

fn go_back(app: &mut App) {
    if let View::Detail { path } = &app.view {
        let path = path.clone();
        app.folder = folder_containing(&app.roots, &app.projects, &path);
        app.view = View::List;
        app.filter.clear();
        app.filter_editing = false;
        app.list_state.select(None);
        *app.list_state.offset_mut() = 0;
        remember(app, path);
        return;
    }
    let Some(parent) = parent_folder(&app.roots, &app.projects, &app.folder) else {
        return;
    };
    let left = match &app.folder {
        Folder::Dir(path) => path.clone(),
        Folder::Top => return,
    };
    app.folder = parent;
    app.filter.clear();
    app.filter_editing = false;
    app.list_state.select(None);
    *app.list_state.offset_mut() = 0;
    remember(app, left);
}

fn toggle_mark(app: &mut App) {
    let Some(index) = selected_folder_row(app).and_then(|row| row.project) else {
        return;
    };
    app.projects[index].marked = !app.projects[index].marked;
}

fn toggle_visible(app: &mut App) {
    for row in current_rows(app) {
        let Some(index) = row.project else {
            continue;
        };
        if app.projects[index].state.can_clean() {
            app.projects[index].marked = !app.projects[index].marked;
        }
    }
}

fn sort_press(app: &mut App, key: SortKey) {
    match app.view {
        View::List => app.sort = app.sort.press(key),
        View::Detail { .. } => app.detail_sort = app.detail_sort.press(key),
    }
}

fn clean_cursor(rt: &mut Runtime) {
    if rt.app.no_delete {
        set_notice(&mut rt.app, "deletion disabled", false);
        return;
    }
    if rt.app.cleaning {
        return;
    }
    match &rt.app.view {
        View::List => confirm_projects(rt),
        View::Detail { path } => {
            let path = path.clone();
            confirm_child(rt, &path);
        }
    }
}

fn confirm_projects(rt: &mut Runtime) {
    let any_marked = rt.app.projects.iter().any(|project| project.marked);
    let chosen: Vec<&Project> = if any_marked {
        rt.app
            .projects
            .iter()
            .filter(|project| project.marked && project.state.can_clean())
            .collect()
    } else {
        let cursor = selected_folder_row(&rt.app).and_then(|row| {
            row.project
                .map(|index| &rt.app.projects[index])
                .filter(|project| project.state.can_clean())
        });
        match cursor {
            Some(project) => vec![project],
            None => Vec::new(),
        }
    };
    if chosen.is_empty() {
        set_notice(&mut rt.app, "nothing to clean", false);
        return;
    }
    let jobs = chosen
        .into_iter()
        .map(|project| CleanJob {
            label: project.name.clone(),
            path: project.path.join("target"),
            bytes: project.state.known_bytes().unwrap_or(0),
            expect: Expect::ProjectTarget {
                project: project.path.clone(),
            },
        })
        .collect();
    open_confirm(rt, "Delete target/? Source is not touched.", jobs);
}

fn confirm_child(rt: &mut Runtime, project_path: &Path) {
    let vis = {
        let Some(project) = rt
            .app
            .projects
            .iter()
            .find(|project| project.path == project_path)
        else {
            set_notice(&mut rt.app, "nothing to clean", false);
            return;
        };
        visible_child_indices(&project.children, &rt.app.filter, rt.app.detail_sort)
    };
    let Some(i) = rt.app.detail_state.selected() else {
        set_notice(&mut rt.app, "nothing to clean", false);
        return;
    };
    let Some(&index) = vis.get(i) else {
        set_notice(&mut rt.app, "nothing to clean", false);
        return;
    };
    let Some(project) = rt
        .app
        .projects
        .iter()
        .find(|project| project.path == project_path)
    else {
        return;
    };
    let child = &project.children[index];
    if child.undeletable {
        set_notice(&mut rt.app, "nothing to clean", false);
        return;
    }
    let jobs = vec![CleanJob {
        label: child.name.clone(),
        path: child.path.clone(),
        bytes: child.bytes,
        expect: Expect::TargetChild {
            project: project.path.clone(),
        },
    }];
    open_confirm(rt, "Delete this directory? Source is not touched.", jobs);
}

fn clean_cargo(rt: &mut Runtime) {
    if rt.app.no_delete {
        set_notice(&mut rt.app, "deletion disabled", false);
        return;
    }
    if rt.app.cleaning {
        return;
    }
    let Some(dirs) = rt.app.cargo.clone() else {
        set_notice(&mut rt.app, "nothing to clean", false);
        return;
    };
    let jobs: Vec<CleanJob> = dirs
        .into_iter()
        .filter(|dir| cargo_dir_allowed(&dir.path, &rt.app.cargo_home))
        .map(|dir| CleanJob {
            label: dir.rel,
            path: dir.path,
            bytes: dir.bytes,
            expect: Expect::CargoDir {
                cargo_home: rt.app.cargo_home.clone(),
            },
        })
        .collect();
    if jobs.is_empty() {
        set_notice(&mut rt.app, "nothing to clean", false);
        return;
    }
    open_confirm(
        rt,
        "Delete cargo cache? Crates will be re-downloaded.",
        jobs,
    );
}

fn open_confirm(rt: &mut Runtime, intro: &str, jobs: Vec<CleanJob>) {
    if jobs.iter().any(|job| !job_allowed(job)) {
        set_notice(&mut rt.app, "refused unsafe path", true);
        return;
    }
    rt.app.modal = Modal::Confirm {
        intro: intro.to_string(),
        jobs,
    };
}

fn confirm_yes(rt: &mut Runtime) {
    let Modal::Confirm { jobs, .. } = std::mem::replace(&mut rt.app.modal, Modal::None) else {
        return;
    };
    if jobs.is_empty() || jobs.iter().any(|job| !job_allowed(job)) {
        set_notice(&mut rt.app, "refused unsafe path", true);
        return;
    }
    let label = jobs[0].label.clone();
    rt.app.cleaning = true;
    set_notice(&mut rt.app, format!("cleaning {label}…"), false);
    let (tx, rx) = mpsc::channel();
    rt.clean_rx = Some(rx);
    thread::spawn(move || {
        let mut freed = 0u64;
        for job in jobs {
            if tx.send(CleanMsg::Cleaning(job.label.clone())).is_err() {
                return;
            }
            match delete_checked(&job) {
                Ok(()) => {
                    freed = freed.saturating_add(job.bytes);
                    if tx.send(CleanMsg::Removed(job)).is_err() {
                        return;
                    }
                }
                Err(error) => {
                    let _ = tx.send(CleanMsg::Failed {
                        path: job.path,
                        error,
                    });
                    return;
                }
            }
        }
        let _ = tx.send(CleanMsg::Finished { freed });
    });
}

fn rescan(rt: &mut Runtime) {
    rt.app.view = View::List;
    rt.app.folder = start_folder(&rt.app.roots);
    rt.app.folder_cursor.clear();
    rt.app.projects.clear();
    rt.app.cargo = None;
    rt.app.filter.clear();
    rt.app.filter_editing = false;
    rt.app.modal = Modal::None;
    rt.app.selected_path = None;
    rt.app.list_state.select(None);
    rt.app.notice = None;
    rt.app.progress.clear();
    rt.app.detail_state.select(None);
    start_scan(rt);
}

fn set_notice(app: &mut App, text: impl Into<String>, error: bool) {
    app.notice = Some(Notice {
        text: text.into(),
        error,
    });
}
