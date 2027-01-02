//! Just enough shell parsing to see which programs a Bash command runs.
//!
//! The parser splits a command line into simple commands at `;`, `&`, `|`, newlines, parentheses and backticks outside
//! quotes, and each simple command into words with quotes and backslashes removed. It strips leading assignments and
//! wrappers such as `env`, `sudo`, `nice`, `timeout` and `rtk`, keeping the names of the variables they set or remove
//! ([`SimpleCommand::changed_env`]; `env -S` strings are read as words again), and descends into `bash -c "<script>"`
//! (also `-lc`, `-ec` and other option clusters holding `c`) and the command lines of launchers (`cmd /c`,
//! `powershell -Command`, `Start-Process`, `Invoke-Expression`). A launcher's single command-line word is read again with
//! its backslashes kept (cmd and PowerShell do not escape with them; cmd's `^` carets are dropped), and several words are
//! read as they are. Redirections (`2>&1`, `>> log`, `&> /dev/null`, `< input`) are dropped with their targets, so they
//! never read as arguments, and the `&` of `2>&1` does not end a command. Here-document bodies are data, not commands, and
//! are skipped up to their terminator. Each command also knows the shell it runs in ([`SimpleCommand::reaches`]): a
//! pipeline's commands, a backgrounded one (`&`), a group in parentheses, braces, `$(...)`, backticks or `${...}` and
//! those a launcher starts run in a shell of their own, and an and-or element that may be skipped is kept apart. It is a
//! pattern matcher for hooks, not a shell: what it cannot see stays allowed, except a launcher nested past [`MAX_DEPTH`]
//! and `powershell -EncodedCommand`, which it reports as [`SimpleCommand::unreadable`] for the guard to refuse.
//!
//! A command behind a reserved word (`do headwork park`, `then ! x`) keeps that word as its program in [`commands`];
//! [`keyword_commands`] reads what such a line runs, for the checks of commands reserved for the user alone.

use std::collections::{BTreeMap, VecDeque};
use std::iter::Peekable;
use std::str::Chars;

/// Programs that only run the rest of their words.
const WRAPPERS: &[&str] = &[
    "env", "sudo", "command", "exec", "nohup", "time", "rtk", "nice", "ionice", "stdbuf", "setsid",
    "timeout", "winpty", "chrt", "taskset",
];

/// Options of `env`, `sudo`, `command`, `exec`, `nohup`, `time` and `rtk` that take a value, such as `env -u NAME` and
/// `sudo -u user`. `-a` is `exec -a NAME`, `sudo -a type` and `env -a NAME` (`--argv0`).
const WITH_VALUE: &[&str] = &[
    "-u", "--unset", "-C", "--chdir", "-g", "--user", "--group", "-a", "--argv0",
];

/// How deep the reader descends into launchers and `bash -c` scripts; a deeper one is [`Unreadable::TooDeep`].
pub const MAX_DEPTH: u8 = 4;

/// Whether a wrapper's option word takes the next word as its value: [`WITH_VALUE`] for the older wrappers (`env` adds
/// BSD's `-P altpath`), each newer wrapper its own list (`nice -n N`, `ionice -c N -n N`, `stdbuf -o MODE`,
/// `timeout -s SIG -k DUR`, `chrt -T ns`), none for `setsid`, `winpty` and `taskset`.
fn takes_value(wrapper: &str, flag: &str) -> bool {
    match wrapper {
        "nice" => matches!(flag, "-n" | "--adjustment"),
        "ionice" => matches!(
            flag,
            "-c" | "--class"
                | "-n"
                | "--classdata"
                | "-p"
                | "--pid"
                | "-P"
                | "--pgid"
                | "-u"
                | "--uid"
        ),
        "stdbuf" => matches!(
            flag,
            "-i" | "-o" | "-e" | "--input" | "--output" | "--error"
        ),
        "timeout" => matches!(flag, "-s" | "--signal" | "-k" | "--kill-after"),
        "chrt" => matches!(
            flag,
            "-T" | "--sched-runtime" | "-P" | "--sched-period" | "-D" | "--sched-deadline"
        ),
        "setsid" | "winpty" | "taskset" => false,
        "env" => flag == "-P" || WITH_VALUE.contains(&flag),
        _ => WITH_VALUE.contains(&flag),
    }
}

/// The words a wrapper reads after its options and before the program: the duration of `timeout 5 cmd`, the priority of
/// `chrt 10 cmd` and the mask of `taskset 0x3 cmd`.
fn positionals(wrapper: &str) -> usize {
    usize::from(matches!(wrapper, "timeout" | "chrt" | "taskset"))
}

/// The words `rtk` puts before the real command.
const RTK_VERBS: &[&str] = &["bypass", "proxy"];

/// Reserved words of the shell that stand in front of a command it runs.
const KEYWORDS: &[&str] = &["if", "then", "elif", "else", "while", "until", "do", "!"];

/// Shells whose `-c` argument is parsed again, and whose script argument becomes the program.
const SHELLS: &[&str] = &["bash", "sh", "zsh", "dash"];

/// One simple command: the program first, then its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimpleCommand {
    words: Vec<String>,
    env: Vec<String>,
    assignments: Vec<String>,
    outer: Vec<String>,
    scope: Vec<usize>,
    moved: bool,
    ored: bool,
    nested: bool,
    unreadable: Option<Unreadable>,
}

/// What a command a launcher or `bash -c` starts inherits: the variables set or removed for it, the `NAME=value` words
/// among them, and the path of shells it runs in (see [`SimpleCommand::reaches`]).
#[derive(Debug, Default, Clone)]
struct Inherited {
    env: Vec<String>,
    assignments: Vec<String>,
    scope: Vec<usize>,
    moved: bool,
    depth: u8,
}

/// The commands read so far, those read past a reserved word ([`keyword_commands`]), and how many shells have been
/// numbered.
#[derive(Debug, Default)]
struct Reader {
    out: Vec<SimpleCommand>,
    behind: Vec<SimpleCommand>,
    shells: usize,
    quoted: bool,
    whole: bool,
}

/// The wider reading of a line that only the commands reserved for the user get (`guard/reserved.rs`): the commands of
/// [`commands`] and [`keyword_commands`], with those of the `$(...)` and backticks inside double quotes among them.
#[derive(Debug)]
pub(super) struct WideReading {
    /// The commands as [`commands`] orders them.
    pub(super) commands: Vec<SimpleCommand>,
    /// The commands behind reserved words.
    pub(super) behind: Vec<SimpleCommand>,
    shells: usize,
}

impl WideReading {
    /// Reads a Bash line.
    pub(super) fn bash(line: &str) -> Self {
        Self::read(line, Escapes::Bash)
    }

    /// Reads a PowerShell line, with its backslashes kept.
    pub(super) fn powershell(line: &str) -> Self {
        Self::read(line, Escapes::Literal)
    }

    fn read(line: &str, escapes: Escapes) -> Self {
        let mut reader = Reader {
            quoted: true,
            ..Reader::default()
        };
        reader.line(line, escapes, &Inherited::default());
        Self {
            commands: reader.out,
            behind: reader.behind,
            shells: reader.shells,
        }
    }

    /// Reads `words` as a command standing where `command` stands: the commands it runs, then those behind reserved words.
    pub(super) fn again(
        &mut self,
        command: &SimpleCommand,
        words: &[String],
    ) -> (Vec<SimpleCommand>, Vec<SimpleCommand>) {
        let mut reader = Reader {
            quoted: true,
            shells: self.shells,
            ..Reader::default()
        };
        let inherited = Inherited {
            env: command.env.clone(),
            assignments: command
                .outer
                .iter()
                .chain(&command.assignments)
                .cloned()
                .collect(),
            scope: command.scope.clone(),
            moved: command.moved,
            depth: 0,
        };
        reader.words(words, &inherited);
        self.shells = reader.shells;
        (reader.out, reader.behind)
    }
}

/// Why the reader could not see what a command runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    /// A launcher or `bash -c` nested deeper than [`MAX_DEPTH`].
    TooDeep,
    /// `powershell` or `pwsh` with `-EncodedCommand` (`-enc`, `-ec`, `-e`, any prefix), whose script is base64.
    Encoded,
}

/// How a shell (`bash`, `sh`, `zsh`, `dash`) is invoked: read from its options as bash reads them. Short options start
/// with `-` or `+` and cluster (`-lc`, `-ex`, `+x`); each `o` or `O` in a cluster takes the next word (`-o pipefail`,
/// `+O extglob`); `--rcfile` and `--init-file` take one too; `--` or `-` ends the options. The first word after them is
/// the command string with `-c`, else the script.
#[derive(Debug, Default)]
struct ShellInvocation {
    command_string: bool,
    stdin_flag: bool,
    info: bool,
    operand: Option<usize>,
}

impl ShellInvocation {
    fn read(args: &[String]) -> Self {
        let mut found = Self::default();
        let mut at = 0;
        while let Some(word) = args.get(at) {
            if word == "--" || word == "-" {
                at += 1;
                break;
            }
            if let Some(long) = word.strip_prefix("--") {
                at += if matches!(long, "rcfile" | "init-file") {
                    2
                } else {
                    1
                };
                found.info |= matches!(long, "version" | "help");
                continue;
            }
            let minus = word.starts_with('-');
            let Some(cluster) = word
                .strip_prefix('-')
                .or_else(|| word.strip_prefix('+'))
                .filter(|cluster| !cluster.is_empty())
            else {
                break;
            };
            let mut values = 0;
            for option in cluster.chars() {
                match option {
                    'c' if minus => found.command_string = true,
                    's' if minus => found.stdin_flag = true,
                    'o' | 'O' => values += 1,
                    _ => {}
                }
            }
            at += 1 + values;
        }
        found.operand = (at < args.len()).then_some(at);
        found
    }

    /// Whether the shell reads its script from stdin: no `-c`, no `--version` or `--help`, and no script or `-s`.
    const fn reads_stdin(&self) -> bool {
        !self.command_string && !self.info && (self.operand.is_none() || self.stdin_flag)
    }
}

/// What [`SimpleCommand::changed_env`] lists when `env -i`, `env -` or `env --ignore-environment` clears every variable.
pub const ALL_VARIABLES: &str = "*";

