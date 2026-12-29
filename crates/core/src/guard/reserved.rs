//! The commands reserved for the user (`user_only` of the config) and how a line runs one.
//!
//! The reading is wider than the one every other rule uses, and only this module sees it: options may stand between a
//! pattern's words, a script counts under the folder the line moved to, and the commands in `$(...)` inside double quotes,
//! behind a variable the same line sets and behind `headwork gate run <gate> --` are read too. Only what stands where a
//! command can start counts, so a search or a commit message that names a reserved command runs none.
//!
//! It is a seatbelt against a command typed by habit, not a wall: `eval`, `xargs`, script files, a shell fed from stdin,
//! here-document bodies and a variable set in an earlier call stay unseen (`docs/headwork-guard-rules.md`).
//!
//! The guard, the check of the commands a brief names ([`crate::user_go`]) and what an `Allow` answer grants all ask this
//! module, so the three agree.

use super::paths::Places;
use super::shell::{MAX_DEPTH, SimpleCommand, WideReading, base_name, normalize_word};
use super::{changed_dir, headwork_args, paid_eval};
use crate::eval;

/// The words that make any reserved command a harmless one: they print help or change nothing.
const HARMLESS_FLAGS: &[&str] = &["--help", "-h", "--dry-run"];

/// Shell builtins that take `NAME=value` as an argument and keep it for the rest of the line.
const ASSIGNING_BUILTINS: &[&str] = &["export", "declare", "typeset", "readonly", "local"];

/// The reserved patterns and their exceptions.
#[derive(Debug, Clone, Copy)]
pub struct Reserved<'a> {
    /// The commands only the user runs.
    pub patterns: &'a [String],
    /// The forms of them any session runs, such as a read-only verb (`user_only_except`).
    pub except: &'a [String],
}

/// Where a line starts: the folder, and what `~` and `/tmp` stand for there.
#[derive(Debug, Clone, Copy)]
pub(super) struct Start<'a> {
    pub(super) cwd: &'a str,
    pub(super) places: &'a Places,
}

impl<'a> Reserved<'a> {
    /// The patterns that a line quoted in a brief or in an ask runs, in configured order, with the paid eval commands
    /// ([`crate::eval::paid_command`]) among them.
    #[must_use]
    pub fn named_in(&self, line: &str) -> Vec<&'a str> {
        let places = Places::default();
        let start = Start {
            cwd: "/",
            places: &places,
        };
        let run = self.run_by(WideReading::bash(line), start);
        let plain = super::commands(line);
        self.patterns
            .iter()
            .map(String::as_str)
            .filter(|pattern| {
                if is_paid(pattern) {
                    plain.iter().any(|command| {
                        paid_eval(command) == Some(*pattern) || command.runs(pattern)
                    })
                } else {
                    run.contains(pattern)
                }
            })
            .collect()
    }

    /// The patterns that the commands of a line run and no exception clears, command by command.
    pub(super) fn run_by(&self, reading: WideReading, start: Start<'_>) -> Vec<&'a str> {
        let line = Line::expand(reading);
        let loose = line.loose_folders(start);
        let ordinary = line
            .commands
            .iter()
            .enumerate()
            .map(|(at, command)| (command, line.folders_at(at, command, start)));
        let behind = line.behind.iter().map(|command| (command, Vec::new()));
        ordinary
            .chain(behind)
            .flat_map(|(command, mut folders)| {
                folders.extend(loose.iter().cloned());
                self.of_command(command, &folders, start.places)
            })
            .collect()
    }

    fn of_command(
        &self,
        command: &SimpleCommand,
        folders: &[String],
        places: &Places,
    ) -> Vec<&'a str> {
        let words: Vec<String> = std::iter::once(command.program())
            .chain(command.args().iter().map(String::as_str))
            .map(normalize_word)
            .collect();
        let resolved: Vec<String> = folders
            .iter()
            .map(|folder| {
                places
                    .resolve(folder, command.program())
                    .as_str()
                    .to_owned()
            })
            .collect();
        let excepted = |found: &&str| {
            words_after(&words, &resolved, found).is_some_and(asks_nothing)
                || self
                    .except
                    .iter()
                    .filter(|except| narrows(except, found))
                    .any(|except| words_after(&words, &resolved, except).is_some())
        };
        self.patterns
            .iter()
            .map(String::as_str)
            .filter(|pattern| !is_paid(pattern))
            .filter(|pattern| words_after(&words, &resolved, pattern).is_some())
            .filter(|pattern| !excepted(pattern))
            .collect()
    }
}

