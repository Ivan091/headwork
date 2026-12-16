//! The Zellij host (zellij 0.46, Windows and macOS), driven through its command line.
//!
//! One Zellij session is one headwork workspace, and Zellij panes are headwork's panes and surfaces: a session with no
//! client attached creates no tabs. Every id is `<session>:<n>`, where `n` is the number of the Zellij pane
//! (`terminal_<n>`). Sessions are made on demand with `zellij attach -b` and addressed with `zellij -s <session>`, which
//! works from any shell. A command that must act on one pane (`run`, which has no pane option) gets the pane's number in
//! `ZELLIJ_PANE_ID`. Zellij keeps only a title per pane, so the label a program was started with is kept in one file per
//! pane. The table of every trait method and the Zellij call behind it is in `docs/zellij.md`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use unicode_width::UnicodeWidthChar;

use crate::timed::{self, TimedError};

use super::{
    AgentId, Choice, Cursor, HostError, Key, Pane, PaneId, PaneTree, Screen, SurfaceId,
    SurfaceState, Target, TerminalHost, Workspace, WorkspaceId, command_line,
};

/// Runs Zellij commands and returns what they printed.
pub trait Runner: std::fmt::Debug {
    /// Runs `zellij <args>`. With `pane`, the command runs as if from that pane (`ZELLIJ_PANE_ID`); without it, no
    /// Zellij variable of this process reaches it.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Run`] when the program cannot start and [`HostError::Failed`] when it exits with a failure.
    fn run(&self, pane: Option<&str>, args: &[&str]) -> Result<String, HostError>;

    /// Starts a detached session `session` whose first pane is a shell in `cwd`, with this process's environment minus
    /// [`variables_to_drop`]: the server and every pane of the session inherit it.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Run`] when the program cannot start and [`HostError::Failed`] when it exits with a failure.
    fn attach(&self, session: &str, cwd: &Path) -> Result<(), HostError>;
}

/// How long one Zellij call may take before it is ended and reported as a failure.
pub const ZELLIJ_TIMEOUT: Duration = Duration::from_secs(60);

const PREFIXES_TO_DROP: [&str; 4] = ["CLAUDE", "ZELLIJ", "WMUX_", "CMUX_"];

const HEADWORK_PREFIX: &str = "HEADWORK_";

const KEPT_HEADWORK_VARIABLE: &str = "HEADWORK_HOME";

const PANE_VAR: &str = "ZELLIJ_PANE_ID";

const SESSION_VAR: &str = "ZELLIJ_SESSION_NAME";

const BLOCKED_MARK: &str = " \u{b7} needs you: ";

const NO_CLIENT: &str = "No user is attached";

/// The variables of the creating process that must not reach a session's server.
///
/// Task and tool variables of whichever process happened to create it would otherwise sit in every pane started later.
/// Names that start with `CLAUDE`, `ZELLIJ`, `WMUX_`, `CMUX_` or `HEADWORK_` go, except `HEADWORK_HOME`.
#[must_use]
pub fn variables_to_drop<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    names
        .into_iter()
        .filter(|name| {
            let upper = name.to_ascii_uppercase();
            if upper == KEPT_HEADWORK_VARIABLE {
                return false;
            }
            upper.starts_with(HEADWORK_PREFIX)
                || PREFIXES_TO_DROP
                    .iter()
                    .any(|prefix| upper.starts_with(prefix))
        })
        .map(str::to_owned)
        .collect()
}

/// A Zellij session name made of what Zellij and a file name both take: letters, digits, `-` and `_`; anything else
/// becomes `-`.
#[must_use]
pub fn session_name(title: &str) -> String {
    let name: String = title
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if name.is_empty() {
        "headwork".to_owned()
    } else {
        name
    }
}

/// Parses `zellij list-sessions -n`: the names of the exited sessions Zellij would resurrect with their old panes.
#[must_use]
pub fn parse_exited_sessions(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| line.contains("EXITED"))
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

/// The Zellij program, found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cli {
    program: PathBuf,
}

impl Cli {
    /// Finds the Zellij program: `program` when given, else `zellij` on `PATH`, else the install folder of the OS
    /// (`%LOCALAPPDATA%/Zellij` on Windows, Homebrew's folders on macOS), else plain `zellij`.
    #[must_use]
    pub fn locate(program: Option<&Path>) -> Self {
        let program = program
            .map(Path::to_path_buf)
            .or_else(on_path)
            .or_else(installed)
            .unwrap_or_else(|| PathBuf::from("zellij"));
        Self { program }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command.args(args).env("MSYS2_ARG_CONV_EXCL", "*");
        for var in [PANE_VAR, SESSION_VAR, "ZELLIJ"] {
            command.env_remove(var);
        }
        command
    }

    fn finish(&self, mut command: Command, args: &[&str]) -> Result<String, HostError> {
        let ran = timed::run(&mut command, ZELLIJ_TIMEOUT).map_err(|error| match error {
            TimedError::Start { source, .. } => HostError::Run {
                program: self.program.display().to_string(),
                source,
            },
            TimedError::TimedOut { .. } => HostError::TimedOut {
                command: args.join(" "),
                message: error.to_string(),
            },
        })?;
        if ran.success() {
            Ok(ran.stdout)
        } else {
            Err(HostError::Failed {
                command: args.join(" "),
                message: ran.printed(),
            })
        }
    }
}

