//! The names of the store's migration files and their order.
//!
//! Shared by the build script, which lists `migrations/` with it, and the library's tests.

use std::fmt;

/// Why the migration files do not make a list.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NameProblem {
    /// A file is named neither way.
    Invalid(String),
    /// Two files carry one number.
    Duplicate(String, String),
}

impl fmt::Display for NameProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(file) => write!(
                f,
                "store migration `{file}` is not named <YYYYMMDD>t<HHMM>_<slug>.sql (UTC creation time, lower case)"
            ),
            Self::Duplicate(first, second) => {
                write!(
                    f,
                    "store migrations `{first}` and `{second}` have the same number"
                )
            }
        }
    }
}

/// The two ways a migration is named; the numbered ones come first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Naming {
    /// `NNNN_slug`, the ones made before names carried a time.
    Numbered,
    /// `<YYYYMMDD>t<HHMM>_slug`.
    Timed,
}

/// The migration names (file names without `.sql`) in the order they apply: the numbered ones, then the timed ones.
///
/// # Errors
///
/// Returns the first [`NameProblem`] in that order.
pub(crate) fn in_order(files: &[String]) -> Result<Vec<String>, NameProblem> {
    let mut names = files
        .iter()
        .map(|file| {
            let name = file.strip_suffix(".sql");
            name.and_then(|name| Some((naming(name)?, name)))
                .ok_or_else(|| NameProblem::Invalid(file.clone()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    names.sort_unstable();
    let twice = names.windows(2).find_map(|pair| match pair {
        [(Naming::Numbered, first), (Naming::Numbered, second)]
            if first.as_bytes().get(..4) == second.as_bytes().get(..4) =>
        {
            Some(NameProblem::Duplicate(
                (*first).to_owned(),
                (*second).to_owned(),
            ))
        }
        _ => None,
    });
    twice.map_or_else(
        || Ok(names.iter().map(|(_, name)| (*name).to_owned()).collect()),
        Err,
    )
}

fn naming(name: &str) -> Option<Naming> {
    let (head, slug) = name.split_once('_')?;
    let slug_ok = !slug.is_empty()
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if !slug_ok {
        return None;
    }
    if head.len() == 4 && is_digits(head) {
        return Some(Naming::Numbered);
    }
    let (day, time) = head.split_once('t')?;
    (day.len() == 8 && time.len() == 4 && is_digits(day) && is_digits(time))
        .then_some(Naming::Timed)
}

fn is_digits(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn numbered_names_come_first_then_timed_ones_by_name() {
        assert_eq!(
            in_order(&files(&[
                "20261225t1530_job_cause.sql",
                "0002_b.sql",
                "20261225t0900_z.sql",
                "20261225t1530_a.sql",
                "0001_c.sql",
            ])),
            Ok(files(&[
                "0001_c",
                "0002_b",
                "20261225t0900_z",
                "20261225t1530_a",
                "20261225t1530_job_cause",
            ]))
        );
    }

    #[test]
    fn a_name_of_neither_kind_is_refused() {
        for file in [
            "notes.txt",
            "0001_a.sql.orig",
            "0001_a.SQL",
            "001_a.sql",
            "00001_a.sql",
            "0001_.sql",
            "0001.sql",
            "0001-a.sql",
            "20261225T1530_a.sql",
            "20261225t153_a.sql",
            "20261225t1530_Job.sql",
            "20261225t1530a_x.sql",
            "20261225t1530.sql",
        ] {
            assert_eq!(
                in_order(&files(&[file])),
                Err(NameProblem::Invalid(file.to_owned())),
                "{file}"
            );
        }
    }

    #[test]
    fn a_number_used_twice_is_refused_by_both_names() {
        let problem = in_order(&files(&["0002_b.sql", "0001_a.sql", "0002_a.sql"]));
        assert_eq!(
            problem,
            Err(NameProblem::Duplicate(
                "0002_a".to_owned(),
                "0002_b".to_owned()
            ))
        );
    }

    #[test]
    fn a_problem_names_its_files() {
        let invalid = NameProblem::Invalid("x.sql".to_owned()).to_string();
        assert!(invalid.contains("`x.sql`"), "{invalid}");
        let twice = NameProblem::Duplicate("0001_a".to_owned(), "0001_b".to_owned()).to_string();
        assert!(twice.contains("`0001_a` and `0001_b`"), "{twice}");
    }
}