impl SimpleCommand {
    /// The program as written, such as `./scripts/ship.sh`.
    #[must_use]
    pub fn program(&self) -> &str {
        self.words.first().map_or("", String::as_str)
    }

    /// The program's base name, lower case, without `.exe` or `.cmd`.
    #[must_use]
    pub fn program_name(&self) -> String {
        base_name(self.program())
    }

    /// The arguments after the program.
    #[must_use]
    pub fn args(&self) -> &[String] {
        self.words.get(1..).unwrap_or_default()
    }

    /// The variables the command line sets or removes for this command, as written: leading `NAME=value` words (also
    /// after a wrapper, as in `time NAME=value`), `env NAME=value`, `env -u NAME` (`-uNAME`, `--unset NAME`,
    /// `--unset=NAME`), and those of an enclosing `bash -c`; [`ALL_VARIABLES`] when `env` clears them all. A command of
    /// assignments alone (`NAME=value;`) has no program and lists them: it changes the variable for the rest of the line,
    /// and an exported one for every command after it.
    #[must_use]
    pub fn changed_env(&self) -> &[String] {
        &self.env
    }

    /// The `NAME=value` words this command's own line writes, as name and value with quotes and backslashes removed as the
    /// shell removes them: leading assignments, those after a wrapper (`env NAME=value`, `time NAME=value`) and those of a
    /// command of assignments alone. Unlike [`SimpleCommand::changed_env`] it leaves out an enclosing `bash -c`'s, so each
    /// written word is listed by exactly one command.
    pub fn own_assignments(&self) -> impl Iterator<Item = (&str, &str)> {
        self.assignments
            .iter()
            .filter_map(|word| word.split_once('='))
    }

    /// The `NAME=value` words the launchers and `bash -c` that started this command wrote for it (`NAME=v bash -c '..'`,
    /// `env NAME=v cmd /c ..`), outermost first, as name and value; [`SimpleCommand::own_assignments`] follow them.
    pub fn inherited_assignments(&self) -> impl Iterator<Item = (&str, &str)> {
        self.outer.iter().filter_map(|word| word.split_once('='))
    }

    /// Whether a change of the shell's own state this command makes (an `export`, an assignment alone, an `unset`) is
    /// still in effect when `later`, read after it on the same line, runs: this command runs in the shell that runs
    /// `later` or in one that encloses it. A pipeline's commands, a backgrounded one, those in parentheses or a
    /// substitution, and those a launcher or `bash -c` starts each run in a shell of their own, which `later` sees only
    /// from inside.
    #[must_use]
    pub fn reaches(&self, later: &Self) -> bool {
        later.scope.starts_with(&self.scope)
    }

    /// Whether the command stands inside a substitution of the line.
    #[must_use]
    pub(super) const fn is_nested(&self) -> bool {
        self.nested
    }

    /// Whether a `||` stands before the command in its and-or list, or in one around it, so it may run although a command
    /// before it failed or did not run.
    #[must_use]
    pub const fn follows_or(&self) -> bool {
        self.ored
    }

    /// Whether a wrapper or launcher starts the command in another folder than the line's (`env -C <dir>`, `sudo -D <dir>`,
    /// `Start-Process -WorkingDirectory <dir>`), so a `cd` seen on the line does not tell where it runs.
    #[must_use]
    pub const fn starts_elsewhere(&self) -> bool {
        self.moved
    }

    /// Whether the command is a shell that reads its script from stdin: `bash`, `sh`, `zsh` or `dash` with no script and
    /// no `-c` (options only, valued ones such as `-o pipefail` and `+O extglob` included, or `-s` and the script's
    /// arguments; `--version` and `--help` read nothing), a bare `cmd`, `powershell` or `pwsh`, `pwsh -Command -` or
    /// `-File -`, or `Invoke-Expression` (`iex`) with no argument, fed by a pipe. What it runs comes from a pipe or a
    /// here-document, which the reader does not parse as commands.
    #[must_use]
    pub fn reads_stdin(&self) -> bool {
        let name = self.program_name();
        let args = self.args();
        if SHELLS.contains(&name.as_str()) {
            return ShellInvocation::read(args).reads_stdin();
        }
        match name.as_str() {
            "cmd" => args
                .iter()
                .all(|word| word.starts_with('-') || is_cmd_switch(word)),
            "powershell" | "pwsh" => {
                args.iter().all(|word| word.starts_with('-')) || powershell_command(args) == ["-"]
            }
            "invoke-expression" | "iex" => args
                .iter()
                .all(|word| word.eq_ignore_ascii_case("-command")),
            _ => false,
        }
    }

    /// Why the reader could not see what this command runs: a launcher nested too deep or an encoded PowerShell script.
    /// Such a command has no words.
    #[must_use]
    pub const fn unreadable(&self) -> Option<Unreadable> {
        self.unreadable
    }