/// Whether `entry`, a pattern of `user_only_except`, is a form of the reserved `pattern`: it starts with it and says more.
/// It frees no other pattern, so a longer one can still reserve a form of a free verb.
#[must_use]
pub fn narrows(entry: &str, pattern: &str) -> bool {
    let words: Vec<String> = entry.split_whitespace().map(normalize_word).collect();
    words_after(&words, &[], pattern).is_some_and(|rest| !rest.is_empty())
}

fn is_paid(pattern: &str) -> bool {
    [eval::LIVE_RUN, eval::RELEASE_BASELINE].contains(&pattern)
}

/// Whether the words after a pattern hold one of [`HARMLESS_FLAGS`] before any `--`.
fn asks_nothing(rest: &[String]) -> bool {
    rest.iter()
        .take_while(|word| *word != "--")
        .any(|word| HARMLESS_FLAGS.contains(&word.as_str()))
}

/// The words of a command after `pattern`, when it runs it. `resolved` are the paths its program has in the folders the
/// line may stand in.
fn words_after<'w>(
    words: &'w [String],
    resolved: &[String],
    pattern: &str,
) -> Option<&'w [String]> {
    let wanted: Vec<String> = pattern.split_whitespace().map(normalize_word).collect();
    let (want, rest) = wanted.split_first()?;
    let (program, args) = words.split_first()?;
    let runs = if want.contains('/') {
        let suffix = format!("/{}", want.trim_start_matches('/'));
        let lower = suffix.to_lowercase();
        program == want
            || program.ends_with(&suffix)
            || resolved.iter().any(|path| path.ends_with(&lower))
    } else {
        base_name(program) == base_name(want)
    };
    if runs { follow(args, rest) } else { None }
}

/// The words left once `wanted` is found in `words` in order, with only options, each perhaps with a value in the next
/// word, between them. A `--` is passed only where the pattern has one.
fn follow<'w>(words: &'w [String], wanted: &[String]) -> Option<&'w [String]> {
    let Some((want, later)) = wanted.split_first() else {
        return Some(words);
    };
    let mut left = words;
    let mut may_be_value = false;
    loop {
        let (word, rest) = left.split_first()?;
        if word == want
            && let Some(found) = follow(rest, later)
        {
            return Some(found);
        }
        let option = word.starts_with('-') && word != "--";
        if !option && (!may_be_value || word == "--") {
            return None;
        }
        may_be_value = option && !word.contains('=');
        left = rest;
    }
}

/// The commands of a line with the hidden ones read out: each command is followed by what its variable program or its
/// gate runs.
#[derive(Debug)]
struct Line {
    commands: Vec<SimpleCommand>,
    behind: Vec<SimpleCommand>,
}

impl Line {
    fn expand(mut reading: WideReading) -> Self {
        let commands = std::mem::take(&mut reading.commands);
        let behind = reading.behind.clone();
        let mut line = Self {
            commands: Vec::new(),
            behind: Vec::new(),
        };
        for command in commands {
            line.add(&mut reading, &command, 0);
        }
        for command in behind {
            line.add_behind(&mut reading, &command, 0);
        }
        line
    }

    fn add(&mut self, reading: &mut WideReading, command: &SimpleCommand, depth: u8) {
        let hidden = if depth < MAX_DEPTH {
            let latest = self
                .commands
                .iter()
                .rev()
                .filter(|earlier| earlier.reaches(command))
                .find_map(|earlier| program_value(earlier, command));
            let behind = reading
                .behind
                .iter()
                .filter(|earlier| earlier.reaches(command))
                .filter_map(|earlier| program_value(earlier, command));
            hidden_words(command, latest.into_iter().chain(behind))
        } else {
            Vec::new()
        };
        self.commands.push(command.clone());
        for words in hidden {
            let (found, behind) = reading.again(command, &words);
            for inner in found {
                self.add(reading, &inner, depth + 1);
            }
            for inner in behind {
                self.add_behind(reading, &inner, depth + 1);
            }
        }
    }

