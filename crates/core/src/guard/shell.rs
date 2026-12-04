//! Just enough shell parsing to see which programs a Bash command runs.
//!
//! The parser splits a command line into simple commands at `;`, `&`, `|`, newlines, parentheses and backticks outside
//! quotes, and each simple command into words with quotes and backslashes removed. It strips leading assignments and
//! wrappers such as `env`, `sudo` and `rtk`, keeping the names of the variables they set or remove
//! ([`SimpleCommand::changed_env`]; `env -S` strings are read as words again), and descends into `bash -c "<script>"`
//! and the command lines of launchers (`cmd /c`, `powershell -Command`, `Start-Process`, `Invoke-Expression`).
//! Redirections (`2>&1`, `>> log`, `&> /dev/null`, `< input`) are dropped with their targets, so they never read as
//! arguments, and the `&` of `2>&1` does not end a command. Here-document bodies are data, not commands, and are skipped
//! up to their terminator. It is a pattern matcher for hooks, not a shell: anything it cannot see stays allowed.

use std::collections::VecDeque;
use std::iter::Peekable;
use std::str::Chars;

/// Programs that only run the rest of their words.
const WRAPPERS: &[&str] = &["env", "sudo", "command", "exec", "nohup", "time", "rtk"];

/// Wrapper options that take a value, such as `env -u NAME` and `sudo -u user`.
/// `-a` is `exec -a NAME`, `sudo -a type` and `env -a NAME` (`--argv0`).
const WITH_VALUE: &[&str] = &[
    "-u", "--unset", "-C", "--chdir", "-g", "--user", "--group", "-a", "--argv0",
];

/// The words `rtk` puts before the real command.
const RTK_VERBS: &[&str] = &["bypass", "proxy"];

/// Shells whose `-c` argument is parsed again, and whose script argument becomes the program.
const SHELLS: &[&str] = &["bash", "sh", "zsh", "dash"];