    /// The words joined by single spaces, slashes forward and a leading `./` dropped from each word, for matching
    /// configured command patterns.
    #[must_use]
    pub fn text(&self) -> String {
        self.words
            .iter()
            .map(|word| normalize_word(word))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Whether the command runs a configured pattern such as `scripts/ship.sh` or `cargo run --release -p render`:
    /// its words, normalized as in [`SimpleCommand::text`], start with the pattern's words, whole. The pattern's first
    /// word also matches a longer path ending in it, so an absolute script path counts; a first word without a slash
    /// matches the program's base name under any folder or Windows extension, so `me-studio publish` matches
    /// `target/release/me-studio.exe publish`. Only the program position counts, so `cat scripts/publish-now.sh` does
    /// not run it; [`commands`] already makes the script argument of `bash script.sh` the program.
    #[must_use]
    pub fn runs(&self, pattern: &str) -> bool {
        let wanted: Vec<String> = pattern.split_whitespace().map(normalize_word).collect();
        if wanted.is_empty() {
            return false;
        }
        wanted.iter().enumerate().all(|(offset, want)| {
            self.words
                .get(offset)
                .map(|word| normalize_word(word))
                .is_some_and(|word| {
                    word == *want
                        || (offset == 0
                            && if want.contains('/') {
                                word.ends_with(&format!("/{want}"))
                            } else {
                                base_name(&word) == base_name(want)
                            })
                })
        })
    }
}

/// A program's name without its folder or a Windows extension, lower case.
pub(super) fn base_name(program: &str) -> String {
    let program = program.replace('\\', "/");
    let base = program
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_lowercase();
    [".exe", ".cmd", ".bat"]
        .iter()
        .find_map(|ext| base.strip_suffix(ext))
        .map_or_else(|| base.clone(), str::to_owned)
}

/// A word with its slashes forward and a leading `./` dropped.
pub(super) fn normalize_word(word: &str) -> String {
    let word = word.replace('\\', "/");
    word.strip_prefix("./")
        .map_or_else(|| word.clone(), str::to_owned)
}

/// The Bash line that runs a program with exactly these arguments: each word in single quotes.
#[must_use]
pub fn quoted_line(argv: &[String]) -> String {
    argv.iter()
        .map(|word| format!("'{}'", word.replace('\'', "'\\''")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Every simple command in a Bash command line, including those inside `bash -c`.
#[must_use]
pub fn commands(line: &str) -> Vec<SimpleCommand> {
    Reader::read(line, Escapes::Bash).out
}

/// [`commands`] with every `$(...)`, backtick pair and `<(...)` left inside the word that holds it, so a command keeps all
/// its words; the commands inside them come before it.
pub(super) fn whole_commands(line: &str) -> Vec<SimpleCommand> {
    let mut reader = Reader {
        quoted: true,
        whole: true,
        ..Reader::default()
    };
    reader.line(line, Escapes::Bash, &Inherited::default());
    reader.out
}

/// The commands of a Bash line that stand behind reserved words, read past them: `headwork park` for `do headwork park`.
///
/// The words are `if`, `then`, `elif`, `else`, `while`, `until`, `do` and `!`, repeated, and the `do` of `for x do`;
/// wrappers and launchers behind them are read too (`then bash -c 'headwork park'`). [`commands`] shows such a command
/// with the reserved word as its program, and sees those in function bodies and `case` arms itself. A reserved word
/// counts only as the first word of a command, so `echo do x` gives nothing, and neither do the heads `for x in a b` and
/// `case x in`.
#[must_use]
pub fn keyword_commands(line: &str) -> Vec<SimpleCommand> {
    Reader::read(line, Escapes::Bash).behind
}

/// Every simple command in a PowerShell line, read as [`commands`] reads Bash but with backslashes kept as written, since
/// PowerShell does not escape with them (`C:\Users\me\headwork.exe`).
#[must_use]
pub fn powershell_commands(line: &str) -> Vec<SimpleCommand> {
    Reader::read(line, Escapes::Literal).out
}

/// [`keyword_commands`] of a PowerShell line, such as the loop in `bash -c 'for x in a; do headwork park; done'`.
#[must_use]
pub fn powershell_keyword_commands(line: &str) -> Vec<SimpleCommand> {
    Reader::read(line, Escapes::Literal).behind
}

/// The words past the reserved words in front of a command ([`KEYWORDS`], `for x do`, and a `time` or `time -p` among
/// them); `None` when none stands there.
fn past_keywords(words: &[String]) -> Option<&[String]> {
    let mut rest = words;
    let mut found = false;
    while let Some((first, tail)) = rest.split_first() {
        let first = first.as_str();
        if KEYWORDS.contains(&first) {
            found = true;
            rest = tail;
        } else if matches!(first, "for" | "select") && tail.get(1).is_some_and(|word| word == "do")
        {
            found = true;
            rest = tail.get(2..).unwrap_or_default();
        } else if first == "time" {
            rest = tail.strip_prefix(&["-p".to_owned()]).unwrap_or(tail);
        } else {
            break;
        }
    }
    found.then_some(rest)
}

/// Whether a backslash escapes the next character (Bash) or is an ordinary one (cmd, PowerShell).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Escapes {
    Bash,
    Literal,
}

/// What a launcher runs: one command-line word to read again, or several words to read as they are.
#[derive(Debug)]
enum Launched {
    Line(String),
    Words(Vec<String>),
}

/// Adds `-c` [`GIT_CONFIG_FROM_ENV`] to a `git` command whose stripped leading words (`written` past `words`) set a
/// `GIT_CONFIG*` variable.
fn mark_git_config(written: &[String], words: &mut Vec<String>) {
    let stripped = written
        .get(..written.len() - words.len())
        .unwrap_or_default();
    if stripped
        .iter()
        .any(|word| is_assignment(word) && word.starts_with("GIT_CONFIG"))
        && words
            .first()
            .is_some_and(|program| base_name(program) == "git")
    {
        words.splice(
            1..1,
            [String::from("-c"), format!("{GIT_CONFIG_FROM_ENV}=env")],
        );
    }
}

impl Reader {
    fn read(line: &str, escapes: Escapes) -> Self {
        let mut reader = Self::default();
        reader.line(line, escapes, &Inherited::default());
        reader
    }

    /// A new shell inside `outer`'s: its scope path is `outer`'s with a fresh number after it.
    fn shell(&mut self, outer: &[usize]) -> Vec<usize> {
        self.shells += 1;
        outer.iter().copied().chain([self.shells]).collect()
    }

    fn line(&mut self, line: &str, escapes: Escapes, inherited: &Inherited) {
        let mut numbers: BTreeMap<usize, usize> = BTreeMap::new();
        let reading = Reading {
            quoted: self.quoted,
            whole: self.whole,
        };
        for written in split_numbered(line, escapes, 0, reading).0 {
            let mut scope = inherited.scope.clone();
            for local in written.path {
                let global = *numbers.entry(local).or_insert_with(|| {
                    self.shells += 1;
                    self.shells
                });
                scope.push(global);
            }
            let inherited = Inherited {
                scope,
                ..inherited.clone()
            };
            let (first, first_behind) = (self.out.len(), self.behind.len());
            self.keywords(&written.words, &inherited);
            self.words(&written.words, &inherited);
            if written.nested {
                for command in self.out.iter_mut().skip(first) {
                    command.nested = true;
                }
            }
            if written.ored {
                let behind = self.behind.iter_mut().skip(first_behind);
                for command in self.out.iter_mut().skip(first).chain(behind) {
                    command.ored = true;
                }
            }
        }
    }

    /// Reads what a command behind reserved words runs into `behind`, leaving `out` as it is.
    fn keywords(&mut self, written: &[String], inherited: &Inherited) {
        if let Some(rest) = past_keywords(written) {
            let out = std::mem::take(&mut self.out);
            self.words(rest, inherited);
            let read = std::mem::replace(&mut self.out, out);
            self.behind.extend(read);
        }
    }

    /// Adds a command read as written, in the shell and launcher `inherited` names.
    fn push(
        &mut self,
        words: Vec<String>,
        env: Vec<String>,
        assignments: Vec<String>,
        inherited: &Inherited,
        moved: bool,
    ) {
        self.out.push(SimpleCommand {
            words,
            env,
            assignments,
            outer: inherited.assignments.clone(),
            scope: inherited.scope.clone(),
            moved,
            ored: false,
            nested: false,
            unreadable: None,
        });
    }

    fn words(&mut self, written: &[String], inherited: &Inherited) {
        let depth = inherited.depth;
        let Unwrapped {
            mut words,
            env: own,
            assignments,
            moved,
        } = unwrap(written);
        let moved = moved || inherited.moved;
        let outer = inherited.assignments.clone();
        let scope = inherited.scope.clone();
        if words.is_empty() {
            if !own.is_empty() {
                self.push(words, own, assignments, inherited, moved);
            }
            return;
        }
        let env: Vec<String> = inherited.env.iter().cloned().chain(own).collect();
        mark_git_config(written, &mut words);
        let name = words
            .first()
            .map_or_else(String::new, |program| base_name(program));
        let args = words.get(1..).unwrap_or_default();
        let unreadable = |reason: Unreadable, env: Vec<String>| SimpleCommand {
            words: Vec::new(),
            env,
            assignments: assignments.clone(),
            outer: outer.clone(),
            scope: scope.clone(),
            moved,
            ored: false,
            nested: false,
            unreadable: Some(reason),
        };
        let launched_by = |reader: &mut Self, env: Vec<String>| Inherited {
            env,
            assignments: outer.iter().chain(&assignments).cloned().collect(),
            scope: reader.shell(&scope),
            moved: moved || launches_elsewhere(&name, args),
            depth: depth + 1,
        };
        if matches!(name.as_str(), "powershell" | "pwsh") && powershell_encoded(args) {
            self.out.push(unreadable(Unreadable::Encoded, env));
            return;
        }
        if let Some(launched) = launched(&name, &words) {
            if depth >= MAX_DEPTH {
                self.out.push(unreadable(Unreadable::TooDeep, env));
                return;
            }
            let child = launched_by(self, env);
            match launched {
                Launched::Line(text) => self.line(&text, Escapes::Literal, &child),
                Launched::Words(inner) => self.words(&inner, &child),
            }
            return;
        }
        if SHELLS.contains(&name.as_str()) {
            let shell = ShellInvocation::read(args);
            let operand = shell.operand.and_then(|at| args.get(at..));
            if shell.command_string {
                if let Some(script) = operand.and_then(<[String]>::first) {
                    if depth >= MAX_DEPTH {
                        self.out.push(unreadable(Unreadable::TooDeep, env));
                    } else {
                        let child = launched_by(self, env);
                        self.line(script, Escapes::Bash, &child);
                    }
                }
                return;
            }
            if let Some(script) = operand
                && !shell.stdin_flag
            {
                self.push(script.to_vec(), env, assignments, inherited, moved);
                return;
            }
        }
        self.push(words, env, assignments, inherited, moved);
    }
}

/// Whether a launcher's options name the folder it starts in: `-WorkingDirectory` (any prefix from `-wo`) and `-wd` of
/// PowerShell and `Start-Process`, `/d <folder>` of `start`.
fn launches_elsewhere(name: &str, args: &[String]) -> bool {
    let options: &[&str] = match name {
        "powershell" | "pwsh" | "start-process" | "saps" => &["-wo", "-wd"],
        "start" => &["-wo", "-wd", "/d"],
        _ => return false,
    };
    args.iter().any(|arg| {
        let arg = arg.to_lowercase();
        options.iter().any(|option| arg.starts_with(option))
    })
}

/// What a launcher runs: `cmd /c ...` (switches such as `/c`, `//c`, `/s`, `/v:on` skipped, `^` carets dropped),
/// `powershell` or `pwsh` (options skipped up to `-Command`, `-c` or `-File`), PowerShell's `Start-Process` (`saps`,
/// `start`: the file and `-ArgumentList`, other parameters skipped) and `Invoke-Expression` (`iex`). One word is a command
/// line to read again ([`Launched::Line`]), several are read as they are, and `Start-Process` gives its program and its
/// arguments split. `None` for another program, a launcher with nothing to run, or `pwsh -Command -`, which reads stdin.
fn launched(name: &str, words: &[String]) -> Option<Launched> {
    let args = words.get(1..).unwrap_or_default();
    let rest: Vec<String> = match name {
        "cmd" => args
            .iter()
            .skip_while(|word| is_cmd_switch(word))
            .map(|word| word.replace('^', ""))
            .collect(),
        "powershell" | "pwsh" => {
            let rest = powershell_command(args);
            if rest == ["-"] {
                return None;
            }
            rest.to_vec()
        }
        "start-process" | "saps" | "start" => {
            let rest = start_process(args);
            return (!rest.is_empty()).then_some(Launched::Words(rest));
        }
        "invoke-expression" | "iex" => args
            .iter()
            .filter(|word| !word.eq_ignore_ascii_case("-command"))
            .cloned()
            .collect(),
        _ => return None,
    };
    match <[String; 1]>::try_from(rest) {
        Ok([line]) => Some(Launched::Line(line)),
        Err(rest) => (!rest.is_empty()).then_some(Launched::Words(rest)),
    }
}

/// The `powershell` and `pwsh` options that take the next word as their value.
const POWERSHELL_VALUED: &[&str] = &[
    "-executionpolicy",
    "-ep",
    "-ex",
    "-windowstyle",
    "-w",
    "-version",
    "-v",
    "-inputformat",
    "-if",
    "-outputformat",
    "-of",
    "-o",
    "-configurationname",
    "-workingdirectory",
    "-wd",
    "-settingsfile",
    "-custompipename",
    "-encodedcommand",
    "-ec",
    "-e",
];

/// Whether a `powershell` or `pwsh` call passes `-EncodedCommand` (any prefix of it, such as `-enc` or `-e`, or `-ec`)
/// before `-Command` or `-File`. Every word up to those is read, values included: PowerShell takes any unique prefix of
/// an option (`-exec bypass`, `-win hidden`), so a word without a dash never ends the search.
fn powershell_encoded(args: &[String]) -> bool {
    let mut at = 0;
    while let Some(word) = args.get(at) {
        let lower = word.to_lowercase();
        let Some(option) = lower.strip_prefix('-') else {
            at += 1;
            continue;
        };
        let name = option.split(':').next().unwrap_or_default();
        if name.is_empty() {
            return false;
        }
        if "encodedcommand".starts_with(name) || name == "ec" {
            return true;
        }
        if "command".starts_with(name) || name == "file" || name == "f" {
            return false;
        }
        at += if POWERSHELL_VALUED.contains(&lower.as_str()) {
            2
        } else {
            1
        };
    }
    false
}

/// Whether a word is a `cmd` switch: one or two slashes, a letter, and nothing more or a `:` and its value.
fn is_cmd_switch(word: &str) -> bool {
    word.strip_prefix("//")
        .or_else(|| word.strip_prefix('/'))
        .is_some_and(|body| {
            let mut chars = body.chars();
            chars.next().is_some_and(|c| c.is_ascii_alphabetic())
                && matches!(chars.next(), None | Some(':'))
        })
}

/// The words a `powershell` or `pwsh` call runs: those after `-Command` (or a prefix of it, such as `-c`) or `-File`, or
/// from the first word that is no option on.
fn powershell_command(args: &[String]) -> &[String] {
    let mut at = 0;
    while let Some(word) = args.get(at) {
        let lower = word.to_lowercase();
        let Some(option) = lower.strip_prefix('-') else {
            break;
        };
        if (!option.is_empty() && "command".starts_with(option))
            || option == "file"
            || option == "f"
        {
            at += 1;
            break;
        }
        at += if POWERSHELL_VALUED.contains(&lower.as_str()) {
            2
        } else {
            1
        };
    }
    args.get(at..).unwrap_or_default()
}

/// The program and arguments a `Start-Process` call starts: its positional words, `-FilePath` and `-ArgumentList`
/// (commas of an argument array read as blanks); its switches and other parameters with their values are skipped, and so
/// are `cmd start` switches (`/b`, `/wait`, `/d <folder>`). The program stays one word, backslashes and all; the other
/// words are split at blanks, quotes kept together and backslashes kept.
fn start_process(args: &[String]) -> Vec<String> {
    let mut kept = start_process_words(args).into_iter();
    kept.next()
        .into_iter()
        .chain(kept.flat_map(|word| split(&word, Escapes::Literal).into_iter().flatten()))
        .collect()
}

fn start_process_words(args: &[String]) -> Vec<String> {
    const SWITCHES: &[&str] = &[
        "wait",
        "nonewwindow",
        "passthru",
        "usenewenvironment",
        "loaduserprofile",
        "whatif",
        "confirm",
    ];
    let mut kept = Vec::new();
    let mut at = 0;
    while let Some(word) = args.get(at) {
        let lower = word.to_lowercase();
        let parameter = lower
            .strip_prefix('-')
            .map(|name| name.trim_end_matches(':'))
            .filter(|name| !name.is_empty());
        if let Some(name) = parameter {
            if "filepath".starts_with(name) || "argumentlist".starts_with(name) || name == "args" {
                kept.extend(args.get(at + 1).map(|value| value.replace(',', " ")));
                at += 2;
            } else if SWITCHES.iter().any(|switch| switch.starts_with(name)) {
                at += 1;
            } else {
                at += 2;
            }
        } else if is_cmd_switch(word) {
            at += if lower == "/d" { 2 } else { 1 };
        } else {
            kept.push(word.replace(',', " "));
            at += 1;
        }
    }
    kept
}

/// The `-c` key a command gets when a `GIT_CONFIG*` assignment in front of it was stripped.
///
/// Such variables set git configuration the command line does not show, so the guard counts the command as configured
/// the way an explicit `-c` is.
pub const GIT_CONFIG_FROM_ENV: &str = "push.from-environment";

/// A command's words past its leading assignments and wrappers ([`unwrap`]).
#[derive(Debug)]
struct Unwrapped {
    /// The program and its arguments.
    words: Vec<String>,
    /// The variables the assignments and wrappers set or remove, as [`SimpleCommand::changed_env`] lists them.
    env: Vec<String>,
    /// The `NAME=value` words among them.
    assignments: Vec<String>,
    /// Whether `env` or `sudo` starts the program in another folder ([`chdir_option`]).
    moved: bool,
}

/// The command's words past its leading assignments and wrappers, the variables those set or remove, and the assignment
/// words themselves.
fn unwrap(words: &[String]) -> Unwrapped {
    let mut env = Vec::new();
    let mut assignments = Vec::new();
    let mut moved = false;
    let mut rest: VecDeque<String> = words.iter().cloned().collect();
    while let Some(first) = rest.front().cloned() {
        if is_assignment(&first) {
            env.extend(assigned_name(&first));
            assignments.push(first);
            rest.pop_front();
            continue;
        }
        let wrapper = first.to_lowercase();
        if !WRAPPERS.contains(&wrapper.as_str()) {
            break;
        }
        let sets_env = wrapper == "env";
        rest.pop_front();
        if first == "rtk"
            && rest
                .front()
                .is_some_and(|verb| RTK_VERBS.contains(&verb.as_str()))
        {
            rest.pop_front();
        }
        while let Some(flag) = rest.front().cloned() {
            let chdir = chdir_option(&wrapper, &flag);
            moved |= chdir.is_some();
            let folder_follows =
                chdir == Some(true) && (wrapper == "sudo" || flag.starts_with("--"));
            if folder_follows || takes_value(&wrapper, &flag) {
                rest.pop_front();
                let value = rest.pop_front();
                if sets_env && matches!(flag.as_str(), "-u" | "--unset") {
                    env.extend(value);
                }
            } else if is_assignment(&flag) {
                rest.pop_front();
                env.extend(assigned_name(&flag));
                assignments.push(flag);
            } else if flag.starts_with('-') {
                rest.pop_front();
                if sets_env {
                    env_option(&flag, &mut rest, &mut env);
                }
            } else {
                break;
            }
        }
        for _ in 0..positionals(&wrapper) {
            rest.pop_front();
        }
    }
    Unwrapped {
        words: rest.into(),
        env,
        assignments,
        moved,
    }
}

/// Whether an option word of `env` or `sudo` changes the folder the program starts in, and if so whether the folder is the
/// next word: `--chdir <dir>`, `--chdir=<dir>` and its abbreviations, `env -C <dir>`, `sudo -D <dir>`, also attached
/// (`-C<dir>`) and at the end of a short cluster (`-iC <dir>`).
fn chdir_option(wrapper: &str, flag: &str) -> Option<bool> {
    let (shortest, letter, valued) = match wrapper {
        "env" => ("--c", 'C', "uSCaP"),
        "sudo" => ("--chd", 'D', "uUgCDRTphrtac"),
        _ => return None,
    };
    if flag.starts_with("--") {
        let (name, value) = flag
            .split_once('=')
            .map_or((flag, None), |(name, value)| (name, Some(value)));
        return (name.starts_with(shortest) && "--chdir".starts_with(name))
            .then_some(value.is_none());
    }
    let mut cluster = flag.strip_prefix('-')?.chars();
    let option = cluster.find(|option| valued.contains(*option))?;
    (option == letter).then(|| cluster.next().is_none())
}

/// What an `env` option word (already taken off `rest`) sets, removes or clears, taking its value off `rest` when the
/// value is the next word: `-uNAME`, `--unset=NAME`, a short cluster ending in `u` (`-vu NAME`); [`ALL_VARIABLES`] for
/// `-i`, `-`, `--ignore-environment` and a short cluster holding `i` (`-iu NAME`). `-S` and `--split-string` take a string
/// of words `env` splits and reads as its own arguments: those words go back in front of `rest`, so their assignments and
/// program are read as written, and [`ALL_VARIABLES`] is recorded too, so a command hidden in the string by a form the
/// reader misses still counts as changing every variable.
fn env_option(flag: &str, rest: &mut VecDeque<String>, env: &mut Vec<String>) {
    if let Some(name) = flag.strip_prefix("--unset=") {
        env.push(name.to_owned());
        return;
    }
    if flag == "-" || flag == "--ignore-environment" {
        env.push(ALL_VARIABLES.to_owned());
        return;
    }
    if let Some(string) = flag.strip_prefix("--split-string=") {
        split_string(string, rest, env);
        return;
    }
    if flag == "--split-string" {
        if let Some(string) = rest.pop_front() {
            split_string(&string, rest, env);
        }
        return;
    }
    let Some(cluster) = flag
        .strip_prefix('-')
        .filter(|cluster| !cluster.starts_with('-'))
    else {
        return;
    };
    for (at, option) in cluster.char_indices() {
        if option == 'i' {
            env.push(ALL_VARIABLES.to_owned());
            continue;
        }
        if !matches!(option, 'u' | 'S' | 'C' | 'a' | 'P') {
            continue;
        }
        let attached = cluster
            .get(at + option.len_utf8()..)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let value = attached.or_else(|| rest.pop_front());
        match (option, value) {
            ('u', Some(name)) => env.push(name),
            ('S', Some(string)) => split_string(&string, rest, env),
            _ => {}
        }
        return;
    }
}

/// Puts the words of an `env -S` string back in front of `rest` and records [`ALL_VARIABLES`].
fn split_string(string: &str, rest: &mut VecDeque<String>, env: &mut Vec<String>) {
    env.push(ALL_VARIABLES.to_owned());
    for word in split(string, Escapes::Bash).into_iter().flatten().rev() {
        rest.push_front(word);
    }
}

/// The name of a `NAME=value` word.
fn assigned_name(word: &str) -> Option<String> {
    is_assignment(word)
        .then(|| word.split_once('=').map(|(name, _)| name.to_owned()))
        .flatten()
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        let mut chars = name.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quote {
    None,
    Single,
    Double,
}

/// One simple command's words as [`split_numbered`] reads them, and the path of shells it runs in, numbered within the line
/// ([`Shells`]): empty for the line's own shell.
#[derive(Debug)]
struct Written {
    words: Vec<String>,
    path: Vec<usize>,
    ored: bool,
    nested: bool,
}

/// A group that runs its commands in a shell of their own: parentheses (a subshell, `$(...)`), braces (counted as one
/// too, so a function body, a piped or a backgrounded group never reaches past itself) and backticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
    Paren,
    Brace,
    Backtick,
}

/// How the and-or element being read was joined to the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    /// It is the first element of its list: it always runs.
    First,
    /// After `&&`.
    And,
    /// After `||`.
    Or,
}

/// What ends a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Separator {
    /// `;`, a newline, a comment or a group's edge.
    List,
    /// `|` or `|&`.
    Pipe,
    /// A single `&`.
    Background,
    /// `&&`.
    And,
    /// `||`.
    Or,
}

/// The shells [`split_numbered`] numbers within one line, and where the command being read stands among them.
///
/// A command's path is the open groups' numbers, then the number of its and-or element when that element may not run
/// (after `||`, or after `&&` past a `||`, see [`Shells::join`]), then a number of its own when it is a pipeline's command
/// or backgrounded. A change of shell state made by one command is seen by a later one whose path starts with its path
/// ([`SimpleCommand::reaches`]), so an `export` in a pipeline, a group or a skipped element reaches nothing after it.
#[derive(Debug, Default)]
struct Shells {
    next: usize,
    frames: Vec<Frame>,
    base: Vec<usize>,
    element: Option<usize>,
    link: Option<Link>,
    piped: bool,
    joined: bool,
    or: Ored,
}

/// Whether a `||` stands before the commands read now: in their and-or list (`here`), or in a list around the group they are
/// in (`around`), which a new list inside the group keeps.
#[derive(Debug, Default, Clone, Copy)]
struct Ored {
    here: bool,
    around: bool,
}

/// An open group: its kind and the state of the enclosing shell to restore when it closes.
#[derive(Debug)]
struct Frame {
    group: Group,
    base: Vec<usize>,
    element: Option<usize>,
    link: Option<Link>,
    or: Ored,
}

impl Shells {
    const fn fresh(&mut self) -> usize {
        self.next += 1;
        self.next
    }

