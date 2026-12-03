use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, HighlightSpacing, Paragraph, Row, Table, Wrap};

use crate::model::{
    Folder, FolderRow, Project, Sort, SortKey, TargetState, age_text, folder_rows, format_size,
    size_text,
    visible_child_indices,
};
use crate::scan::CleanJob;
use crate::{App, Modal, View};

const SPINNER: [char; 4] = ['|', '/', '-', '\\'];
const PARTIAL: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];

const HELP: &[&str] = &[
    "j / k        move              g / G     top / bottom",
    "enter        open folder       h         back",
    "t            open target       space     mark",
    "a            mark visible      d         clean",
    "C            cargo cache       n/s/m     sort",
    "/            filter            r         rescan",
    "esc          stop scan         q         quit",
    "?            close help",
];

#[derive(Clone, Copy)]
struct Cols {
    flag: u16,
    name: u16,
    size: u16,
    bar: u16,
    age: u16,
}

pub fn draw(frame: &mut Frame<'_>, app: &mut App) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    sync_selection(app);
    let [header, titles, rows, footer] = bands(area);
    draw_header(frame, header, app);
    draw_titles(frame, titles, app);
    draw_rows(frame, rows, app);
    draw_footer(frame, footer, app);
    match &app.modal {
        Modal::Help => draw_help(frame, area),
        Modal::Confirm { intro, jobs } => draw_confirm(frame, area, intro, jobs),
        Modal::None => {}
    }
}

fn take(area: Rect, y: &mut u16, left: &mut u16, h: u16) -> Rect {
    let h = h.min(*left);
    let rect = Rect {
        x: area.x,
        y: *y,
        width: area.width,
        height: h,
    };
    *y = y.saturating_add(h);
    *left -= h;
    rect
}

fn bands(area: Rect) -> [Rect; 4] {
    let mut y = area.y;
    let mut left = area.height;
    let header = take(area, &mut y, &mut left, 2);
    let titles = take(area, &mut y, &mut left, 1);
    let footer_h = left.min(2);
    let rows_h = left - footer_h;
    let rows = take(area, &mut y, &mut left, rows_h);
    let footer = take(area, &mut y, &mut left, footer_h);
    [header, titles, rows, footer]
}

fn sync_selection(app: &mut App) {
    match &app.view {
        View::List => {
            let rows = list_folder_rows(app);
            let saved = app
                .folder_cursor
                .get(&app.folder)
                .or(app.selected_path.as_ref());
            let Some(pos) = crate::model::cursor_index(&rows, saved.map(PathBuf::as_path)) else {
                app.list_state.select(None);
                return;
            };
            app.list_state.select(Some(pos));
            let path = rows[pos].path.clone();
            app.selected_path = Some(path.clone());
            app.folder_cursor.insert(app.folder.clone(), path);
        }
        View::Detail { path } => {
            let len = app
                .projects
                .iter()
                .find(|project| &project.path == path)
                .map(|project| {
                    visible_child_indices(&project.children, &app.filter, app.detail_sort).len()
                })
                .unwrap_or(0);
            if len == 0 {
                app.detail_state.select(None);
            } else if app.detail_state.selected().is_none_or(|i| i >= len) {
                app.detail_state.select(Some(0));
            }
        }
    }
}

fn draw_header(frame: &mut Frame<'_>, area: Rect, app: &App) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let line = Rect { height: 1, ..area };
    frame.render_widget(header_line(app, area.width), line);
    if area.height < 2 {
        return;
    }
    let line = Rect {
        y: area.y + 1,
        height: 1,
        ..area
    };
    frame.render_widget(stats_line(app), line);
}