/// One simple command: the program first, then its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimpleCommand {
    words: Vec<String>,
    env: Vec<String>,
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

    /// Whether the command is a shell that reads its script from stdin: `bash`, `sh`, `zsh` or `dash` with no script and
    /// no `-c` (options only, or `-s` and the script's arguments), or a bare `cmd`, `powershell` or `pwsh`. What it runs
    /// comes from a pipe or a here-document, which the reader does not parse as commands.
    #[must_use]
    pub fn reads_stdin(&self) -> bool {
        let name = self.program_name();
        let mut options = self.args().iter().take_while(|word| word.starts_with('-'));
        if SHELLS.contains(&name.as_str()) {
            return self.args().iter().all(|word| word.starts_with('-'))
                || options.any(|word| word == "-s");
        }
        matches!(name.as_str(), "cmd" | "powershell" | "pwsh")
            && self
                .args()
                .iter()
                .all(|word| word.starts_with('-') || is_cmd_switch(word))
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
fn base_name(program: &str) -> String {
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

fn normalize_word(word: &str) -> String {
    let word = word.replace('\\', "/");
    word.strip_prefix("./")
        .map_or_else(|| word.clone(), str::to_owned)
}

/// Every simple command in a Bash command line, including those inside `bash -c`.
#[must_use]
pub fn commands(line: &str) -> Vec<SimpleCommand> {
    let mut out = Vec::new();
    collect(line, &mut out, 0, &[]);
    out
}

fn collect(line: &str, out: &mut Vec<SimpleCommand>, depth: u8, inherited: &[String]) {
    for written in split(line) {
        let (mut words, own) = unwrap(&written);
        if words.is_empty() {
            if !own.is_empty() {
                out.push(SimpleCommand { words, env: own });
            }
            continue;
        }
        let env: Vec<String> = inherited.iter().cloned().chain(own).collect();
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
        let name = words
            .first()
            .map_or_else(String::new, |program| base_name(program));
        if let Some(script) = launched(&name, &words) {
            if depth < 4 {
                collect(&script, out, depth + 1, &env);
            }
            continue;
        }
        if SHELLS.contains(&name.as_str()) {
            if let Some(index) = words.iter().position(|word| word == "-c") {
                if depth < 4
                    && let Some(script) = words.get(index + 1)
                {
                    collect(script, out, depth + 1, &env);
                }
                continue;
            }
            let script: Vec<String> = words
                .iter()
                .skip(1)
                .skip_while(|word| word.starts_with('-'))
                .cloned()
                .collect();
            let reads_stdin = words
                .iter()
                .skip(1)
                .take_while(|word| word.starts_with('-'))
                .any(|word| word == "-s");
            if !script.is_empty() && !reads_stdin {
                out.push(SimpleCommand { words: script, env });
                continue;
            }
        }
        out.push(SimpleCommand { words, env });
    }
}

/// The command line a launcher runs, its words joined by spaces to be read again: `cmd /c ...` (switches such as `/c`,
/// `//c`, `/s`, `/v:on` skipped), `powershell` or `pwsh` (options skipped up to `-Command`, `-c` or `-File`), PowerShell's
/// `Start-Process` (`saps`, `start`: the file and `-ArgumentList`, other parameters skipped) and `Invoke-Expression`
/// (`iex`). `None` for another program or a launcher with nothing to run.
fn launched(name: &str, words: &[String]) -> Option<String> {
    let args = words.get(1..).unwrap_or_default();
    let rest: Vec<String> = match name {
        "cmd" => args
            .iter()
            .skip_while(|word| is_cmd_switch(word))
            .cloned()
            .collect(),
        "powershell" | "pwsh" => powershell_command(args).to_vec(),
        "start-process" | "saps" | "start" => start_process(args),
        "invoke-expression" | "iex" => args
            .iter()
            .filter(|word| !word.eq_ignore_ascii_case("-command"))
            .cloned()
            .collect(),
        _ => return None,
    };
    (!rest.is_empty()).then(|| rest.join(" "))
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
    const VALUED: &[&str] = &[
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
        at += if VALUED.contains(&lower.as_str()) {
            2
        } else {
            1
        };
    }
    args.get(at..).unwrap_or_default()
}

/// The program and arguments a `Start-Process` call starts: its positional words, `-FilePath` and `-ArgumentList`
/// (commas of an argument array read as blanks); its switches and other parameters with their values are skipped, and so
/// are `cmd start` switches (`/b`, `/wait`, `/d <folder>`).
fn start_process(args: &[String]) -> Vec<String> {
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

/// The command's words past its leading assignments and wrappers, and the variables those set or remove.
fn unwrap(words: &[String]) -> (Vec<String>, Vec<String>) {
    let mut env = Vec::new();
    let mut rest: VecDeque<String> = words.iter().cloned().collect();
    while let Some(first) = rest.front().cloned() {
        if is_assignment(&first) {
            env.extend(assigned_name(&first));
            rest.pop_front();
            continue;
        }
        if !WRAPPERS.contains(&first.to_lowercase().as_str()) {
            break;
        }
        let sets_env = base_name(&first) == "env";
        rest.pop_front();
        if first == "rtk"
            && rest
                .front()
                .is_some_and(|verb| RTK_VERBS.contains(&verb.as_str()))
        {
            rest.pop_front();
        }
        while let Some(flag) = rest.front().cloned() {
            if WITH_VALUE.contains(&flag.as_str()) {
                rest.pop_front();
                let value = rest.pop_front();
                if sets_env && matches!(flag.as_str(), "-u" | "--unset") {
                    env.extend(value);
                }
            } else if is_assignment(&flag) {
                rest.pop_front();
                env.extend(assigned_name(&flag));
            } else if flag.starts_with('-') {
                rest.pop_front();
                if sets_env {
                    env_option(&flag, &mut rest, &mut env);
                }
            } else {
                break;
            }
        }
    }
    (rest.into(), env)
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
        if !matches!(option, 'u' | 'S' | 'C' | 'a') {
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
    for word in split(string).into_iter().flatten().rev() {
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

/// The commands and words [`split`] has read so far.
#[derive(Debug, Default)]
struct Builder {
    commands: Vec<Vec<String>>,
    words: Vec<String>,
    word: String,
    in_word: bool,
    redirect_target: bool,
    nested: Vec<Vec<String>>,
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
        self.end_word();
        self.redirect_target = false;
        self.commands.push(std::mem::take(&mut self.words));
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

    fn finish(mut self) -> Vec<Vec<String>> {
        self.end_command();
        let nested = std::mem::take(&mut self.nested);
        self.commands
            .into_iter()
            .chain(nested)
            .map(|words| {
                words
                    .into_iter()
                    .filter(|word| word != "$")
                    .collect::<Vec<_>>()
            })
            .filter(|words| !words.is_empty())
            .collect()
    }
}

/// Splits a line into simple commands, each a list of words.
fn split(line: &str) -> Vec<Vec<String>> {
    let mut out = Builder::default();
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
                '\\' => match chars.peek() {
                    Some(&next @ ('"' | '\\' | '$' | '`')) => {
                        out.push(next);
                        chars.next();
                    }
                    _ => out.push(c),
                },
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
                '\\' => {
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
                '>' | '<' => out.redirect(&mut chars),
                '&' if chars.next_if_eq(&'>').is_some() => {
                    out.end_word();
                    out.redirect_target = redirection(&mut chars);
                }
                '$' => {
                    out.push('$');
                    match braced_expansion(&chars) {
                        Braced::No => {}
                        Braced::Closed(inside) => {
                            for _ in 0..inside.chars().count() + 2 {
                                chars.next();
                            }
                            out.push('{');
                            inside.chars().for_each(|inner| out.push(inner));
                            out.push('}');
                            if !is_plain_name(&inside) {
                                out.nested.extend(split(&inside));
                            }
                        }
                        Braced::Unclosed => {
                            let rest: String = chars
                                .by_ref()
                                .filter(|c| !matches!(c, '\'' | '"'))
                                .collect();
                            out.end_command();
                            out.nested.extend(split(&rest));
                        }
                    }
                }
                ';' | '&' | '|' | '(' | ')' | '`' | '{' | '}' => out.end_command(),
                c if c.is_whitespace() => out.end_word(),
                c => out.push(c),
            },
        }
    }
    out.finish()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn programs(line: &str) -> Vec<String> {
        commands(line).iter().map(SimpleCommand::text).collect()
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
                .first()
                .map(String::as_str),
            Some("echo ${x:-'}'}"),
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
            ["${!x}", "git push --force", "!x"],
            "an indirect expansion hides nothing"
        );
        assert_eq!(
            programs("echo ${x:-$(git push --force)}"),
            ["echo ${x:-$(git push --force)}", "x:-$", "git push --force"],
            "a command inside the default is seen"
        );
        assert_eq!(
            programs("echo ${a:-${b}}; git push --force"),
            ["echo ${a:-${b}}", "git push --force", "a:-${b}"],
            "nested braces close at the matching one"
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
}