    /// The path a command gets, ended by `separator`.
    fn path(&mut self, separator: Separator) -> Vec<usize> {
        let mut path = self.base.clone();
        path.extend(self.element);
        if self.piped || matches!(separator, Separator::Pipe | Separator::Background) {
            path.push(self.fresh());
        }
        path
    }

    /// Notes what `separator` does to the next command; `empty` when the command it ends had no words.
    fn after(&mut self, separator: Separator, empty: bool) {
        match separator {
            Separator::Pipe => self.piped = true,
            Separator::And | Separator::Or => {
                self.or.here |= separator == Separator::Or;
                self.join(separator);
                self.piped = false;
                self.joined = true;
            }
            Separator::List if empty && self.joined => {}
            Separator::List | Separator::Background => {
                self.element = None;
                self.link = None;
                self.or.here = self.or.around;
                self.piped = false;
                self.joined = false;
            }
        }
        if !empty {
            self.joined = matches!(separator, Separator::And | Separator::Or);
        }
    }

    /// Starts the next and-or element after `&&` or `||`. Its commands see the ones before only when every element
    /// before it ran: after `&&` that follows the list's first element or an unbroken run of `&&`, it shares that run's
    /// number; after `||`, or after `&&` past a `||`, it gets a number of its own, so nothing it changes reaches later
    /// elements that may run without it.
    fn join(&mut self, separator: Separator) {
        let link = self.link.unwrap_or(Link::First);
        let next = if separator == Separator::And {
            Link::And
        } else {
            Link::Or
        };
        self.element = match (link, next) {
            (Link::And, Link::And) => self.element,
            _ => Some(self.fresh()),
        };
        self.link = Some(next);
    }