fn header_line(app: &App, width: u16) -> Line<'static> {
    let width = width as usize;
    let name = "fatcat-diet";
    let middle = match &app.view {
        View::Detail { path } => app
            .projects
            .iter()
            .find(|project| &project.path == path)
            .map(|project| format!("{}/target", project.name))
            .unwrap_or_else(|| "target".to_string()),
        View::List => match &app.folder {
            Folder::Top => app
                .roots
                .iter()
                .map(|path| tilde(path))
                .collect::<Vec<_>>()
                .join(" "),
            Folder::Dir(path) => tilde(path),
        },
    };
    let scanning = app.scanning && app.notice.is_none();
    let (status, error) = if let Some(notice) = &app.notice {
        (notice.text.clone(), notice.error)
    } else if app.scanning {
        let path = if app.progress.is_empty() {
            "…".to_string()
        } else {
            app.progress.clone()
        };
        (path, false)
    } else {
        ("ready".to_string(), false)
    };
    let spin = if scanning {
        SPINNER[app.spinner % SPINNER.len()].to_string()
    } else {
        String::new()
    };
    let prefix = format!(" {name}  ");
    let (middle, status) = fit_status(
        width,
        prefix.chars().count(),
        &middle,
        &spin,
        &status,
        scanning,
    );
    let mut spans = vec![
        Span::raw(" "),
        Span::styled(name, Style::new().fg(Color::Cyan).bold()),
        Span::raw("  "),
        Span::raw(middle),
    ];
    if !spin.is_empty() {
        spans.push(Span::raw("  "));
        spans.push(Span::raw(spin));
        spans.push(Span::raw(" "));
    } else if !status.is_empty() {
        spans.push(Span::raw("  "));
    }
    let style = if error {
        Style::new().fg(Color::Red)
    } else {
        Style::new()
    };
    spans.push(Span::styled(status, style));
    Line::from(spans)
}

fn fit_status(
    width: usize,
    prefix: usize,
    middle: &str,
    spin: &str,
    status: &str,
    scanning: bool,
) -> (String, String) {
    if width <= prefix {
        return (String::new(), String::new());
    }
    let spin_len = if spin.is_empty() {
        0
    } else {
        spin.chars().count() + 1
    };
    let gap = 2;
    let room = width.saturating_sub(prefix + gap + spin_len);
    let status_text = if scanning {
        scanning_text(status, room.min(status.len().saturating_add(9).max(12)))
    } else {
        status.to_string()
    };
    let status_len = status_text.chars().count();
    let middle_room = room.saturating_sub(status_len);
    let middle = shorten_middle(middle, middle_room);
    let used = prefix + middle.chars().count() + gap + spin_len;
    let status_room = width.saturating_sub(used);
    let status = if scanning {
        scanning_text(status, status_room)
    } else {
        truncate_start(status, status_room)
    };
    (middle, status)
}

fn scanning_text(path: &str, max: usize) -> String {
    const PREFIX: &str = "scanning ";
    if max == 0 {
        return String::new();
    }
    if PREFIX.len() >= max {
        return truncate_start(&format!("{PREFIX}{path}"), max);
    }
    format!("{PREFIX}{}", truncate_start(path, max - PREFIX.len()))
}

fn stats_line(app: &App) -> Line<'static> {
    if matches!(app.view, View::Detail { .. }) {
        return detail_stats(app);
    }
    let bold = Style::new().bold();
    let dim = Style::new().dim();
    let reclaim = format_size(
        app.projects
            .iter()
            .map(|project| project.state.known_bytes().unwrap_or(0))
            .sum(),
    );
    let with_target = app
        .projects
        .iter()
        .filter(|project| matches!(project.state, TargetState::Ready { bytes, .. } if bytes > 0))
        .count();
    let cargo = match &app.cargo {
        None => "…".to_string(),
        Some(dirs) => format_size(dirs.iter().map(|dir| dir.bytes).sum()),
    };
    let mut spans = vec![
        Span::raw(" "),
        Span::styled(reclaim, bold),
        Span::styled(" reclaimable   ", dim),
        Span::styled(app.projects.len().to_string(), bold),
        Span::styled(" projects   ", dim),
        Span::styled(with_target.to_string(), bold),
        Span::styled(" with target   ", dim),
        Span::styled("cargo ", dim),
        Span::styled(cargo, bold),
    ];
    let marked: Vec<&Project> = app
        .projects
        .iter()
        .filter(|project| project.marked)
        .collect();
    if !marked.is_empty() {
        let bytes = format_size(
            marked
                .iter()
                .map(|project| project.state.known_bytes().unwrap_or(0))
                .sum(),
        );
        spans.push(Span::styled("   marked ", dim));
        spans.push(Span::styled(marked.len().to_string(), bold));
        spans.push(Span::styled(" · ", dim));
        spans.push(Span::styled(bytes, bold));
    }
    Line::from(spans)
}

fn detail_stats(app: &App) -> Line<'static> {
    let View::Detail { path } = &app.view else {
        return Line::from("");
    };
    let Some(project) = app.projects.iter().find(|project| &project.path == path) else {
        return Line::from(Span::styled(" — in target", Style::new().dim()));
    };
    let bold = Style::new().bold();
    let dim = Style::new().dim();
    Line::from(vec![
        Span::raw(" "),
        Span::styled(size_text(&project.state), bold),
        Span::styled(
            format!(" in target   {} entries", project.children.len()),
            dim,
        ),
    ])
}