    /// Adds a command behind a reserved word. Where it stands among the others is not known, so every assignment of the line
    /// that reaches it counts.
    fn add_behind(&mut self, reading: &mut WideReading, command: &SimpleCommand, depth: u8) {
        let hidden = if depth < MAX_DEPTH {
            let values = self
                .commands
                .iter()
                .chain(&reading.behind)
                .filter(|other| other.reaches(command))
                .filter_map(|other| program_value(other, command));
            hidden_words(command, values)
        } else {
            Vec::new()
        };
        self.behind.push(command.clone());
        for words in hidden {
            let (found, behind) = reading.again(command, &words);
            for inner in found.into_iter().chain(behind) {
                self.add_behind(reading, &inner, depth + 1);
            }
        }
    }

    /// The folders the command at `at` may stand in: the one the line has moved to, read as the guard's other rules read it,
    /// and the one only the moves that reach the command lead to.
    fn folders_at(&self, at: usize, command: &SimpleCommand, start: Start<'_>) -> Vec<String> {
        let earlier = self.commands.get(..at).unwrap_or_default();
        let mut folders: Vec<String> = [
            moved(earlier.iter(), start),
            moved(earlier.iter().filter(|other| other.reaches(command)), start),
        ]
        .into_iter()
        .flatten()
        .collect();
        folders.dedup();
        folders
    }

    /// The folders a command whose place on the line is not known may stand in: none on a line with no command behind a
    /// reserved word, else every folder the line visits, those a `cd` behind a reserved word leads to included.
    fn loose_folders(&self, start: Start<'_>) -> Vec<String> {
        if self.behind.is_empty() {
            return Vec::new();
        }
        let mut folders = vec![start.cwd.to_owned()];
        let moves = self
            .commands
            .iter()
            .enumerate()
            .filter(|(_, command)| is_move(command))
            .filter_map(|(at, _)| moved(self.commands.iter().take(at + 1), start));
        folders.extend(moves);
        for command in self.behind.iter().filter(|command| is_move(command)) {
            let further: Vec<String> = folders
                .iter()
                .filter_map(|folder| changed_dir(start.places, folder, command))
                .collect();
            folders.extend(further);
            folders.sort();
            folders.dedup();
        }
        folders
    }
}

fn is_move(command: &SimpleCommand) -> bool {
    matches!(
        command.program_name().as_str(),
        "cd" | "chdir" | "pushd" | "set-location" | "sl" | "push-location"
    )
}

/// The folder a run of commands leads to; `None` when the guard cannot tell, such as after `cd -` or `popd`.
fn moved<'c>(
    mut commands: impl Iterator<Item = &'c SimpleCommand>,
    start: Start<'_>,
) -> Option<String> {
    commands.try_fold(start.cwd.to_owned(), |cwd, command| {
        if is_move(command) {
            changed_dir(start.places, &cwd, command)
        } else if matches!(command.program_name().as_str(), "popd" | "pop-location") {
            None
        } else {
            Some(cwd)
        }
    })
}

/// The name of the variable that is a command's whole program word: `$NAME` or `${NAME}`.
fn program_variable(command: &SimpleCommand) -> Option<&str> {
    let name = command.program().strip_prefix('$')?;
    let name = name
        .strip_prefix('{')
        .map_or(Some(name), |inner| inner.strip_suffix('}'))?;
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .then_some(name)
}

/// The value `earlier` leaves in the variable that is `command`'s program: by an assignment with no program of its own, or
/// by a builtin of [`ASSIGNING_BUILTINS`].
fn program_value(earlier: &SimpleCommand, command: &SimpleCommand) -> Option<String> {
    let wanted = program_variable(command)?;
    let argument = |word: &String| {
        word.split_once('=')
            .filter(|(name, _)| *name == wanted)
            .map(|(_, value)| value.to_owned())
    };
    let program = earlier.program_name();
    if program.is_empty() {
        earlier
            .own_assignments()
            .filter(|(name, _)| *name == wanted)
            .last()
            .map(|(_, value)| value.to_owned())
    } else if ASSIGNING_BUILTINS.contains(&program.as_str()) {
        earlier.args().iter().filter_map(argument).next_back()
    } else {
        None
    }
}