    fn open(&mut self, group: Group) {
        let mut base = self.base.clone();
        base.extend(self.element);
        base.push(self.fresh());
        self.frames.push(Frame {
            group,
            base: std::mem::replace(&mut self.base, base),
            element: self.element.take(),
            link: self.link.take(),
            or: self.or,
        });
        self.or.around = self.or.here;
        self.piped = false;
        self.joined = false;
    }

    fn close(&mut self, group: Group) {
        let Some(at) = self.frames.iter().rposition(|frame| frame.group == group) else {
            return;
        };
        if let Some(frame) = self.frames.drain(at..).next() {
            self.base = frame.base;
            self.element = frame.element;
            self.link = frame.link;
            self.or.here |= frame.or.here;
            self.or.around = frame.or.around;
        }
        self.piped = false;
        self.joined = false;
    }

    fn backtick(&mut self) {
        if self
            .frames
            .iter()
            .any(|frame| frame.group == Group::Backtick)
        {
            self.close(Group::Backtick);
        } else {
            self.open(Group::Backtick);
        }
    }
}

/// How [`split_numbered`] reads substitutions: with `quoted`, the commands of a `$(...)` or backticks inside double quotes
/// come too, before the command whose word holds them; with `whole`, an unquoted one stays in its word the same way.
#[derive(Debug, Default, Clone, Copy)]
struct Reading {
    quoted: bool,
    whole: bool,
}

/// The commands and words [`split_numbered`] has read so far, and the shells they run in.
#[derive(Debug, Default)]
struct Builder {
    commands: Vec<Written>,
    words: Vec<String>,
    word: String,
    in_word: bool,
    redirect_target: bool,
    shells: Shells,
    reading: Reading,
}

impl Builder {
    fn push(&mut self, c: char) {
        self.word.push(c);
        self.in_word = true;
    }

    /// Ends the word being read; a redirection's target is dropped instead of kept.
    fn end_word(&mut self) {
        if self.in_word {
            let done = std::mem::take(&mut self.word);
            if !std::mem::take(&mut self.redirect_target) {
                self.words.push(done);
            }
            self.in_word = false;
        }
    }

    fn end_command(&mut self) {
        self.end_by(Separator::List);
    }

    /// Ends the command being read at `separator`.
    fn end_by(&mut self, separator: Separator) {
        self.end_word();
        self.redirect_target = false;
        let words: Vec<String> = std::mem::take(&mut self.words)
            .into_iter()
            .filter(|word| word != "$")
            .collect();
        let empty = words.is_empty();
        if !empty {
            let path = self.shells.path(separator);
            let ored = self.shells.or.here;
            self.commands.push(Written {
                words,
                path,
                ored,
                nested: false,
            });
        }
        self.shells.after(separator, empty);
    }

    /// Ends the command at an operator outside quotes (`;`, `&`, `&&`, `|`, `||`, `|&`, a parenthesis, a backtick, a
    /// brace) and notes the shell the next one runs in.
    fn operator(&mut self, c: char, chars: &mut Peekable<Chars<'_>>) {
        match c {
            '|' if chars.next_if_eq(&'|').is_some() => self.end_by(Separator::Or),
            '|' => {
                chars.next_if_eq(&'&');
                self.end_by(Separator::Pipe);
            }
            '&' if chars.next_if_eq(&'&').is_some() => self.end_by(Separator::And),
            '&' => self.end_by(Separator::Background),
            '(' => {
                self.end_command();
                self.shells.open(Group::Paren);
            }
            ')' => {
                self.end_command();
                self.shells.close(Group::Paren);
            }
            '{' => {
                self.end_command();
                self.shells.open(Group::Brace);
            }
            '}' => {
                self.end_command();
                self.shells.close(Group::Brace);
            }
            '`' => {
                self.end_command();
                self.shells.backtick();
            }
            _ => self.end_command(),
        }
    }

    /// Commands split from inside a `${...}` substitution, in a shell of their own, placed before the command whose word
    /// holds it, since they run first.
    fn substituted(&mut self, inside: &str, escapes: Escapes) {
        let mut base = self.shells.base.clone();
        base.extend(self.shells.element);
        base.push(self.shells.fresh());
        let (inner, next) = split_numbered(inside, escapes, self.shells.next, self.reading);
        self.shells.next = next;
        self.commands
            .extend(inner.into_iter().map(|written| Written {
                path: base.iter().copied().chain(written.path).collect(),
                nested: true,
                ..written
            }));
    }

    /// Starts a redirection at its first `>` or `<`: digits read just before it are its descriptor, not a word.
    fn redirect(&mut self, chars: &mut Peekable<Chars<'_>>) {
        if self.in_word && !self.word.is_empty() && self.word.bytes().all(|b| b.is_ascii_digit()) {
            self.word.clear();
            self.in_word = false;
        } else {
            self.end_word();
        }
        self.redirect_target = redirection(chars);
    }

    fn finish(mut self) -> (Vec<Written>, usize) {
        self.end_command();
        (self.commands, self.shells.next)
    }
}

/// Splits a line into simple commands, each a list of words.
fn split(line: &str, escapes: Escapes) -> Vec<Vec<String>> {
    split_numbered(line, escapes, 0, Reading::default())
        .0
        .into_iter()
        .map(|written| written.words)
        .collect()
}

/// Splits a line into simple commands, each a list of words with the path of shells it runs in, numbered after `first`; also
/// gives the last number used. `reading` says how substitutions are read.
fn split_numbered(
    line: &str,
    escapes: Escapes,
    first: usize,
    reading: Reading,
) -> (Vec<Written>, usize) {
    let mut out = Builder {
        shells: Shells {
            next: first,
            ..Shells::default()
        },
        reading,
        ..Builder::default()
    };
    let mut quote = Quote::None;
    let mut heredocs: Vec<Heredoc> = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Quote::Single => {
                if c == '\'' {
                    quote = Quote::None;
                } else {
                    out.push(c);
                }
            }
            Quote::Double => match c {
                '"' => quote = Quote::None,
                '\\' if escapes == Escapes::Bash => match chars.peek() {
                    Some(&next @ ('"' | '\\' | '$' | '`')) => {
                        out.push(next);
                        chars.next();
                    }
                    _ => out.push(c),
                },
                '$' | '`' if out.reading.quoted => {
                    out.push(c);
                    quoted_substitution(c, &mut chars, &mut out, escapes);
                }
                _ => out.push(c),
            },
            Quote::None => match c {
                '\'' => {
                    quote = Quote::Single;
                    out.in_word = true;
                }
                '"' => {
                    quote = Quote::Double;
                    out.in_word = true;
                }
                '\\' if escapes == Escapes::Bash => {
                    if let Some(next) = chars.next()
                        && next != '\n'
                    {
                        out.push(next);
                    }
                }
                '#' if !out.in_word => {
                    for skipped in chars.by_ref() {
                        if skipped == '\n' {
                            break;
                        }
                    }
                    out.end_command();
                    skip_heredocs(&mut chars, &mut heredocs);
                }
                '<' if chars.next_if_eq(&'<').is_some() => {
                    out.end_word();
                    heredocs.extend(heredoc_start(&mut chars));
                }
                '\n' => {
                    out.end_command();
                    skip_heredocs(&mut chars, &mut heredocs);
                }
                '<' if out.reading.whole && chars.peek() == Some(&'(') => {
                    out.push(c);
                    quoted_substitution('$', &mut chars, &mut out, escapes);
                }
                '>' | '<' => out.redirect(&mut chars),
                '&' if chars.next_if_eq(&'>').is_some() => {
                    out.end_word();
                    out.redirect_target = redirection(&mut chars);
                }
                '$' if out.reading.whole && chars.peek() == Some(&'(') => {
                    out.push(c);
                    quoted_substitution(c, &mut chars, &mut out, escapes);
                }
                '`' if out.reading.whole && escapes == Escapes::Bash => {
                    out.push(c);
                    quoted_substitution(c, &mut chars, &mut out, escapes);
                }
                '$' => dollar(&mut chars, &mut out, escapes),
                '{' if out.in_word && gh_placeholder(&chars).is_some() => {
                    out.push(c);
                    for _ in 0..gh_placeholder(&chars).unwrap_or(0) {
                        chars.next().into_iter().for_each(|inner| out.push(inner));
                    }
                }
                ';' | '&' | '|' | '(' | ')' | '`' | '{' | '}' => out.operator(c, &mut chars),
                c if c.is_whitespace() => out.end_word(),
                c => out.push(c),
            },
        }
    }
    out.finish()
}