fn draw_titles(frame: &mut Frame<'_>, area: Rect, app: &App) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let detail = matches!(app.view, View::Detail { .. });
    let sort = if detail { app.detail_sort } else { app.sort };
    let cols = columns(area.width, !detail);
    let bold = Style::new().bold();
    let mut spans = Vec::new();
    push_col(
        &mut spans,
        cols.flag,
        " ".repeat(cols.flag as usize),
        bold,
        cols.name + cols.size + cols.bar + cols.age > 0,
    );
    push_col(
        &mut spans,
        cols.name,
        fit_left(
            &titled(if detail { "NAME" } else { "PROJECT" }, SortKey::Name, sort),
            cols.name as usize,
        ),
        bold,
        cols.size + cols.bar + cols.age > 0,
    );
    push_col(
        &mut spans,
        cols.size,
        fit_right(
            &titled(if detail { "SIZE" } else { "TARGET" }, SortKey::Size, sort),
            cols.size as usize,
        ),
        bold,
        cols.bar + cols.age > 0,
    );
    push_col(
        &mut spans,
        cols.bar,
        " ".repeat(cols.bar as usize),
        bold,
        cols.age > 0,
    );
    push_col(
        &mut spans,
        cols.age,
        fit_right(&titled("AGE", SortKey::Age, sort), cols.age as usize),
        bold,
        false,
    );
    frame.render_widget(Line::from(spans), area);
}

fn titled(label: &str, key: SortKey, sort: Sort) -> String {
    if sort.key != key {
        return label.to_string();
    }
    format!("{label}{}", if sort.desc { "▼" } else { "▲" })
}

fn draw_rows(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    if let Some(message) = row_message(app) {
        frame.render_widget(
            Paragraph::new(format!(" {message}"))
                .style(Style::new().dim())
                .wrap(Wrap { trim: false }),
            area,
        );
        return;
    }
    let now = SystemTime::now();
    let detail = matches!(app.view, View::Detail { .. });
    let cols = columns(area.width, !detail);
    let max = max_shown(app);
    let rows: Vec<Row> = if detail {
        detail_rows(app, cols, max, now)
    } else {
        list_rows(app, cols, max, now)
    };
    let table = Table::new(rows, [Constraint::Fill(1)])
        .row_highlight_style(
            Style::new()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .remove_modifier(Modifier::DIM),
        )
        .highlight_spacing(HighlightSpacing::Never);
    if detail {
        frame.render_stateful_widget(table, area, &mut app.detail_state);
    } else {
        frame.render_stateful_widget(table, area, &mut app.list_state);
    }
}

fn row_message(app: &App) -> Option<String> {
    match &app.view {
        View::List => {
            let rows = list_folder_rows(app);
            if !rows.is_empty() {
                return None;
            }
            if !app.filter.is_empty() {
                Some("no match".to_string())
            } else if !app.scanning && app.projects.is_empty() {
                let roots = app
                    .roots
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                Some(format!(
                    "No Rust projects under {roots}. Pass a directory that contains Cargo.toml."
                ))
            } else if !app.scanning {
                Some("no Rust projects in this folder".to_string())
            } else {
                None
            }
        }
        View::Detail { path } => {
            let Some(project) = app.projects.iter().find(|project| &project.path == path) else {
                return Some("target/ is empty".to_string());
            };
            if matches!(project.state, TargetState::Measuring) {
                return Some("scanning…".to_string());
            }
            if matches!(project.state, TargetState::Error) {
                return Some("target/ cannot be read".to_string());
            }
            let vis = visible_child_indices(&project.children, &app.filter, app.detail_sort);
            if !vis.is_empty() {
                return None;
            }
            if app.filter.is_empty() {
                Some("target/ is empty".to_string())
            } else {
                Some("no match".to_string())
            }
        }
    }
}

