//! The branch a worker's `git` command acts on, following the branch switches earlier on the same line.
//!
//! The guard reads a line before it runs, so the branch the hook found ([`Scope::branch`]) is the one of the session's
//! folder before any `git switch` or `git checkout` of the line. [`LineBranches`] remembers those per folder, and tells a
//! commit in the session's folder from one elsewhere, such as a throwaway repository under the temp folder.

use super::{GuardPath, Scope, is_default};

/// The `checkout` and `switch` options whose value is the branch the command creates and moves to.
const CREATING: &[&str] = &[
    "-b",
    "-B",
    "-c",
    "-C",
    "--create",
    "--force-create",
    "--orphan",
];

/// What a switch leaves checked out when it names no branch.
const DETACHED: &str = "HEAD";

/// The branches the commands of one line have switched folders to.
#[derive(Debug)]
pub(super) struct LineBranches {
    session: GuardPath,
    switched: Vec<(Option<GuardPath>, String)>,
}

impl LineBranches {
    /// Starts a line in the session's folder: the narrowest writable folder around it, so its subfolders count as it.
    pub(super) fn new(scope: &Scope) -> Self {
        let cwd = scope.places.resolve(&scope.cwd, &scope.cwd);
        let session = scope
            .writable
            .iter()
            .filter(|root| cwd.is_within(root))
            .max_by_key(|root| root.as_str().len())
            .cloned()
            .unwrap_or(cwd);
        Self {
            session,
            switched: Vec::new(),
        }
    }

    fn key(&self, folder: GuardPath) -> GuardPath {
        if folder.is_within(&self.session) {
            self.session.clone()
        } else {
            folder
        }
    }

    fn switched_to(&self, key: Option<&GuardPath>) -> Option<&str> {
        self.switched
            .iter()
            .rev()
            .find(|(folder, _)| folder.as_ref() == key)
            .map(|(_, branch)| branch.as_str())
    }

    /// Remembers the branch a `git switch` or `git checkout` in `folder` leaves checked out.
    pub(super) fn note(&mut self, folder: Option<GuardPath>, sub: &str, args: &[String]) {
        if let Some(branch) = switch_target(sub, args) {
            let key = folder.map(|folder| self.key(folder));
            self.switched.push((key, branch));
        }
    }

    /// Whether a push from `folder` leaves the default branch: by the line's switch there, else by the session's branch.
    pub(super) fn pushes_default(&self, scope: &Scope, folder: Option<&GuardPath>) -> bool {
        let key = folder.map(|folder| self.key(folder.clone()));
        self.switched_to(key.as_ref())
            .or(scope.branch.as_deref())
            .is_some_and(|branch| is_default(scope, branch))
    }

    /// Whether a commit in `folder` lands on the default branch. The session's branch speaks for the session's folder and
    /// for a folder the guard cannot tell; a commit elsewhere counts only after the line switched that folder to a default
    /// branch, and never under the temp folder.
    pub(super) fn commits_on_default(&self, scope: &Scope, folder: Option<&GuardPath>) -> bool {
        let key = folder.map(|folder| self.key(folder.clone()));
        let session = key.as_ref().is_none_or(|folder| *folder == self.session);
        let throwaway = !session
            && key.as_ref().is_some_and(|folder| {
                scope
                    .places
                    .temp
                    .as_deref()
                    .is_some_and(|temp| folder.is_within(&GuardPath::new(temp)))
            });
        if throwaway {
            return false;
        }
        self.switched_to(key.as_ref())
            .or_else(|| scope.branch.as_deref().filter(|_| session))
            .is_some_and(|branch| is_default(scope, branch))
    }
}

/// The branch `git switch` or `git checkout` with these arguments moves to; `None` when it moves to none the line names,
/// such as a checkout of paths. A lone `checkout` word with a dot in it reads as a path, never as a branch.
fn switch_target(sub: &str, args: &[String]) -> Option<String> {
    let checkout = match sub {
        "switch" => false,
        "checkout" => true,
        _ => return None,
    };
    let has = |flags: &[&str]| args.iter().any(|arg| flags.contains(&arg.as_str()));
    if checkout && has(&["--", "-p", "--patch"]) {
        return None;
    }
    let mut words = args.iter().map(String::as_str);
    let mut positional = Vec::new();
    while let Some(word) = words.next() {
        if CREATING.contains(&word) {
            return words.next().map(str::to_owned);
        }
        if let Some((flag, name)) = word.split_once('=')
            && CREATING.contains(&flag)
        {
            return Some(name.to_owned());
        }
        if !word.starts_with('-') {
            positional.push(word);
        }
    }
    if has(&["--detach"]) || (!checkout && has(&["-d"])) {
        return Some(DETACHED.to_owned());
    }
    let [name] = positional.as_slice() else {
        return None;
    };
    if has(&["-t", "--track"]) {
        return name.split_once('/').map(|(_, branch)| branch.to_owned());
    }
    let path = checkout && (name.contains(['.', '*', '\\']) || name.ends_with('/'));
    (!path).then(|| (*name).to_owned())
}
