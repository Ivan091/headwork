//! The dashboard's task and machine action routes (`docs/dashboard.md`, section 8c): the URL paths and JSON bodies that
//! name an [`super::actions::Action`]. The operations themselves are in [`super::actions`].
//!
//! An ask the tick raised is answered by one of its options ([`super::answer::answer`]); a task is closed, force-closed
//! ([`super::close::close`], [`super::close::close_forced`]) or dropped with its parts and closed; `clean` and `reap` run
//! as a dry run or for real, the dry run being what the page lists in its confirm; `park` and `resume` start the same
//! detached `headwork park` or `headwork resume` the dashboard starts, so the write lock is never held for the
//! minutes a park waits; the process begins the park itself, as `headwork park` does. In either mode Park refuses while
//! a park runs or is starting ([`super::park_lock::running`]); from `parking` with none, it carries the stalled park on with a new
//! deadline. Every refusal of an op is a typed [`super::refusal::Refusal`], answered 409.

use super::actions::ActionPath;

fn positive_id(id: &str) -> Option<i64> {
    if id.is_empty() || id.len() > 18 || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    id.parse().ok().filter(|id| *id > 0)
}

impl ActionPath {
    /// The action a URL path names, or `None` when it names none. A query string names none. Pure.
    #[must_use]
    pub fn of(path: &str) -> Option<Self> {
        match path {
            "/api/clean" => return Some(Self::Clean),
            "/api/reap" => return Some(Self::Reap),
            "/api/park" => return Some(Self::Park),
            "/api/resume" => return Some(Self::Resume),
            "/api/console" => return Some(Self::Console),
            "/api/desk" => return Some(Self::Desk),
            "/api/dispatch/pause" => return Some(Self::DispatchPause),
            "/api/dispatch/resume" => return Some(Self::DispatchResume),
            _ => {}
        }
        if let Some(rest) = path.strip_prefix("/api/asks/") {
            let (id, verb) = rest.split_once('/')?;
            return (verb == "answer")
                .then(|| positive_id(id))
                .flatten()
                .map(|ask| Self::Answer { ask });
        }
        let (id, verb) = path.strip_prefix("/api/tasks/")?.split_once('/')?;
        let task = positive_id(id)?;
        match verb {
            "close" => Some(Self::Close { task }),
            "drop" => Some(Self::Drop { task }),
            _ => None,
        }
    }
}

impl ActionPath {
    /// The URL path that names this action. The match names every variant, so a new one does not compile until it has
    /// its path. Pure.
    #[must_use]
    pub fn sample(self) -> String {
        match self {
            Self::Answer { ask } => format!("/api/asks/{ask}/answer"),
            Self::Close { task } => format!("/api/tasks/{task}/close"),
            Self::Drop { task } => format!("/api/tasks/{task}/drop"),
            Self::Clean => "/api/clean".to_owned(),
            Self::Reap => "/api/reap".to_owned(),
            Self::Park => "/api/park".to_owned(),
            Self::Resume => "/api/resume".to_owned(),
            Self::Console => "/api/console".to_owned(),
            Self::Desk => "/api/desk".to_owned(),
            Self::DispatchPause => "/api/dispatch/pause".to_owned(),
            Self::DispatchResume => "/api/dispatch/resume".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_name_the_actions_and_nothing_else() {
        let table = [
            ("/api/asks/3/answer", Some(ActionPath::Answer { ask: 3 })),
            ("/api/tasks/7/close", Some(ActionPath::Close { task: 7 })),
            ("/api/tasks/7/drop", Some(ActionPath::Drop { task: 7 })),
            ("/api/clean", Some(ActionPath::Clean)),
            ("/api/reap", Some(ActionPath::Reap)),
            ("/api/park", Some(ActionPath::Park)),
            ("/api/resume", Some(ActionPath::Resume)),
            ("/api/dispatch/pause", Some(ActionPath::DispatchPause)),
            ("/api/dispatch/resume", Some(ActionPath::DispatchResume)),
            ("/api/tasks/7/cancel", None),
            ("/api/tasks/0/close", None),
            ("/api/tasks/-1/close", None),
            ("/api/tasks/7/close/x", None),
            ("/api/asks/0/answer", None),
            ("/api/asks/3", None),
            ("/api/asks/3/answer?x=1", None),
            ("/api/clean/", None),
            ("/api/park?x=1", None),
        ];
        for (path, expected) in table {
            assert_eq!(ActionPath::of(path), expected, "{path}");
        }
    }

    #[test]
    fn every_listed_action_has_a_path_that_names_it() {
        for path in ActionPath::ALL {
            assert_eq!(ActionPath::of(&path.sample()), Some(path), "{path:?}");
        }
    }
}