fn max_shown(app: &App) -> u64 {
    match &app.view {
        View::List => list_folder_rows(app)
            .iter()
            .filter(|row| row.known)
            .map(|row| row.bytes)
            .max()
            .unwrap_or(0),
        View::Detail { path } => app
            .projects
            .iter()
            .find(|project| &project.path == path)
            .map(|project| {
                visible_child_indices(&project.children, &app.filter, app.detail_sort)
                    .into_iter()
                    .map(|i| project.children[i].bytes)
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0),
    }
}

fn list_folder_rows(app: &App) -> Vec<FolderRow> {
    folder_rows(
        &app.projects,
        &app.roots,
        &app.folder,
        &app.filter,
        app.sort,
    )
}

fn list_rows(app: &App, cols: Cols, max: u64, now: SystemTime) -> Vec<Row<'static>> {
    list_folder_rows(app)
        .into_iter()
        .map(|row| {
            let marked = row.project.is_some_and(|i| app.projects[i].marked);
            let bytes = row.bytes;
            let flag = if row.error {
                "!"
            } else if marked {
                "●"
            } else {
                " "
            };
            let flag_style = if row.error {
                Style::new().fg(Color::Red)
            } else {
                Style::new()
            };
            project_line(LineSpec {
                cols,
                flag,
                flag_style,
                name: &row.name,
                marked,
                dim: row.is_dim(),
                size: &row.size_label(),
                bytes,
                max,
                age: &age_text(row.mtime, now),
            })
        })
        .collect()
}

fn detail_rows(app: &App, cols: Cols, max: u64, now: SystemTime) -> Vec<Row<'static>> {
    let View::Detail { path } = &app.view else {
        return Vec::new();
    };
    let Some(project) = app.projects.iter().find(|project| &project.path == path) else {
        return Vec::new();
    };
    visible_child_indices(&project.children, &app.filter, app.detail_sort)
        .into_iter()
        .map(|i| {
            let child = &project.children[i];
            project_line(LineSpec {
                cols,
                flag: "",
                flag_style: Style::new(),
                name: &child.name,
                marked: false,
                dim: false,
                size: &format_size(child.bytes),
                bytes: child.bytes,
                max,
                age: &age_text(child.mtime, now),
            })
        })
        .collect()
}

struct LineSpec<'a> {
    cols: Cols,
    flag: &'a str,
    flag_style: Style,
    name: &'a str,
    marked: bool,
    dim: bool,
    size: &'a str,
    bytes: u64,
    max: u64,
    age: &'a str,
}

fn project_line(line: LineSpec<'_>) -> Row<'static> {
    let LineSpec {
        cols,
        flag,
        flag_style,
        name,
        marked,
        dim,
        size,
        bytes,
        max,
        age,
    } = line;
    let base = if dim {
        Style::new().dim()
    } else {
        Style::new()
    };
    let name_style = if marked {
        base.fg(Color::Magenta)
    } else {
        base
    };
    let mut spans = Vec::new();
    push_col(
        &mut spans,
        cols.flag,
        fit_left(flag, cols.flag as usize),
        flag_style.patch(base),
        cols.name + cols.size + cols.bar + cols.age > 0,
    );
    push_col(
        &mut spans,
        cols.name,
        fit_left(name, cols.name as usize),
        name_style,
        cols.size + cols.bar + cols.age > 0,
    );
    push_col(
        &mut spans,
        cols.size,
        fit_right(size, cols.size as usize),
        base,
        cols.bar + cols.age > 0,
    );
    if cols.bar > 0 {
        spans.push(bar_span(bytes, max, cols.bar));
        if cols.age > 0 {
            spans.push(Span::raw(" "));
        }
    }
    push_col(
        &mut spans,
        cols.age,
        fit_right(age, cols.age as usize),
        base,
        false,
    );
    Row::new([Line::from(spans)]).style(base)
}

fn bar_span(bytes: u64, max: u64, cols: u16) -> Span<'static> {
    let cols = cols as usize;
    if bytes == 0 || max == 0 {
        return Span::raw(" ".repeat(cols));
    }
    let ratio = (bytes as f64 / max as f64).clamp(0.0, 1.0);
    let exact = ratio * cols as f64;
    let full = (exact.floor() as usize).min(cols);
    let eighths = ((exact - full as f64) * 8.0).floor() as usize;
    let mut text = String::new();
    text.extend(std::iter::repeat_n('█', full));
    let mut used = full;
    if used < cols && eighths > 0 {
        text.push(PARTIAL[eighths.min(7)]);
        used += 1;
    }
    while used < cols {
        text.push(' ');
        used += 1;
    }
    let color = if ratio < 0.33 {
        Color::Green
    } else if ratio < 0.66 {
        Color::Yellow
    } else {
        Color::Red
    };
    Span::styled(text, Style::new().fg(color))
}