/// The length of the rest of a `gh api` placeholder (`{owner}`, `{repo}`, `{branch}`) that `chars` stands in, just after
/// its `{`: it is part of the word, not a block.
fn gh_placeholder(chars: &Peekable<Chars<'_>>) -> Option<usize> {
    ["owner}", "repo}", "branch}"]
        .into_iter()
        .find(|rest| chars.clone().take(rest.len()).eq(rest.chars()))
        .map(str::len)
}

/// Reads what follows an unquoted `$`: an ANSI-C quote (`$'...'`, Bash only) or a `${...}` expansion, whose text the
/// reader also reads as commands unless it names a plain variable; anything else leaves just the `$` in the word.
fn dollar(chars: &mut Peekable<Chars<'_>>, out: &mut Builder, escapes: Escapes) {
    if escapes == Escapes::Bash && chars.next_if_eq(&'\'').is_some() {
        ansi_c_quote(chars, out);
        return;
    }
    out.push('$');
    match braced_expansion(chars) {
        Braced::No => {}
        Braced::Closed(inside) => {
            for _ in 0..inside.chars().count() + 2 {
                chars.next();
            }
            out.push('{');
            inside.chars().for_each(|inner| out.push(inner));
            out.push('}');
            if !is_plain_name(&inside) {
                out.substituted(&inside, escapes);
            }
        }
        Braced::Unclosed => {
            let rest: String = chars
                .by_ref()
                .filter(|c| !matches!(c, '\'' | '"'))
                .collect();
            out.end_command();
            out.substituted(&rest, escapes);
        }
    }
}

/// Reads the commands of a `$(...)` or, in Bash, of backticks that `opening`, inside double quotes, starts; the text stays in
/// the word. One that never closes is left as text.
fn quoted_substitution(
    opening: char,
    chars: &mut Peekable<Chars<'_>>,
    out: &mut Builder,
    escapes: Escapes,
) {
    let mut ahead = chars.clone();
    let inside = match opening {
        '$' => ahead
            .next_if_eq(&'(')
            .and_then(|_| substitution_text(&mut ahead)),
        '`' if escapes == Escapes::Bash => backtick_text(&mut ahead),
        _ => None,
    };
    let Some(inside) = inside else { return };
    let read = chars.clone().count().saturating_sub(ahead.clone().count());
    chars.by_ref().take(read).for_each(|c| out.push(c));
    out.substituted(&inside, escapes);
}

/// The text of a `$(...)` whose `(` is read, up to its matching `)`: quotes, comments and here-document bodies close
/// nothing. `None` when it never closes.
fn substitution_text(chars: &mut Peekable<Chars<'_>>) -> Option<String> {
    let mut depth = 1_usize;
    let mut text = String::new();
    let mut heredocs: Vec<Heredoc> = Vec::new();
    let mut starts_word = true;
    while let Some(c) = chars.next() {
        let at_start = std::mem::replace(
            &mut starts_word,
            c.is_whitespace() || matches!(c, ';' | '&' | '|' | '('),
        );
        if c == ')' {
            depth -= 1;
            if depth == 0 {
                return Some(text);
            }
        }
        text.push(c);
        match c {
            '(' => depth += 1,
            '\\' => text.push(chars.next()?),
            '\'' => {
                read_quoted(chars, '\'', &mut text).then_some(())?;
            }
            '"' => double_quoted_text(chars, &mut text)?,
            '`' => {
                read_quoted(chars, '`', &mut text).then_some(())?;
            }
            '#' if at_start => {
                while let Some(skipped) = chars.next_if(|next| *next != '\n') {
                    text.push(skipped);
                }
            }
            '<' if chars.next_if_eq(&'<').is_some() => {
                text.push('<');
                let started = copied(chars, &mut text, heredoc_start);
                heredocs.extend(started);
            }
            '\n' => copied(chars, &mut text, |chars| {
                skip_heredocs(chars, &mut heredocs);
            }),
            _ => {}
        }
    }
    None
}

/// Reads to the `"` that ends a double-quoted text, with every `$(...)` and backtick pair in it read whole; `None` when
/// it never ends.
fn double_quoted_text(chars: &mut Peekable<Chars<'_>>, text: &mut String) -> Option<()> {
    while let Some(c) = chars.next() {
        text.push(c);
        match c {
            '"' => return Some(()),
            '\\' => text.push(chars.next()?),
            '$' if chars.next_if_eq(&'(').is_some() => {
                text.push('(');
                text.push_str(&substitution_text(chars)?);
                text.push(')');
            }
            '`' => {
                read_quoted(chars, '`', text).then_some(())?;
            }
            _ => {}
        }
    }
    None
}

/// The command between backticks whose first one is read, with the backslashes that escape `` ` ``, `\`, `$` and `"` taken
/// off. `None` when they never close.
fn backtick_text(chars: &mut Peekable<Chars<'_>>) -> Option<String> {
    let mut text = String::new();
    while let Some(c) = chars.next() {
        match c {
            '`' => return Some(text),
            '\\' => match chars.next()? {
                escaped @ ('`' | '\\' | '$' | '"') => text.push(escaped),
                other => text.extend([c, other]),
            },
            _ => text.push(c),
        }
    }
    None
}

/// Runs `read` and adds the characters it took off `chars` to `text`.
fn copied<T>(
    chars: &mut Peekable<Chars<'_>>,
    text: &mut String,
    read: impl FnOnce(&mut Peekable<Chars<'_>>) -> T,
) -> T {
    let before: Vec<char> = chars.clone().collect();
    let result = read(chars);
    let taken = before.len().saturating_sub(chars.clone().count());
    text.extend(before.into_iter().take(taken));
    result
}

/// Reads an ANSI-C quote's text into the word (`chars` stands just after `$'`) up to its closing `'`: a backslash takes
/// the next character as written, so `\'` does not close it. Escapes such as `\n` are kept as the letter, enough to tell
/// where the quote ends.
fn ansi_c_quote(chars: &mut Peekable<Chars<'_>>, out: &mut Builder) {
    out.in_word = true;
    while let Some(inner) = chars.next() {
        match inner {
            '\'' => break,
            '\\' => chars
                .next()
                .into_iter()
                .for_each(|escaped| out.push(escaped)),
            _ => out.push(inner),
        }
    }
}

/// What follows a `$`: no braces, a `${...}` that closes (the text between its braces), or one that never closes.
#[derive(Debug, PartialEq, Eq)]
enum Braced {
    /// No `{` follows.
    No,
    /// The braces close; the text between them.
    Closed(String),
    /// The braces, or a quote inside them, never close.
    Unclosed,
}

/// Reads a `${...}` right ahead (`chars` stands just after the `$`) to its matching `}`, with the main reader's quoting:
/// a single quote runs to the next `'`, a double quote to the next unescaped `"` (with `$(...)` and backticks inside it
/// read whole), and a backslash escapes the next character, so a quoted or escaped `}` closes nothing.
///
/// The expansion stays in the current word: its braces never end the command and a `#` inside never starts a comment.
/// Unless the text is a plain name, the caller splits it again, so `${x:-$(cmd)}` still shows `cmd` and `${#x}` hides
/// nothing. When it never closes, the caller reads the rest of the line as words with every quote character dropped, so
/// a quote opened inside the braces cannot hide what follows.
fn braced_expansion(chars: &Peekable<Chars<'_>>) -> Braced {
    let mut ahead = chars.clone();
    if ahead.next_if_eq(&'{').is_none() {
        return Braced::No;
    }
    let mut depth = 1_usize;
    let mut inside = String::new();
    while let Some(c) = ahead.next() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Braced::Closed(inside);
                }
            }
            '\\' => {
                inside.push(c);
                let Some(next) = ahead.next() else {
                    return Braced::Unclosed;
                };
                inside.push(next);
                continue;
            }
            '\'' | '"' | '`' => {
                inside.push(c);
                if !read_quoted(&mut ahead, c, &mut inside) {
                    return Braced::Unclosed;
                }
                continue;
            }
            _ => {}
        }
        inside.push(c);
    }
    Braced::Unclosed
}

/// Reads to the end of a quote opened by `quote` (`'`, `"` or a backtick), pushing what it reads; `false` when it never
/// ends. Inside double quotes a backslash escapes the next character and `$(...)` and backticks are read whole.
fn read_quoted(ahead: &mut Peekable<Chars<'_>>, quote: char, inside: &mut String) -> bool {
    while let Some(c) = ahead.next() {
        inside.push(c);
        if c == quote {
            return true;
        }
        if quote == '\'' {
            continue;
        }
        match c {
            '\\' => match ahead.next() {
                Some(next) => inside.push(next),
                None => return false,
            },
            '`' if quote == '"' && !read_quoted(ahead, '`', inside) => return false,
            '$' if quote == '"'
                && ahead.peek() == Some(&'(')
                && !read_substitution(ahead, inside) =>
            {
                return false;
            }
            _ => {}
        }
    }
    false
}

/// Reads a `$(...)` from its `(` to the matching `)`, with quotes inside read whole; `false` when it never closes.
fn read_substitution(ahead: &mut Peekable<Chars<'_>>, inside: &mut String) -> bool {
    let mut depth = 0_usize;
    while let Some(c) = ahead.next() {
        inside.push(c);
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return true;
                }
            }
            '\'' | '"' | '`' => {
                if !read_quoted(ahead, c, inside) {
                    return false;
                }
            }
            '\\' => match ahead.next() {
                Some(next) => inside.push(next),
                None => return false,
            },
            _ => {}
        }
    }
    false
}