/// What a command runs that its own words do not show: its program variable replaced by each of `values` and by those its
/// launchers set, and the command behind `headwork gate run <gate> --`.
///
/// A value counts whole, as the shell takes `"$NAME"`, and split at its blanks, as it takes a bare `$NAME`.
fn hidden_words(command: &SimpleCommand, values: impl Iterator<Item = String>) -> Vec<Vec<String>> {
    let inherited = program_variable(command).and_then(|wanted| {
        command
            .inherited_assignments()
            .filter(|(name, _)| *name == wanted)
            .last()
            .map(|(_, value)| value.to_owned())
    });
    let with_args = |program: Vec<String>| -> Vec<String> {
        program
            .into_iter()
            .chain(command.args().iter().cloned())
            .collect()
    };
    let mut hidden: Vec<Vec<String>> = values
        .chain(inherited)
        .flat_map(|value| {
            let split = value.split_whitespace().map(str::to_owned).collect();
            [with_args(vec![value]), with_args(split)]
        })
        .collect();
    hidden.sort();
    hidden.dedup();
    hidden.extend(gated(command).map(<[String]>::to_vec));
    hidden
}

/// The words after the `--` of `headwork gate run <gate> --`.
fn gated(command: &SimpleCommand) -> Option<&[String]> {
    let args = headwork_args(command)?;
    let at = args.iter().position(|word| word == "--")?;
    let mut words = args
        .iter()
        .take(at)
        .filter(|word| !word.starts_with('-'))
        .map(String::as_str);
    (words.next() == Some("gate") && words.next() == Some("run"))
        .then(|| args.get(at + 1..))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn options_and_their_values_may_stand_between_the_words_of_a_pattern() {
        let table = [
            ("tool publish", "tool publish", true),
            ("tool --db x publish", "tool publish", true),
            ("tool --db=x -v publish y", "tool publish", true),
            ("tool --db publish publish", "tool publish", true),
            ("tool list publish", "tool publish", false),
            ("tool --db=x y publish", "tool publish", false),
            ("tool --db x y publish", "tool publish", false),
            ("tool -- publish", "tool publish", false),
            ("cargo run -r -p x -- publish", "cargo run -- publish", true),
            ("cargo run -r -p x publish", "cargo run -- publish", false),
            (
                "cargo run -v --release -p render",
                "cargo run --release -p render",
                true,
            ),
            ("tool", "tool publish", false),
        ];
        for (line, pattern, expected) in table {
            let words: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
            assert_eq!(
                words_after(&words, &[], pattern).is_some(),
                expected,
                "{line} against {pattern}"
            );
        }
    }

    #[test]
    fn a_long_run_of_options_is_matched_at_once() {
        let words: Vec<String> = std::iter::once("tool".to_owned())
            .chain((0..5000).map(|at| format!("--option-{at}")))
            .collect();
        assert_eq!(words_after(&words, &[], "tool publish"), None, "no verb");
    }

    #[test]
    fn an_exception_narrows_its_pattern() {
        assert!(narrows("tool publish list", "tool publish"), "a verb more");
        assert!(
            !narrows("tool publish", "tool publish"),
            "the pattern itself"
        );
        assert!(!narrows("other list", "tool publish"), "another program");
    }

    #[test]
    fn an_exception_frees_only_the_pattern_it_narrows() {
        let patterns = strings(&["pubtool publish", "pubtool publish sync --release"]);
        let except = strings(&["pubtool publish sync"]);
        let reserved = Reserved {
            patterns: &patterns,
            except: &except,
        };
        let table: &[(&str, &[&str])] = &[
            ("pubtool publish sync", &[]),
            ("pubtool publish sync --fast", &[]),
            (
                "pubtool publish sync --fast --release",
                &["pubtool publish sync --release"],
            ),
            ("pubtool publish upload y", &["pubtool publish"]),
        ];
        for (line, expected) in table {
            assert_eq!(reserved.named_in(line), *expected, "{line}");
        }
    }

    #[test]
    fn an_ask_or_a_brief_names_what_its_line_would_run() {
        let patterns = strings(&["pubtool publish", "scripts/send.sh", eval::LIVE_RUN]);
        let except = strings(&["pubtool publish list"]);
        let reserved = Reserved {
            patterns: &patterns,
            except: &except,
        };
        let table: &[(&str, &[&str])] = &[
            ("pubtool --db x publish upload y", &["pubtool publish"]),
            ("pubtool publish", &["pubtool publish"]),
            ("pubtool publish list", &[]),
            ("pubtool publish upload y --dry-run", &[]),
            ("cd scripts && ./send.sh", &["scripts/send.sh"]),
            ("headwork eval run -k 3 --tier live", &[eval::LIVE_RUN]),
            ("headwork eval run --tier fake", &[]),
        ];
        for (line, expected) in table {
            assert_eq!(reserved.named_in(line), *expected, "{line}");
        }
    }
}