fn draw_footer(frame: &mut Frame<'_>, area: Rect, app: &App) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let path = truncate_start(&selected_path(app), area.width.saturating_sub(1) as usize);
    frame.render_widget(Line::from(format!(" {path}")), Rect { height: 1, ..area });
    if area.height < 2 {
        return;
    }
    let keys = if app.filter_editing {
        format!(" / {}█", app.filter)
    } else if matches!(app.view, View::Detail { .. }) {
        " h back   d clean this   ? help   q quit".to_string()
    } else {
        " j/k move   enter open   h back   t target   d clean   / filter   ? help   q quit"
            .to_string()
    };
    frame.render_widget(
        Line::from(keys),
        Rect {
            y: area.y + 1,
            height: 1,
            ..area
        },
    );
}

fn selected_path(app: &App) -> String {
    match &app.view {
        View::List => {
            let rows = list_folder_rows(app);
            app.list_state
                .selected()
                .and_then(|i| rows.get(i))
                .map(|row| row.path.display().to_string())
                .unwrap_or_else(|| match &app.folder {
                    Folder::Dir(path) => path.display().to_string(),
                    Folder::Top => String::new(),
                })
        }
        View::Detail { path } => {
            let Some(project) = app.projects.iter().find(|project| &project.path == path) else {
                return path.display().to_string();
            };
            let vis = visible_child_indices(&project.children, &app.filter, app.detail_sort);
            if let Some(i) = app.detail_state.selected()
                && let Some(&child) = vis.get(i) {
                    return project.children[child].path.display().to_string();
                }
            project.path.join("target").display().to_string()
        }
    }
}

fn draw_help(frame: &mut Frame<'_>, area: Rect) {
    let modal = centered(64, 16, area);
    if modal.width < 2 || modal.height < 2 {
        return;
    }
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" help ");
    let inner = block.inner(modal);
    frame.render_widget(Clear, modal);
    frame.render_widget(block, modal);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let lines: Vec<Line> = HELP.iter().copied().map(Line::from).collect();
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_confirm(frame: &mut Frame<'_>, area: Rect, intro: &str, jobs: &[CleanJob]) {
    let lines = confirm_lines(intro, jobs);
    let height = (lines.len() as u16).saturating_add(2).min(area.height);
    let modal = centered(54, height, area);
    if modal.width < 2 || modal.height < 2 {
        return;
    }
    let block = Block::bordered()
        .border_style(Style::new().fg(Color::Yellow))
        .title(" clean ");
    let inner = block.inner(modal);
    frame.render_widget(Clear, modal);
    frame.render_widget(block, modal);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn confirm_lines(intro: &str, jobs: &[CleanJob]) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(format!(" {intro}")), Line::from("")];
    for job in jobs.iter().take(8) {
        lines.push(Line::from(format!(
            "   {:<24} {:>10}",
            truncate_end(&job.label, 24),
            format_size(job.bytes)
        )));
    }
    if jobs.len() > 8 {
        lines.push(Line::from(format!("   … and {} more", jobs.len() - 8)));
    }
    let total: u64 = jobs.iter().map(|job| job.bytes).sum();
    lines.push(Line::from(""));
    lines.push(Line::from(format!(
        "   {} freed. This cannot be undone.",
        format_size(total)
    )));
    lines.push(Line::from(""));
    lines.push(Line::from("   y delete    n cancel"));
    lines
}

fn columns(width: u16, with_flag: bool) -> Cols {
    let flag = u16::from(with_flag);
    if width >= 50 {
        let age = 8;
        let size = 10;
        let name = 28;
        let show_bar = width >= 70;
        let pieces = flag + 1 + 1 + u16::from(show_bar) + 1;
        let gaps = pieces.saturating_sub(1);
        let bar = if show_bar {
            width.saturating_sub(flag + name + size + age + gaps)
        } else {
            0
        };
        return Cols {
            flag,
            name,
            size,
            bar,
            age,
        };
    }
    let size = 10;
    let pieces = flag + 1 + 1;
    let gaps = pieces.saturating_sub(1);
    Cols {
        flag,
        name: width.saturating_sub(flag + size + gaps),
        size,
        bar: 0,
        age: 0,
    }
}

fn push_col(spans: &mut Vec<Span<'static>>, width: u16, text: String, style: Style, gap: bool) {
    if width == 0 {
        return;
    }
    spans.push(Span::styled(text, style));
    if gap {
        spans.push(Span::styled(" ", style));
    }
}