/// A variable name: letters, digits and underscores, at least one.
fn is_plain_name(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Reads the rest of a redirection operator after its first `>` or `<`: a second `>` or a `|` (`>>`, `>|`), then
/// `&` with a descriptor (`>&2`, `2>&-`). Returns whether the next word is the redirection's target, a file the
/// command line names but that is no argument; a process substitution (`>(...)`) has none.
fn redirection(chars: &mut Peekable<Chars<'_>>) -> bool {
    chars.next_if(|c| matches!(c, '>' | '|'));
    if chars.next_if_eq(&'&').is_some() {
        let mut descriptor = false;
        while chars.next_if(|c| c.is_ascii_digit() || *c == '-').is_some() {
            descriptor = true;
        }
        return !descriptor;
    }
    chars.peek() != Some(&'(')
}

/// A here-document whose body starts at the next line.
#[derive(Debug)]
struct Heredoc {
    terminator: String,
    strip_tabs: bool,
}

/// Reads what follows `<<`: a here-document's `-` and terminator, or nothing for a here-string `<<<`.
fn heredoc_start(chars: &mut Peekable<Chars<'_>>) -> Option<Heredoc> {
    if chars.next_if_eq(&'<').is_some() {
        return None;
    }
    let strip_tabs = chars.next_if_eq(&'-').is_some();
    heredoc_terminator(chars).map(|terminator| Heredoc {
        terminator,
        strip_tabs,
    })
}

/// Reads the word after `<<` or `<<-`, quotes removed.
fn heredoc_terminator(chars: &mut Peekable<Chars<'_>>) -> Option<String> {
    while chars.next_if(|c| *c == ' ' || *c == '\t').is_some() {}
    let mut word = String::new();
    let mut quote = Quote::None;
    while let Some(&c) = chars.peek() {
        match (quote, c) {
            (Quote::None, '\'') => quote = Quote::Single,
            (Quote::None, '"') => quote = Quote::Double,
            (Quote::Single, '\'') | (Quote::Double, '"') => quote = Quote::None,
            (Quote::None, '\\') => {
                chars.next();
                if let Some(next) = chars.peek() {
                    word.push(*next);
                }
            }
            (Quote::None, c) if c.is_whitespace() || ";&|()<>`".contains(c) => break,
            (_, c) => word.push(c),
        }
        chars.next();
    }
    (!word.is_empty()).then_some(word)
}

/// Skips the bodies of the pending here-documents, each up to its terminator line.
fn skip_heredocs(chars: &mut Peekable<Chars<'_>>, heredocs: &mut Vec<Heredoc>) {
    for heredoc in heredocs.drain(..) {
        loop {
            let mut line = String::new();
            let mut ended = true;
            for c in chars.by_ref() {
                if c == '\n' {
                    ended = false;
                    break;
                }
                line.push(c);
            }
            let line = line.trim_end_matches('\r');
            let line = if heredoc.strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line
            };
            if line == heredoc.terminator {
                break;
            }
            if ended {
                return;
            }
        }
    }
}

/// What makes a line too involved for [`without_heredoc_bodies`] to strip: substitutions and expansions whose text can
/// come back as words or hide a `<<` (`$(`, backticks, `<(`, `>(`, `${`), ANSI-C quotes (`$'`), arithmetic (`((` and the
/// legacy `$[`, where `<<` shifts) and a line continuation, which bash removes before it reads a terminator.
const INVOLVED: [&str; 9] = ["$(", "`", "<(", ">(", "${", "$'", "((", "$[", "\\\n"];