fn on_path() -> Option<PathBuf> {
    let name = format!("zellij{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&name))
        .find(|candidate| candidate.is_file())
}

fn installed() -> Option<PathBuf> {
    let mut places = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty()) {
        places.push(PathBuf::from(local).join("Zellij/zellij.exe"));
    }
    places.push(PathBuf::from("/opt/homebrew/bin/zellij"));
    places.push(PathBuf::from("/usr/local/bin/zellij"));
    places.into_iter().find(|place| place.is_file())
}

impl Runner for Cli {
    fn run(&self, pane: Option<&str>, args: &[&str]) -> Result<String, HostError> {
        let mut command = self.command(args);
        if let Some(pane) = pane {
            command.env(PANE_VAR, pane);
        }
        self.finish(command, args)
    }

    fn attach(&self, session: &str, cwd: &Path) -> Result<(), HostError> {
        let args = ["attach", "-b", session];
        let mut command = self.command(&args);
        command.current_dir(cwd);
        let names: Vec<String> = std::env::vars_os()
            .filter_map(|(name, _)| name.into_string().ok())
            .collect();
        for name in variables_to_drop(names.iter().map(String::as_str)) {
            command.env_remove(name);
        }
        leave_the_job(&mut command);
        match self.finish(command, &args) {
            Err(HostError::Run { .. }) if cfg!(windows) => {
                let mut again = self.command(&args);
                again.current_dir(cwd);
                for name in variables_to_drop(names.iter().map(String::as_str)) {
                    again.env_remove(name);
                }
                self.finish(again, &args).map(drop)
            }
            other => other.map(drop),
        }
    }
}

#[cfg(windows)]
fn leave_the_job(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    command.creation_flags(CREATE_BREAKAWAY_FROM_JOB);
}

#[cfg(not(windows))]
const fn leave_the_job(_command: &mut Command) {}

/// One pane of `zellij action list-panes --json --all`.
#[derive(Debug, Clone, Deserialize)]
pub struct ListedPane {
    id: u32,
    #[serde(default)]
    is_plugin: bool,
    #[serde(default)]
    is_floating: bool,
    #[serde(default)]
    exited: bool,
    #[serde(default)]
    title: String,
    #[serde(default)]
    pane_x: i32,
    #[serde(default)]
    pane_y: i32,
    #[serde(default)]
    pane_rows: i32,
    #[serde(default)]
    pane_columns: i32,
    #[serde(default)]
    pane_content_x: Option<i32>,
    #[serde(default)]
    pane_content_y: Option<i32>,
    #[serde(default)]
    pane_content_columns: Option<i32>,
    #[serde(default)]
    cursor_coordinates_in_pane: Option<(i32, i32)>,
    #[serde(default)]
    terminal_command: Option<String>,
    #[serde(default)]
    pane_command: Option<String>,
    #[serde(default)]
    pane_cwd: Option<String>,
    #[serde(default)]
    attention: Option<RawAttention>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawAttention {
    #[serde(default)]
    status: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    detail: Value,
}

impl ListedPane {
    /// The pane's number in its session.
    #[must_use]
    pub const fn number(&self) -> u32 {
        self.id
    }

    const fn is_floating_plugin(&self) -> bool {
        self.is_plugin && self.is_floating
    }

    const fn is_terminal(&self) -> bool {
        !self.is_plugin
    }

    const fn is_program(&self) -> bool {
        self.terminal_command.is_some()
    }

    fn command(&self) -> String {
        self.terminal_command
            .clone()
            .or_else(|| self.pane_command.clone())
            .unwrap_or_default()
    }

    fn state(&self) -> &'static str {
        let status = self
            .attention
            .as_ref()
            .map(|attention| {
                attention
                    .status
                    .to_ascii_lowercase()
                    .replace([' ', '_'], "")
            })
            .unwrap_or_default();
        match status.as_str() {
            "needsyou" => "blocked",
            "working" => "working",
            _ => "idle",
        }
    }

    fn blocked_reason(&self) -> Option<String> {
        let attention = self.attention.as_ref()?;
        let text = attention.text.trim();
        if !text.is_empty() {
            return Some(text.to_owned());
        }
        let detail = |key: &str| {
            attention
                .detail
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        detail("body")
            .or_else(|| detail("title"))
            .or_else(|| detail("kind"))
    }

    fn columns(&self) -> Option<usize> {
        self.pane_content_columns
            .and_then(|columns| usize::try_from(columns).ok())
            .filter(|columns| *columns > 0)
    }

    fn cursor_cell(&self) -> Option<(usize, usize)> {
        let (x, y) = self.cursor_coordinates_in_pane?;
        let column = x - (self.pane_content_x? - self.pane_x);
        let row = y - (self.pane_content_y? - self.pane_y);
        Some((usize::try_from(column).ok()?, usize::try_from(row).ok()?))
    }

    fn session_id(&self) -> Option<String> {
        let command = self.terminal_command.as_deref()?;
        let mut words = command.split_whitespace();
        words
            .by_ref()
            .find(|word| matches!(*word, "--session-id" | "--resume"))?;
        words.next().map(|word| word.trim_matches('"').to_owned())
    }
}

/// Parses `zellij action list-panes --json --all`: every pane of a session, plugin panes included.
///
/// # Errors
///
/// Returns the parser's error.
pub fn parse_panes(text: &str) -> Result<Vec<ListedPane>, serde_json::Error> {
    serde_json::from_str(text)
}

/// Cuts the lines of `zellij action dump-screen` into the pane's rows, `columns` cells each.
///
/// Zellij prints a soft-wrapped line as one line, and Claude Code's screen fills its rows to the last column, so a rule,
/// the input line and the status line come out glued together. Widths are those of the terminal: two cells for a wide
/// character, none for a combining one.
#[must_use]
pub fn screen_rows(text: &str, columns: usize) -> Vec<String> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let mut row = String::new();
        let mut used = 0;
        for c in line.chars() {
            let width = c.width().unwrap_or(0);
            if used + width > columns && used > 0 {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            row.push(c);
            used += width;
        }
        rows.push(row);
    }
    rows
}