fn fit_left(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count > width {
        return truncate_end(text, width);
    }
    let mut out = text.to_string();
    out.extend(std::iter::repeat_n(' ', width - count));
    out
}

fn fit_right(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count > width {
        return truncate_end(text, width);
    }
    let mut out = " ".repeat(width - count);
    out.push_str(text);
    out
}

fn truncate_end(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if text.chars().count() <= width {
        return text.to_string();
    }
    if width == 1 {
        return "…".to_string();
    }
    let mut out: String = text.chars().take(width - 1).collect();
    out.push('…');
    out
}

fn truncate_start(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    if width == 0 {
        return String::new();
    }
    if width == 1 {
        return "…".to_string();
    }
    let skip = text.chars().count() - (width - 1);
    let mut out = String::from("…");
    out.extend(text.chars().skip(skip));
    out
}

fn shorten_middle(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        return text.to_string();
    }
    if max == 0 {
        return String::new();
    }
    if max == 1 {
        return "…".to_string();
    }
    let keep = max - 1;
    let left = keep / 2;
    let right = keep - left;
    let mut out: String = chars[..left].iter().collect();
    out.push('…');
    out.extend(chars[chars.len() - right..].iter());
    out
}

fn tilde(path: &Path) -> String {
    if let Ok(home) = std::env::var("HOME")
        && let Ok(rest) = path.strip_prefix(home) {
            if rest.as_os_str().is_empty() {
                return "~".to_string();
            }
            return format!("~/{}", rest.display());
        }
    path.display().to_string()
}

fn centered(width: u16, height: u16, area: Rect) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Child, Project, TargetState};
    use crate::scan::{CleanJob, Expect};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::path::PathBuf;
    use std::time::SystemTime;

    #[test]
    fn draw_does_not_panic_on_small_terminal() {
        let mut app = crate::App::new(vec![PathBuf::from("/tmp/src")], false);
        app.scanning = true;
        app.progress = "/tmp/src/acme-api/target".to_string();
        app.projects.push(Project {
            name: "acme-api".to_string(),
            path: PathBuf::from("/tmp/src/acme-api"),
            state: TargetState::Ready {
                bytes: 1_800_000_000,
                mtime: Some(SystemTime::now()),
            },
            marked: false,
            children: vec![Child {
                name: "incremental".to_string(),
                path: PathBuf::from("/tmp/src/acme-api/target/incremental"),
                bytes: 1_100_000_000,
                mtime: Some(SystemTime::now()),
                undeletable: false,
            }],
        });
        app.projects.push(Project {
            name: "broken".to_string(),
            path: PathBuf::from("/tmp/src/broken"),
            state: TargetState::Error,
            marked: true,
            children: Vec::new(),
        });
        app.projects.push(Project {
            name: "empty-crate".to_string(),
            path: PathBuf::from("/tmp/src/empty-crate"),
            state: TargetState::Missing,
            marked: false,
            children: Vec::new(),
        });
        app.notice = Some(crate::Notice {
            text: "failed to delete /tmp/src/acme-api/target: denied".to_string(),
            error: true,
        });
        let jobs: Vec<CleanJob> = (0..9)
            .map(|i| CleanJob {
                label: format!("crate-{i}"),
                path: PathBuf::from(format!("/tmp/src/crate-{i}/target")),
                bytes: 10,
                expect: Expect::ProjectTarget {
                    project: PathBuf::from(format!("/tmp/src/crate-{i}")),
                },
            })
            .collect();
        for (w, h) in [
            (1, 1),
            (8, 2),
            (20, 5),
            (49, 10),
            (50, 12),
            (69, 12),
            (70, 20),
            (80, 24),
        ] {
            app.modal = Modal::Help;
            app.view = View::List;
            app.filter_editing = false;
            paint(w, h, &mut app);
            app.modal = Modal::Confirm {
                intro: "Delete target/? Source is not touched.".to_string(),
                jobs: jobs.clone(),
            };
            paint(w, h, &mut app);
            app.modal = Modal::None;
            app.view = View::Detail {
                path: PathBuf::from("/tmp/src/acme-api"),
            };
            app.filter_editing = true;
            app.filter = "inc".to_string();
            paint(w, h, &mut app);
        }
    }

    fn paint(width: u16, height: u16, app: &mut App) {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
    }
}
