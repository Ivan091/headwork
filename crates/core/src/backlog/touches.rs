//! Planned touches (`docs/decisions/2026-12-08-touches-shadow-hold.md`): the path globs an analysis says a task changes, and
//! the overlap of two such lists. Only the shadow would-hold uses it; nothing is refused.

/// The most globs one item may plan.
pub const TOUCHES_MAX: usize = 20;

/// The longest glob, in characters.
pub const TOUCH_MAX_CHARS: usize = 200;

/// Why a list of touches is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TouchesError {
    /// More than [`TOUCHES_MAX`] globs.
    #[error("`touches` holds at most {TOUCHES_MAX} globs")]
    TooMany,
    /// A glob longer than [`TOUCH_MAX_CHARS`].
    #[error("a `touches` glob is at most {TOUCH_MAX_CHARS} characters")]
    TooLong,
    /// A glob with a control character.
    #[error("a `touches` glob holds no control characters")]
    ControlCharacter,
}

/// The globs `raw` names, each trimmed with `\` read as `/` and a leading `./` dropped; blank entries and repeats are left
/// out.
///
/// # Errors
///
/// [`TouchesError`] when there are too many globs, one is too long or holds a control character.
pub fn parse_touches(raw: &[String]) -> Result<Vec<String>, TouchesError> {
    let mut globs: Vec<String> = Vec::new();
    for entry in raw {
        let glob = entry.trim().replace('\\', "/");
        let glob = glob.trim_start_matches("./");
        if glob.is_empty() {
            continue;
        }
        if glob.chars().count() > TOUCH_MAX_CHARS {
            return Err(TouchesError::TooLong);
        }
        if glob.chars().any(char::is_control) {
            return Err(TouchesError::ControlCharacter);
        }
        if !globs.iter().any(|known| known == glob) {
            globs.push(glob.to_owned());
        }
    }
    if globs.len() > TOUCHES_MAX {
        return Err(TouchesError::TooMany);
    }
    Ok(globs)
}

fn literal_prefix(glob: &str) -> &str {
    glob.find(['*', '?', '[', '{'])
        .and_then(|at| glob.get(..at))
        .unwrap_or(glob)
}

fn globs_overlap(a: &str, b: &str) -> bool {
    let (a_prefix, b_prefix) = (literal_prefix(a), literal_prefix(b));
    let a_exact = a_prefix.len() == a.len();
    let b_exact = b_prefix.len() == b.len();
    match (a_exact, b_exact) {
        (true, true) => a == b || is_below(a, b) || is_below(b, a),
        _ => a_prefix.starts_with(b_prefix) || b_prefix.starts_with(a_prefix),
    }
}

fn is_below(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder.trim_end_matches('/'))
        .is_some_and(|rest| rest.starts_with('/'))
}

/// The first pair of globs, one from each list, that can name the same path.
///
/// Overlap is two equal paths, a path under a folder the other names, or two patterns whose literal prefixes nest. A
/// pattern never proves it misses, so this errs toward overlap.
#[must_use]
pub fn touches_overlap<'a>(a: &'a [String], b: &'a [String]) -> Option<(&'a str, &'a str)> {
    a.iter().find_map(|left| {
        b.iter()
            .find(|right| globs_overlap(left, right))
            .map(|right| (left.as_str(), right.as_str()))
    })
}