/// The screen `read_screen` makes of a pane's viewport `dump`.
///
/// `columns` is the pane's width in cells and `cursor` its cursor (cell, row). The screen is the last `lines` rows
/// without trailing blank ones, with the cursor when it falls inside them.
#[must_use]
pub fn viewport_screen(
    dump: &str,
    columns: Option<usize>,
    cursor: Option<(usize, usize)>,
    lines: u32,
) -> Screen {
    let mut rows: Vec<String> = columns.map_or_else(
        || dump.lines().map(str::to_owned).collect(),
        |columns| screen_rows(dump, columns),
    );
    for row in &mut rows {
        row.truncate(row.trim_end().len());
    }
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    let wanted = usize::try_from(lines).unwrap_or(usize::MAX);
    let skip = rows.len().saturating_sub(wanted);
    let kept = rows.get(skip..).unwrap_or_default();
    let cursor = cursor.and_then(|(cell, row)| {
        let line = row.checked_sub(skip)?;
        let text = kept.get(line)?;
        let mut used = 0;
        let column = text
            .chars()
            .take_while(|c| {
                used += c.width().unwrap_or(0);
                used <= cell
            })
            .count();
        Some(Cursor { line, column })
    });
    Screen {
        text: kept.join("\n"),
        cursor,
    }
}

/// Parses `zellij list-sessions -n`: the names of the live sessions; exited, resurrectable ones are left out.
#[must_use]
pub fn parse_sessions(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| !line.contains("EXITED"))
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

/// Parses `zellij action list-clients`: the ids of the attached clients; the header, blank lines and any other text read as none.
#[must_use]
pub fn parse_clients(text: &str) -> Vec<u32> {
    text.lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter_map(|token| token.parse().ok())
        .collect()
}