/// A Bash line with its here-document bodies taken out, terminator lines included; `None` when the line is too involved
/// to tell where bodies are for sure.
///
/// `<<` and `<<-` outside quotes and comments start a body, as bash reads them; the terminator is read as the command
/// reader reads it (quotes removed, `<<-` strips leading tabs, `<<<` is a here-string), and a body runs to its terminator
/// line or the end. The answer is `None` when the line, outside its bodies, holds a substitution (`$(`, backticks, `<(`,
/// `>(`), a `${`, an ANSI-C quote (`$'`), arithmetic (`((`, `$[`) or a word naming `BASH_ENV` or `ENV`, which make a shell read
/// a file a body may have written, or anywhere a line continuation: a scanner that disagrees with bash must not take out
/// text bash runs, so those lines count whole.
#[must_use]
pub fn without_heredoc_bodies(line: &str) -> Option<String> {
    if line.contains("\\\n") {
        return None;
    }
    let mut out = String::with_capacity(line.len());
    let mut quote = Quote::None;
    let mut pending: Vec<Heredoc> = Vec::new();
    let mut previous: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        match quote {
            Quote::Single => {
                if c == '\'' {
                    quote = Quote::None;
                }
            }
            Quote::Double => match c {
                '"' => quote = Quote::None,
                '\\' => out.extend(chars.next()),
                _ => {}
            },
            Quote::None => match c {
                '\'' => quote = Quote::Single,
                '"' => quote = Quote::Double,
                '\\' => out.extend(chars.next()),
                '#' if previous
                    .is_none_or(|before| before.is_whitespace() || ";&|()<>".contains(before)) =>
                {
                    for skipped in chars.by_ref() {
                        out.push(skipped);
                        if skipped == '\n' {
                            break;
                        }
                    }
                    skip_heredocs(&mut chars, &mut pending);
                }
                '<' if chars.peek() == Some(&'<') => {
                    out.extend(chars.next());
                    if chars.peek() == Some(&'<') {
                        out.extend(chars.next());
                    } else {
                        let mut ahead = chars.clone();
                        let heredoc = heredoc_start(&mut ahead);
                        let read = chars.clone().count().saturating_sub(ahead.clone().count());
                        out.extend(chars.by_ref().take(read));
                        pending.extend(heredoc);
                    }
                }
                '\n' => skip_heredocs(&mut chars, &mut pending),
                _ => {}
            },
        }
        previous = Some(c);
    }
    let involved = INVOLVED.iter().any(|mark| out.contains(mark))
        || out
            .split(|c: char| c.is_whitespace() || ";&|()'\"".contains(c))
            .any(|word| {
                let name = word.split_once('=').map_or(word, |(name, _)| name);
                name.eq_ignore_ascii_case("BASH_ENV") || name.eq_ignore_ascii_case("ENV")
            });
    (!involved).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn programs(line: &str) -> Vec<String> {
        commands(line).iter().map(SimpleCommand::text).collect()
    }

    #[test]
    fn a_shell_state_change_reaches_only_its_own_and_enclosed_shells() {
        let table: &[(&str, bool)] = &[
            ("export A=1; b", true),
            ("export A=1 && b", true),
            ("export A=1 || b", true),
            ("{ export A=1; }; b", false),
            ("(export A=1; b)", true),
            ("`export A=1; b`", true),
            ("$(export A=1 && b)", true),
            ("{ export A=1; b; }", true),
            ("x && export A=1 && b", true),
            ("export A=1 && x || b", true),
            ("x && export A=1; b", false),
            ("x || export A=1; b", false),
            ("x || export A=1 && b", false),
            ("x && export A=1 || b", false),
            ("x && export A=1 | b", false),
            ("{ export A=1; } | b", false),
            ("{ export A=1; } & b", false),
            ("x | { x; export A=1; }; b", false),
            ("f() { export A=1; }; b", false),
            ("a &&\n export A=1 && b", true),
            ("export A=1; (b)", true),
            ("export A=1; bash -c 'b'", true),
            ("export A=1; $(b)", true),
            ("export A=1 | b", false),
            ("export A=1 |& b", false),
            ("export A=1 & b", false),
            ("(export A=1); b", false),
            ("$(export A=1); b", false),
            ("`export A=1`; b", false),
            ("bash -c 'export A=1'; b", false),
            ("bash -c 'export A=1'; bash -c 'b'", false),
        ];
        for (line, expected) in table {
            let read = commands(line);
            let first = read.iter().find(|command| command.program() == "export");
            let last = read.iter().find(|command| command.program() == "b");
            assert!(
                first
                    .zip(last)
                    .is_some_and(|(first, last)| first.reaches(last))
                    == *expected,
                "{line}"
            );
        }
    }

    #[test]
    fn a_launched_command_keeps_its_launchers_assignments() {
        let read = commands("A=1 env B=2 bash -c 'C=3 b'");
        let inner = read.iter().find(|command| command.program() == "b");
        assert_eq!(
            inner.map(|command| command.inherited_assignments().collect::<Vec<_>>()),
            Some(vec![("A", "1"), ("B", "2")]),
            "the launchers' words, outermost first"
        );
        assert_eq!(
            inner.map(|command| command.own_assignments().collect::<Vec<_>>()),
            Some(vec![("C", "3")]),
            "its own words apart"
        );
    }

    #[test]
    fn splits_at_operators_outside_quotes() {
        assert_eq!(
            programs("cd x && git commit -m 'a; b' || echo \"c | d\"; ls"),
            ["cd x", "git commit -m a; b", "echo c | d", "ls"],
            "operators inside quotes stay"
        );
    }

    #[test]
    fn redirections_are_no_arguments() {
        assert_eq!(
            programs("headwork update --wait 15 2>&1 | tail -5"),
            ["headwork update --wait 15", "tail -5"],
            "2>&1 neither splits the command nor stays a word"
        );
        assert_eq!(
            programs(
                "git branch -a 2>/dev/null >> out.txt; cat < in.txt &> log &>>log2 >&2 echo >&log3"
            ),
            ["git branch -a", "cat echo"],
            "targets go with their operators"
        );
        assert_eq!(
            programs("a 2> err b > \"x y\" c && d"),
            ["a b c", "d"],
            "quoted targets go whole"
        );
        assert_eq!(
            programs("diff <(git show a) >(tee x) && run &"),
            ["diff", "git show a", "tee x", "run"],
            "process substitutions keep their commands"
        );
    }

    #[test]
    fn quotes_and_escapes_inside_braces_close_nothing_and_hide_nothing() {
        for line in [
            "echo ${x:-'}'}; git push --force",
            "echo ${x:-\"}\"}; git push --force",
            "echo ${x:-\\}}; git push --force",
            "echo ${x:-'a}; git push --force",
            "echo ${x:-\"$(echo \")\")\"}; git push --force",
        ] {
            let found = programs(line);
            assert!(
                found.iter().any(|command| command == "git push --force"),
                "{line}: {found:?}"
            );
        }
        assert_eq!(
            programs("echo ${x:-'}'}; git push --force")
                .into_iter()
                .find(|command| command.starts_with("echo")),
            Some(String::from("echo ${x:-'}'}")),
            "the expansion, quoted brace and all, stays in the word as written"
        );
    }

    #[test]
    fn braced_expansions_stay_in_their_word_and_their_commands_are_seen() {
        assert_eq!(
            programs("echo ${HOME}/x"),
            ["echo ${HOME}/x"],
            "a plain name is one word"
        );
        assert_eq!(
            programs("echo ${#x}; git push --force"),
            ["echo ${#x}", "git push --force"],
            "a # inside the braces starts no comment"
        );
        assert_eq!(
            programs("${!x}; git push --force"),
            ["!x", "${!x}", "git push --force"],
            "an indirect expansion hides nothing"
        );
        assert_eq!(
            programs("echo ${x:-$(git push --force)}"),
            ["x:-$", "git push --force", "echo ${x:-$(git push --force)}"],
            "a command inside the default is seen"
        );
        assert_eq!(
            programs("echo ${a:-${b}}; git push --force"),
            ["a:-${b}", "echo ${a:-${b}}", "git push --force"],
            "nested braces close at the matching one; a substitution's commands come first, as they run first"
        );
        assert_eq!(
            programs("echo ${x; git push --force"),
            ["echo", "x", "git push --force"],
            "an unterminated expansion is read as before"
        );
    }

    #[test]
    fn strips_wrappers_and_assignments() {
        assert_eq!(
            programs("FOO=1 rtk bypass env -u X BAR=2 git push"),
            ["git push"],
            "wrappers go"
        );
    }

    #[test]
    fn descends_into_bash_c_and_substitutions() {
        assert_eq!(
            programs("bash -c \"cargo build && git push\"; echo $(git commit -m x)"),
            ["cargo build", "git push", "echo", "git commit -m x"],
            "nested commands are seen"
        );
    }

    #[test]
    fn a_shell_script_argument_becomes_the_program() {
        let found = commands("bash ./scripts/ship.sh -m 'feat: x'");
        assert_eq!(found.len(), 1, "one command");
        assert_eq!(
            found.first().map(SimpleCommand::program),
            Some("./scripts/ship.sh"),
            "the script"
        );
    }

    #[test]
    fn comments_are_skipped() {
        assert_eq!(
            programs("ls # git push\ncargo test"),
            ["ls", "cargo test"],
            "comment dropped"
        );
    }

    #[test]
    fn patterns_match_whole_words() {
        let command = commands("./scripts/publish-now.sh --all").remove(0);
        assert!(command.runs("scripts/publish-now.sh"), "relative script");
        assert!(!command.runs("scripts/publish.sh"), "other script");
        let absolute = commands("S:/Code/me-sim/me-sim/scripts/publish-now.sh").remove(0);
        assert!(absolute.runs("scripts/publish-now.sh"), "absolute script");
        let render = commands("cargo run --release -p render -- scene").remove(0);
        assert!(
            render.runs("cargo run --release -p render"),
            "multi-word pattern"
        );
        assert!(!render.runs("cargo run --release -p rend"), "partial word");
    }

    #[test]
    fn program_names_drop_extensions() {
        let command = commands("'C:\\tools\\Cargo.EXE' build").remove(0);
        assert_eq!(command.program_name(), "cargo", "base name");
    }

    #[test]
    fn heredoc_bodies_are_not_commands() {
        assert_eq!(
            programs("cat <<'EOF' > notes.md\ncargo build --release\ngit push\nEOF\nls"),
            ["cat", "ls"],
            "the body is data"
        );
        assert_eq!(
            programs("cat <<-END\n\tnpm install\n\tEND\ncargo test"),
            ["cat", "cargo test"],
            "a tab-stripped terminator ends it"
        );
        assert_eq!(
            programs("python - <<PY && echo done\nimport os\nPY\nwc -l x"),
            ["python -", "echo done", "wc -l x"],
            "commands after the operator on the first line stay"
        );
        assert_eq!(
            programs("cat <<<\"cargo build\""),
            ["cat cargo build"],
            "a here-string is not a here-document"
        );
    }

    #[test]
    fn ansi_c_quotes_escape_their_quote() {
        assert_eq!(
            programs("echo $'\\' <<EOF '\nheadwork board"),
            ["echo ' <<EOF ", "headwork board"],
            "`$'\\''` does not end the quote, so no here-document starts"
        );
    }

    #[test]
    fn heredoc_bodies_come_out_of_the_line() {
        for (line, left, why) in [
            (
                "cat <<'EOF' > a\nsecret\nEOF\nls",
                "cat <<'EOF' > a\nls",
                "a quoted terminator",
            ),
            (
                "cat <<-END\n\tsecret\n\tEND\nls",
                "cat <<-END\nls",
                "a tab-stripped terminator",
            ),
            (
                "cat <<A <<B\none\nA\ntwo\nB\nls",
                "cat <<A <<B\nls",
                "two bodies in order",
            ),
            (
                "cat <<<\"secret\"\nls",
                "cat <<<\"secret\"\nls",
                "a here-string stays",
            ),
            (
                "echo '<<EOF'\nsecret\nEOF",
                "echo '<<EOF'\nsecret\nEOF",
                "a quoted `<<` starts nothing",
            ),
            (
                "echo # <<EOF\nsecret\nEOF",
                "echo # <<EOF\nsecret\nEOF",
                "a comment's `<<` starts nothing",
            ),
            (
                "echo a>#<<EOF\nsecret\nEOF",
                "echo a>#<<EOF\nsecret\nEOF",
                "a comment after `>` too",
            ),
            (
                "case a in a) cat <<EOF\nsecret\nEOF\n;; esac",
                "case a in a) cat <<EOF\n;; esac",
                "a case branch",
            ),
            (
                "cat <<EOF\nsecret",
                "cat <<EOF\n",
                "an open body runs to the end",
            ),
        ] {
            assert_eq!(without_heredoc_bodies(line).as_deref(), Some(left), "{why}");
        }
        for line in [
            "x=$(cat <<EOF\nsecret\nEOF\n)",
            "x=`cat <<EOF\nsecret\nEOF\n`",
            ": ${x:-<<EOF}\nsecret\nEOF",
            "echo $'\\' <<EOF '\nsecret\nEOF",
            "(( a << 2 ))\nsecret\n2",
            "echo $[1<<2]\nsecret\n2]",
            "cat <<\\\nEOF\nsecret\nEOF",
            "diff <(cat <<EOF\nsecret\nEOF\n) b",
            "cat > f <<EOF\nsecret\nEOF\nBASH_ENV=f bash -c true",
            "cat > f <<EOF\nsecret\nEOF\nenv ENV=f sh -i",
        ] {
            assert_eq!(without_heredoc_bodies(line), None, "{line} counts whole");
        }
    }

    #[test]
    fn stripping_bodies_leaves_the_commands_the_reader_reads() {
        for line in [
            "cat <<'EOF' > notes.md\ncargo build --release\ngit push\nEOF\nls",
            "cat <<-END\n\tnpm install\n\tEND\ncargo test",
            "python - <<PY && echo done\nimport os\nPY\nwc -l x",
            "cat <<A <<'B' | tee x\none\nA\ntwo\nB\ngit status; ls",
            "case a in a) cat <<EOF\nrm -rf x\nEOF\n;; esac\necho end",
            "cat <<\"END\"\nEND x\nEND\nheadwork board",
        ] {
            let stripped = without_heredoc_bodies(line)
                .unwrap_or_default()
                .replace("<<", "< ");
            assert_eq!(programs(&stripped), programs(line), "{line}");
        }
    }

    #[test]
    fn patterns_match_at_the_program_position_only() {
        for line in [
            "cat scripts/publish-now.sh",
            "wc -l ./scripts/publish-now.sh",
            "grep -n publish scripts/publish-now.sh",
        ] {
            assert!(
                commands(line)
                    .iter()
                    .all(|command| !command.runs("scripts/publish-now.sh")),
                "{line} only reads the script"
            );
        }
        for line in [
            "bash scripts/publish-now.sh",
            "sh -x ./scripts/publish-now.sh --all",
        ] {
            assert!(
                commands(line)
                    .iter()
                    .any(|command| command.runs("scripts/publish-now.sh")),
                "{line} runs the script"
            );
        }
    }

    #[test]
    fn a_command_behind_reserved_words_is_read_past_them() {
        let table: &[(&str, &[&str])] = &[
            ("for i in 1 2; do x a; done", &["x a"]),
            ("for i in 1 2\ndo\n  x a\ndone", &[]),
            ("for i do x a; done", &["x a"]),
            ("select i do x a; done", &["x a"]),
            ("while x a; do y; done", &["x a", "y"]),
            ("until ! x a; do y; done", &["x a", "y"]),
            (
                "if a; then b; elif c; then d; else e; fi",
                &["a", "b", "c", "d", "e"],
            ),
            ("! x a", &["x a"]),
            ("time ! x a", &["x a"]),
            ("time -p ! x a", &["x a"]),
            ("if ! time x a; then :; fi", &["x a", ":"]),
            ("then A=1 env B=2 timeout 5 x a", &["x a"]),
            (
                "do bash -c 'x a; if y; then z; fi'",
                &["y", "z", "x a", "if y", "then z", "fi"],
            ),
            ("bash -c 'for i in 1; do x a; done'", &["x a"]),
            ("do bash scripts/x.sh a", &["scripts/x.sh a"]),
            ("x a", &[]),
            ("time x a", &[]),
            ("echo do x a", &[]),
            ("echo if then ! x", &[]),
            ("for x in do x a; done", &[]),
            ("for x in headwork park", &[]),
            ("case x in a) y;; esac", &[]),
            ("env do x a", &[]),
            ("echo 'a; do x a'", &[]),
            ("cat <<EOF\ndo x a\nEOF", &[]),
        ];
        for (line, expected) in table {
            let read: Vec<String> = keyword_commands(line)
                .iter()
                .map(SimpleCommand::text)
                .collect();
            assert_eq!(read, *expected, "{line:?}");
        }
    }

    #[test]
    fn the_ordinary_reading_keeps_the_reserved_word_and_sees_bodies_and_arms() {
        let table: &[(&str, &[&str])] = &[
            (
                "for i in 1; do x a; done",
                &["for i in 1", "do x a", "done"],
            ),
            ("do bash -c 'x a'", &["do bash -c x a"]),
            ("f() { x a; }; f", &["f", "x a", "f"]),
            ("function f { x a; }", &["function f", "x a"]),
            (
                "case $1 in a) x a;; b|c) y;; (d) z;; esac",
                &["case $1 in a", "x a", "b", "c", "y", "d", "z", "esac"],
            ),
        ];
        for (line, expected) in table {
            assert_eq!(programs(line), *expected, "{line}");
        }
    }
}