#[derive(Debug, Clone)]
struct Block {
    surfaces: Vec<u32>,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Block {
    const fn right(&self) -> i32 {
        self.x + self.width
    }

    const fn bottom(&self) -> i32 {
        self.y + self.height
    }

    const fn same_rectangle(&self, other: &Self) -> bool {
        self.x == other.x
            && self.y == other.y
            && self.width == other.width
            && self.height == other.height
    }

    fn absorb(&mut self, other: Self) {
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        self.surfaces.extend(other.surfaces);
        self.x = self.x.min(other.x);
        self.y = self.y.min(other.y);
        self.width = right - self.x;
        self.height = bottom - self.y;
    }
}

fn blocks(panes: &[ListedPane]) -> Vec<Block> {
    let mut sorted: Vec<&ListedPane> = panes
        .iter()
        .filter(|pane| pane.is_terminal() && !pane.is_floating)
        .collect();
    sorted.sort_by_key(|pane| (pane.pane_y, pane.pane_x, pane.id));
    let mut blocks: Vec<Block> = Vec::new();
    for pane in sorted {
        let block = Block {
            surfaces: vec![pane.id],
            x: pane.pane_x,
            y: pane.pane_y,
            width: pane.pane_columns,
            height: pane.pane_rows,
        };
        match blocks.iter_mut().find(|held| held.same_rectangle(&block)) {
            Some(held) => held.surfaces.push(pane.id),
            None => blocks.push(block),
        }
    }
    merge_stacks(blocks)
}

fn merge_stacks(mut blocks: Vec<Block>) -> Vec<Block> {
    blocks.sort_by_key(|block| (block.x, block.width, block.y));
    let mut merged: Vec<Block> = Vec::new();
    let mut column: Vec<Block> = Vec::new();
    let mut collapsed: Vec<Block> = Vec::new();
    for block in blocks {
        if let Some(first) = column.first()
            && (first.x != block.x || first.width != block.width)
        {
            flush_column(&mut merged, &mut column, &mut collapsed);
        }
        if block.height == 1 && collapsed.last().is_none_or(|last| last.bottom() == block.y) {
            collapsed.push(block);
            continue;
        }
        let mut big = block;
        let below_is_big = collapsed.last().is_some_and(|last| last.bottom() == big.y);
        let above_is_stack = column.last().is_some_and(|last| {
            last.surfaces.len() > 1 && last.bottom() == collapsed.first().map_or(big.y, |c| c.y)
        });
        if below_is_big && !above_is_stack {
            for part in std::mem::take(&mut collapsed).into_iter().rev() {
                let mut stack = part;
                stack.absorb(big);
                big = stack;
            }
        } else {
            attach_above(&mut column, &mut collapsed);
        }
        column.push(big);
    }
    flush_column(&mut merged, &mut column, &mut collapsed);
    merged.sort_by_key(|block| (block.y, block.x));
    merged
}

fn attach_above(column: &mut Vec<Block>, collapsed: &mut Vec<Block>) {
    let Some(first) = collapsed.first() else {
        return;
    };
    match column.last_mut() {
        Some(previous) if previous.bottom() == first.y => {
            for part in collapsed.drain(..) {
                previous.absorb(part);
            }
        }
        _ => column.append(collapsed),
    }
}

fn flush_column(merged: &mut Vec<Block>, column: &mut Vec<Block>, collapsed: &mut Vec<Block>) {
    if column.is_empty() && collapsed.len() > 1 {
        let mut parts = collapsed.drain(..);
        if let Some(mut stack) = parts.next() {
            for part in parts {
                stack.absorb(part);
            }
            column.push(stack);
        }
    } else {
        attach_above(column, collapsed);
    }
    merged.append(column);
}

/// The split layout of a session's tiled terminal panes, from their geometry.
///
/// Panes in one rectangle (Zellij suppresses all but one) and a column of one-row panes beside the expanded one (a
/// stack) form one leaf with several surfaces. The panes are cut apart by a full-height line (side by side) or a
/// full-width line (down), recursively. When no line separates them, they sit side by side in equal parts. `None` when
/// the session has no such pane.
#[must_use]
pub fn pane_tree(session: &str, panes: &[ListedPane]) -> Option<PaneTree> {
    let blocks = blocks(panes);
    if blocks.is_empty() {
        None
    } else {
        Some(build(session, blocks))
    }
}

fn leaf(session: &str, block: &Block) -> PaneTree {
    let surfaces: Vec<SurfaceId> = block
        .surfaces
        .iter()
        .map(|number| SurfaceId(format!("{session}:{number}")))
        .collect();
    let first = block.surfaces.first().copied().unwrap_or_default();
    PaneTree::Leaf {
        pane: PaneId(format!("{session}:{first}")),
        surfaces,
    }
}

fn build(session: &str, blocks: Vec<Block>) -> PaneTree {
    if let [only] = blocks.as_slice() {
        return leaf(session, only);
    }
    for side_by_side in [true, false] {
        if let Some((ratio, groups)) = cut(&blocks, side_by_side) {
            return PaneTree::Split {
                down: !side_by_side,
                ratio,
                parts: groups
                    .into_iter()
                    .map(|group| build(session, group))
                    .collect(),
            };
        }
    }
    let mut ordered = blocks;
    ordered.sort_by_key(|block| (block.x, block.y));
    PaneTree::Split {
        down: false,
        ratio: 0.5,
        parts: ordered.iter().map(|block| leaf(session, block)).collect(),
    }
}

const fn span(block: &Block, side_by_side: bool) -> (i32, i32) {
    if side_by_side {
        (block.x, block.right())
    } else {
        (block.y, block.bottom())
    }
}

fn cut(blocks: &[Block], side_by_side: bool) -> Option<(f64, Vec<Vec<Block>>)> {
    let low = blocks.iter().map(|b| span(b, side_by_side).0).min()?;
    let high = blocks.iter().map(|b| span(b, side_by_side).1).max()?;
    let lines: BTreeSet<i32> = blocks
        .iter()
        .map(|b| span(b, side_by_side).1)
        .filter(|&end| end < high)
        .filter(|&line| {
            blocks.iter().all(|b| {
                let (start, end) = span(b, side_by_side);
                end <= line || start >= line
            })
        })
        .collect();
    let first = *lines.first()?;
    let mut groups: Vec<Vec<Block>> = vec![Vec::new(); lines.len() + 1];
    for block in blocks {
        let start = span(block, side_by_side).0;
        let slot = lines.iter().filter(|&&line| line <= start).count();
        if let Some(group) = groups.get_mut(slot) {
            group.push(block.clone());
        }
    }
    let total = high - low;
    let ratio = if total > 0 {
        f64::from(first - low) / f64::from(total)
    } else {
        0.5
    };
    Some((ratio, groups))
}

fn now_ms() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_millis()).ok())
}

fn is_gone(error: &HostError) -> bool {
    match error {
        HostError::Failed { message, .. } => {
            let message = message.to_ascii_lowercase();
            message.contains("not found") || message.contains("no session named")
        }
        HostError::Run { .. }
        | HostError::TimedOut { .. }
        | HostError::Parse { .. }
        | HostError::NotRunning
        | HostError::Missing(_) => false,
    }
}

fn tolerate_gone(result: Result<(), HostError>) -> Result<(), HostError> {
    match result {
        Err(error) if is_gone(&error) => Ok(()),
        other => other,
    }
}

fn tolerate_no_client(result: Result<(), HostError>) -> Result<(), HostError> {
    match result {
        Err(HostError::Failed { message, .. }) if message.contains(NO_CLIENT) => Ok(()),
        other => tolerate_gone(other),
    }
}

fn control(c: char) -> Option<char> {
    c.is_ascii_alphabetic().then(|| c.to_ascii_lowercase())
}

fn split_id(id: &str) -> Result<(&str, u32), HostError> {
    id.rsplit_once(':')
        .and_then(|(session, number)| Some((session, number.parse().ok()?)))
        .ok_or_else(|| {
            HostError::Missing(format!("`{id}` is not a Zellij pane id (`<session>:<n>`)"))
        })
}

fn terminal(number: u32) -> String {
    format!("terminal_{number}")
}

/// Zellij behind a [`Runner`].
#[derive(Debug)]
pub struct Zellij<R> {
    runner: R,
    labels: PathBuf,
    shell: PathBuf,
    notes: std::sync::Mutex<Vec<String>>,
}

impl<R: Runner> Zellij<R> {
    /// A host that runs commands through `runner` and keeps the pane labels under `labels`, one file per pane
    /// (`<labels>/<session>/<n>.label`; `<HEADWORK_HOME>/host/zellij` in practice).
    pub fn new(runner: R, labels: PathBuf) -> Self {
        Self {
            runner,
            labels,
            shell: crate::shell::default_shell(),
            notes: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// The same host opening `shell` in the panes [`TerminalHost::split`] makes.
    #[must_use]
    pub fn with_shell(self, shell: PathBuf) -> Self {
        Self { shell, ..self }
    }

    fn label_file(&self, session: &str, number: u32) -> PathBuf {
        self.labels.join(session).join(format!("{number}.label"))
    }

    fn write_label(&self, session: &str, number: u32, label: &str) -> Result<(), HostError> {
        let file = self.label_file(session, number);
        let write = |file: &Path| -> std::io::Result<()> {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(file, label)
        };
        write(&file).map_err(|error| {
            HostError::Missing(format!(
                "writing the label file {}: {error}",
                file.display()
            ))
        })
    }

    fn read_label(&self, session: &str, number: u32) -> Option<String> {
        std::fs::read_to_string(self.label_file(session, number))
            .ok()
            .map(|label| label.trim().to_owned())
            .filter(|label| !label.is_empty())
    }

    fn drop_label(&self, session: &str, number: u32) {
        drop(std::fs::remove_file(self.label_file(session, number)));
    }

    fn prune_labels(&self, session: &str, listed: &[ListedPane]) {
        let Ok(entries) = std::fs::read_dir(self.labels.join(session)) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let number = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".label"))
                .and_then(|stem| stem.parse::<u32>().ok());
            if let Some(number) = number
                && !listed.iter().any(|pane| pane.id == number)
            {
                drop(std::fs::remove_file(path));
            }
        }
    }

    fn session_listing(&self) -> Result<String, HostError> {
        match self.runner.run(None, &["list-sessions", "-n"]) {
            Ok(text) => Ok(text),
            Err(HostError::Failed { message, .. }) if message.contains("No active") => {
                Ok(String::new())
            }
            Err(error) => Err(error),
        }
    }

    fn sessions(&self) -> Result<Vec<String>, HostError> {
        self.session_listing().map(|text| parse_sessions(&text))
    }

    fn clients(&self, session: &str) -> Result<Vec<u32>, HostError> {
        self.act(session, None, &["action", "list-clients"])
            .map(|text| parse_clients(&text))
    }

    fn deliver_notice(&self, session: &str, text: &str) -> Result<bool, HostError> {
        let clients = match self.clients(session) {
            Ok(clients) => clients,
            Err(error) if is_gone(&error) => return Ok(false),
            Err(error) => return Err(error),
        };
        if clients.is_empty() {
            return Ok(false);
        }
        let pane = match self.terminals(session) {
            Ok(listed) => listed.first().map(|pane| pane.id),
            Err(error) if is_gone(&error) => return Ok(false),
            Err(error) => return Err(error),
        };
        let Some(pane) = pane else {
            return Ok(false);
        };
        let sent = self.act(
            session,
            Some(pane),
            &[
                "prompt",
                "notify",
                text,
                "--title",
                "headwork",
                "--timeout",
                "10s",
            ],
        );
        match sent {
            Ok(_) => Ok(true),
            Err(HostError::Failed { message, .. }) if message.contains(NO_CLIENT) => Ok(false),
            Err(error) if is_gone(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn note(&self, text: String) {
        if let Ok(mut notes) = self.notes.lock() {
            notes.push(text);
        }
    }

    fn listed(&self, session: &str) -> Result<Vec<ListedPane>, HostError> {
        let args = ["-s", session, "action", "list-panes", "--json", "--all"];
        let text = self.runner.run(None, &args)?;
        parse_panes(&text).map_err(|source| HostError::Parse {
            command: args.join(" "),
            source,
        })
    }

    fn terminals(&self, session: &str) -> Result<Vec<ListedPane>, HostError> {
        Ok(self
            .listed(session)?
            .into_iter()
            .filter(ListedPane::is_terminal)
            .collect())
    }

    fn act(&self, session: &str, pane: Option<u32>, rest: &[&str]) -> Result<String, HostError> {
        let mut args = vec!["-s", session];
        args.extend_from_slice(rest);
        let pane = pane.map(|number| number.to_string());
        self.runner.run(pane.as_deref(), &args)
    }

    fn act_on(&self, surface: &SurfaceId, rest: &[&str]) -> Result<String, HostError> {
        let (session, number) = split_id(surface.as_str())?;
        let target = terminal(number);
        let mut args = vec!["action"];
        args.extend_from_slice(rest);
        args.extend(["--pane-id", &target]);
        self.act(session, None, &args)
    }

    fn typed(&self, surface: &SurfaceId, text: &str) -> Result<(), HostError> {
        let (session, number) = split_id(surface.as_str())?;
        let target = terminal(number);
        self.act(
            session,
            None,
            &["action", "write-chars", "--pane-id", &target, "--", text],
        )
        .map(drop)
    }

    fn keyed(&self, surface: &SurfaceId, key: &str) -> Result<(), HostError> {
        self.act_on(surface, &["send-keys", key]).map(drop)
    }

    fn started(
        &self,
        session: &str,
        pane: Option<u32>,
        flags: &[&str],
        cwd: Option<&Path>,
        label: &str,
        argv: &[String],
    ) -> Result<u32, HostError> {
        let cwd = cwd.map(|cwd| cwd.display().to_string());
        let mut words = vec!["run", "--close-on-exit", "--no-focus"];
        if let Some(cwd) = &cwd {
            words.extend(["--cwd", cwd]);
        }
        words.extend(["--name", label]);
        words.extend_from_slice(flags);
        words.push("--");
        words.extend(argv.iter().map(String::as_str));
        let printed = self.act(session, pane, &words)?;
        printed
            .trim()
            .strip_prefix("terminal_")
            .and_then(|number| number.parse().ok())
            .ok_or_else(|| {
                HostError::Missing(format!(
                    "`zellij run` in session `{session}` printed `{}`, not a pane id",
                    printed.trim()
                ))
            })
    }

    fn split_at(
        &self,
        session: &str,
        pane: u32,
        down: bool,
    ) -> Result<(PaneId, SurfaceId), HostError> {
        let all = self.listed(session)?;
        self.close_floating_plugins(session, &all);
        let panes: Vec<&ListedPane> = all.iter().filter(|pane| pane.is_terminal()).collect();
        let cwd = panes
            .iter()
            .find(|listed| listed.id == pane)
            .and_then(|listed| listed.pane_cwd.clone())
            .map(PathBuf::from);
        let argv = [self.shell.display().to_string()];
        let direction = if down { "down" } else { "right" };
        let created = self.started(
            session,
            Some(pane),
            &["--direction", direction],
            cwd.as_deref(),
            "shell",
            &argv,
        )?;
        self.write_label(session, created, "shell")?;
        let id = format!("{session}:{created}");
        Ok((PaneId(id.clone()), SurfaceId(id)))
    }

    fn close_floating_plugins(&self, session: &str, listed: &[ListedPane]) {
        for pane in listed.iter().filter(|pane| pane.is_floating_plugin()) {
            let target = format!("plugin_{}", pane.id);
            drop(self.act(
                session,
                None,
                &["action", "close-pane", "--pane-id", &target],
            ));
        }
    }

    fn first_pane(&self, session: &str) -> Result<u32, HostError> {
        let tree = pane_tree(session, &self.listed(session)?)
            .ok_or_else(|| HostError::Missing(format!("session `{session}` has no pane")))?;
        let cell = tree
            .cells()
            .into_iter()
            .next()
            .ok_or_else(|| HostError::Missing(format!("session `{session}` has no pane")))?;
        split_id(cell.pane.as_str()).map(|(_, number)| number)
    }

    fn wait_for_session(&self, session: &str) -> Result<(), HostError> {
        let mut last = None;
        for attempt in 0..25 {
            match self.terminals(session) {
                Ok(panes) if !panes.is_empty() => return Ok(()),
                Ok(_) => {}
                Err(error) => last = Some(error),
            }
            if attempt < 24 {
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        Err(last
            .unwrap_or_else(|| HostError::Missing(format!("session `{session}` opened no pane"))))
    }

    fn notice(&self, session: &str, pane: u32, text: &str) -> Result<(), HostError> {
        tolerate_no_client(
            self.act(
                session,
                Some(pane),
                &[
                    "prompt",
                    "notify",
                    text,
                    "--title",
                    "headwork",
                    "--timeout",
                    "10s",
                ],
            )
            .map(drop),
        )
    }
}

impl<R: Runner> TerminalHost for Zellij<R> {
    fn ping(&self) -> Result<(), HostError> {
        match self.runner.run(None, &["--version"]) {
            Ok(_) => Ok(()),
            Err(HostError::Run { .. } | HostError::Failed { .. }) => Err(HostError::NotRunning),
            Err(error) => Err(error),
        }
    }

    fn workspaces(&self) -> Result<Vec<Workspace>, HostError> {
        Ok(self
            .sessions()?
            .into_iter()
            .map(|name| Workspace {
                id: WorkspaceId(name.clone()),
                title: name,
            })
            .collect())
    }

    fn ensure_workspace(&self, title: &str, cwd: &Path) -> Result<(WorkspaceId, bool), HostError> {
        let name = session_name(title);
        let listing = self.session_listing()?;
        if parse_sessions(&listing).contains(&name) {
            return Ok((WorkspaceId(name), false));
        }
        if parse_exited_sessions(&listing).contains(&name) {
            tolerate_gone(self.runner.run(None, &["delete-session", &name]).map(drop))?;
            drop(std::fs::remove_dir_all(self.labels.join(&name)));
            self.note(format!(
                "deleted the exited Zellij session `{name}` before creating it again, so its old panes are not resurrected"
            ));
        }
        self.runner.attach(&name, cwd)?;
        self.wait_for_session(&name)?;
        self.close_floating_plugins(&name, &self.listed(&name)?);
        Ok((WorkspaceId(name), true))
    }

    fn spawn(
        &self,
        workspace: &WorkspaceId,
        cwd: &Path,
        label: &str,
        argv: &[String],
        target: &Target,
    ) -> Result<Pane, HostError> {
        let session = workspace.as_str();
        let (near, flags, replaced): (Option<u32>, &[&str], bool) = match target {
            Target::Tab => (None, &[], false),
            Target::Pane { pane, replace_tab } => {
                let (pane_session, number) = split_id(pane.as_str())?;
                if pane_session != session {
                    return Err(HostError::Missing(format!(
                        "pane `{pane}` is not in workspace `{workspace}`"
                    )));
                }
                if *replace_tab {
                    (Some(number), &["--in-place", "--close-replaced-pane"], true)
                } else {
                    (Some(number), &["--stacked"], false)
                }
            }
        };
        let created = self.started(session, near, flags, Some(cwd), label, argv)?;
        self.write_label(session, created, label)?;
        if let (true, Some(old)) = (replaced, near) {
            self.drop_label(session, old);
        }
        let id = format!("{session}:{created}");
        Ok(Pane {
            agent: AgentId(id.clone()),
            surface: SurfaceId(id),
            workspace: Some(workspace.clone()),
            label: label.to_owned(),
            command: command_line(argv),
            running: true,
            pid: None,
            started_ms: now_ms(),
        })
    }

    fn layout(&self, workspace: &WorkspaceId) -> Result<PaneTree, HostError> {
        let session = workspace.as_str();
        pane_tree(session, &self.listed(session)?)
            .ok_or_else(|| HostError::Missing(format!("workspace `{workspace}` has no pane")))
    }

    fn split(&self, beside: &SurfaceId, down: bool) -> Result<(PaneId, SurfaceId), HostError> {
        let (session, _) = split_id(beside.as_str())?;
        let first = self.first_pane(session)?;
        self.split_at(session, first, down)
    }

    fn split_pane(
        &self,
        workspace: &WorkspaceId,
        pane: &PaneId,
    ) -> Result<(PaneId, SurfaceId), HostError> {
        let (session, number) = split_id(pane.as_str())?;
        if session != workspace.as_str() {
            return Err(HostError::Missing(format!(
                "pane `{pane}` is not in workspace `{workspace}`"
            )));
        }
        self.split_at(session, number, false)
    }

    fn close_pane(&self, pane: &PaneId) -> Result<(), HostError> {
        self.close_surface(&SurfaceId(pane.as_str().to_owned()))
    }

    fn panes(&self) -> Result<Vec<Pane>, HostError> {
        let mut programs = Vec::new();
        for session in self.sessions()? {
            let listed = match self.listed(&session) {
                Ok(listed) => listed,
                Err(error) if is_gone(&error) => continue,
                Err(error) => return Err(error),
            };
            self.prune_labels(&session, &listed);
            for pane in listed.iter().filter(|pane| pane.is_terminal()) {
                let label = self.read_label(&session, pane.id);
                if label.is_none() && !pane.is_program() {
                    continue;
                }
                let id = format!("{session}:{}", pane.id);
                programs.push(Pane {
                    agent: AgentId(id.clone()),
                    surface: SurfaceId(id),
                    workspace: Some(WorkspaceId(session.clone())),
                    label: label.unwrap_or_else(|| pane.title.clone()),
                    command: pane.command(),
                    running: !pane.exited,
                    pid: None,
                    started_ms: None,
                });
            }
        }
        Ok(programs)
    }

    fn surfaces(&self, workspace: &WorkspaceId) -> Result<Vec<SurfaceId>, HostError> {
        let session = workspace.as_str();
        Ok(self
            .terminals(session)?
            .into_iter()
            .map(|pane| SurfaceId(format!("{session}:{}", pane.id)))
            .collect())
    }

    fn surface_states(&self) -> Result<Vec<SurfaceState>, HostError> {
        let mut states = Vec::new();
        for session in self.sessions()? {
            let listed = match self.terminals(&session) {
                Ok(listed) => listed,
                Err(error) if is_gone(&error) => continue,
                Err(error) => return Err(error),
            };
            for pane in listed
                .iter()
                .filter(|pane| pane.is_program() && !pane.exited)
            {
                let state = pane.state();
                states.push(SurfaceState {
                    surface: SurfaceId(format!("{session}:{}", pane.id)),
                    state: state.to_owned(),
                    session_id: pane.session_id(),
                    blocked_reason: if state == "blocked" {
                        pane.blocked_reason()
                    } else {
                        None
                    },
                });
            }
        }
        Ok(states)
    }

    fn read_screen(&self, surface: &SurfaceId, lines: u32) -> Result<Screen, HostError> {
        let (session, number) = split_id(surface.as_str())?;
        let pane = self
            .terminals(session)?
            .into_iter()
            .find(|pane| pane.id == number);
        let dump = self.act_on(surface, &["dump-screen"])?;
        Ok(viewport_screen(
            &dump,
            pane.as_ref().and_then(ListedPane::columns),
            pane.as_ref().and_then(ListedPane::cursor_cell),
            lines,
        ))
    }

    fn send_text(&self, surface: &SurfaceId, text: &str) -> Result<(), HostError> {
        self.typed(surface, text)
    }

    fn send_key(&self, surface: &SurfaceId, key: Key) -> Result<(), HostError> {
        match key {
            Key::Enter => self.keyed(surface, "Enter"),
            Key::Escape => self.keyed(surface, "Esc"),
            Key::Char(c) => self.typed(surface, &c.to_string()),
            Key::Ctrl(c) => {
                let letter = control(c)
                    .ok_or_else(|| HostError::Missing(format!("no Ctrl key for `{c}`")))?;
                self.keyed(surface, &format!("Ctrl {letter}"))
            }
        }
    }

    fn focus(
        &self,
        _workspace: Option<&WorkspaceId>,
        surface: &SurfaceId,
    ) -> Result<(), HostError> {
        let (session, number) = split_id(surface.as_str())?;
        let target = terminal(number);
        self.act(session, None, &["action", "focus-pane-id", &target])
            .map(drop)
    }

    fn rename_surface(&self, surface: &SurfaceId, title: &str) -> Result<(), HostError> {
        let (session, number) = split_id(surface.as_str())?;
        let target = terminal(number);
        self.act(
            session,
            None,
            &["action", "rename-pane", "--pane-id", &target, title],
        )
        .map(drop)
    }

    fn close_surface(&self, surface: &SurfaceId) -> Result<(), HostError> {
        let (session, number) = split_id(surface.as_str())?;
        let closed = self.act_on(surface, &["close-pane"]).map(drop);
        self.drop_label(session, number);
        tolerate_gone(closed)
    }

    fn close_workspace(&self, workspace: &WorkspaceId) -> Result<(), HostError> {
        let session = workspace.as_str();
        tolerate_gone(self.runner.run(None, &["kill-session", session]).map(drop))?;
        tolerate_gone(
            self.runner
                .run(None, &["delete-session", session])
                .map(drop),
        )?;
        drop(std::fs::remove_dir_all(self.labels.join(session)));
        Ok(())
    }

    fn kill_agent(&self, agent: &AgentId) -> Result<(), HostError> {
        self.close_surface(&SurfaceId(agent.as_str().to_owned()))
    }

    fn show_blocked(
        &self,
        surface: &SurfaceId,
        question: &str,
        choices: &[Choice],
    ) -> Result<(), HostError> {
        let (session, number) = split_id(surface.as_str())?;
        let listed = match self.terminals(session) {
            Ok(listed) => listed,
            Err(error) if is_gone(&error) => return Ok(()),
            Err(error) => return Err(error),
        };
        let Some(pane) = listed.iter().find(|pane| pane.id == number) else {
            return Ok(());
        };
        let answers = choices
            .iter()
            .map(|choice| {
                if choice.label.starts_with(&choice.key) {
                    choice.label.clone()
                } else {
                    format!("{} {}", choice.key, choice.label)
                }
            })
            .collect::<Vec<_>>()
            .join(" \u{b7} ");
        let shown = if answers.is_empty() {
            question.to_owned()
        } else {
            format!("{question} ({answers})")
        };
        let base = pane
            .title
            .split_once(BLOCKED_MARK)
            .map_or(pane.title.as_str(), |(base, _)| base);
        tolerate_gone(self.rename_surface(surface, &format!("{base}{BLOCKED_MARK}{shown}")))?;
        self.notice(session, number, &format!("needs you: {shown}"))
    }

    fn clear_blocked(&self, surface: &SurfaceId) -> Result<(), HostError> {
        let (session, number) = split_id(surface.as_str())?;
        let listed = match self.terminals(session) {
            Ok(listed) => listed,
            Err(error) if is_gone(&error) => return Ok(()),
            Err(error) => return Err(error),
        };
        let Some(pane) = listed.iter().find(|pane| pane.id == number) else {
            return Ok(());
        };
        match pane.title.split_once(BLOCKED_MARK) {
            Some((base, _)) => tolerate_gone(self.rename_surface(surface, base)),
            None => Ok(()),
        }
    }

    fn take_notes(&self) -> Vec<String> {
        self.notes
            .lock()
            .map(|mut notes| std::mem::take(&mut *notes))
            .unwrap_or_default()
    }

    fn notify(&self, text: &str) -> Result<(), HostError> {
        let sessions = self.sessions()?;
        if sessions.is_empty() {
            return Ok(());
        }
        let mut delivered = false;
        for session in &sessions {
            if self.deliver_notice(session, text)? {
                delivered = true;
            }
        }
        if delivered {
            return Ok(());
        }
        Err(HostError::Failed {
            command: "prompt notify".to_owned(),
            message: format!("{NO_CLIENT} to any session to answer the prompt"),
        })
    }
}
