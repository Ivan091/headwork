//! The branch a worker's `git` command acts on, following the branch switches earlier on the same line.
//!
//! The guard reads a line before it runs, so the branch the hook found ([`Scope::branch`]) is the one of the session's
//! folder before any `git switch` or `git checkout` of the line. [`LineBranches`] remembers those per checkout, and tells a
//! commit in the session's checkout from one elsewhere, such as a throwaway repository under the temp folder.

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

/// The words that name the branch checked out before. The shell reader splits an unquoted `@{-1}` at its brace, which leaves
/// `@`.
const PREVIOUS: &[&str] = &["-", "@{-1}", "@"];

/// What a switch leaves checked out when it names no branch.
const DETACHED: &str = "HEAD";

/// Where a `git switch` or `git checkout` moves to.
#[derive(Debug)]
pub(super) enum Target {
    Named(String),
    Previous,
}

impl Target {
    /// Whether the move surely leaves no branch checked out: to `HEAD`, a fetched or remote-tracking commit, an ancestor
    /// (`~`, `^`) or an abbreviated commit id.
    #[must_use]
    pub(super) fn detaches(&self) -> bool {
        let Self::Named(name) = self else {
            return false;
        };
        let hex = name.len() >= 6 && name.chars().all(|c| c.is_ascii_hexdigit());
        hex || name.contains(['~', '^'])
            || name.ends_with("HEAD")
            || ["origin/", "upstream/", "refs/remotes/", "refs/tags/"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
    }
}

/// The branches the commands of one line have switched checkouts to.
#[derive(Debug)]
pub(super) struct LineBranches {
    session: GuardPath,
    switched: Vec<(GuardPath, String)>,
}

impl LineBranches {
    /// Starts a line in the session's folder.
    pub(super) fn new(scope: &Scope) -> Self {
        let cwd = scope.places.resolve(&scope.cwd, &scope.cwd);
        Self {
            session: checkout_root(scope, &cwd).unwrap_or(cwd),
            switched: Vec::new(),
        }
    }

    /// The checkout `folder` belongs to: its writable root, so subfolders count as it. A folder the guard cannot tell
    /// counts as the session's.
    fn key(&self, scope: &Scope, folder: Option<&GuardPath>) -> GuardPath {
        folder.map_or_else(
            || self.session.clone(),
            |folder| checkout_root(scope, folder).unwrap_or_else(|| folder.clone()),
        )
    }

    fn switches<'a>(&'a self, key: &'a GuardPath) -> impl DoubleEndedIterator<Item = &'a str> {
        self.switched
            .iter()
            .filter(move |(folder, _)| folder == key)
            .map(|(_, branch)| branch.as_str())
    }

    /// What `folder`'s checkout has checked out: by the line's last move there, else, in the session's checkout, the
    /// session's branch; `None` when neither tells.
    pub(super) fn checked_out(&self, scope: &Scope, folder: Option<&GuardPath>) -> Option<String> {
        let key = self.key(scope, folder);
        self.switches(&key)
            .next_back()
            .map(str::to_owned)
            .or_else(|| scope.branch.clone().filter(|_| key == self.session))
    }

    /// Remembers the branch a `git switch` or `git checkout` in `folder` leaves checked out, and a `git rebase --continue`.
    pub(super) fn note(
        &mut self,
        scope: &Scope,
        folder: Option<&GuardPath>,
        sub: &str,
        args: &[String],
    ) {
        if sub == "rebase"
            && args.iter().any(|arg| arg == "--continue")
            && self.checked_out(scope, folder).as_deref() == Some(DETACHED)
        {
            let key = self.key(scope, folder);
            if key == self.session
                && let Some(returned) = scope.rebasing.clone()
            {
                self.switched.push((key, returned));
            }
            return;
        }
        let Some(target) = switch_target(sub, args) else {
            return;
        };
        let key = self.key(scope, folder);
        let branch = match target {
            Target::Named(branch) => Some(branch),
            Target::Previous => {
                let mut earlier = self.switches(&key).rev();
                earlier.next().and_then(|_| {
                    earlier
                        .next()
                        .map(str::to_owned)
                        .or_else(|| scope.branch.clone().filter(|_| key == self.session))
                })
            }
        };
        if let Some(branch) = branch {
            self.switched.push((key, branch));
        }
    }

    /// Whether the checkout `key` may be on a default branch when the command runs: by the line's last switch there, else
    /// by `before`, the branch it had before the line; by either when `may_skip`, a command that may run without the switch.
    fn on_default(
        &self,
        scope: &Scope,
        key: &GuardPath,
        before: Option<&str>,
        may_skip: bool,
    ) -> bool {
        let last = self.switches(key).next_back();
        let now = last.or(before);
        let skipped = before.filter(|_| may_skip);
        [now, skipped]
            .into_iter()
            .flatten()
            .any(|branch| is_default(scope, branch))
    }

    /// Whether a push from `folder` leaves the default branch: by the line's switch there, else by the session's branch.
    pub(super) fn pushes_default(
        &self,
        scope: &Scope,
        folder: Option<&GuardPath>,
        may_skip: bool,
    ) -> bool {
        let key = self.key(scope, folder);
        self.on_default(scope, &key, scope.branch.as_deref(), may_skip)
    }

    /// Whether `folder` lies under the temp folder and in no checkout of the task.
    #[must_use]
    pub(super) fn is_scratch(scope: &Scope, folder: &GuardPath) -> bool {
        let session = GuardPath::new(&scope.cwd);
        in_temp(scope, folder)
            && checkout_root(scope, folder)
                .is_none_or(|root| in_temp(scope, &root) && !session.is_within(&root))
    }

    /// Whether a commit in `folder` lands on the default branch. The session's branch speaks for the session's checkout and
    /// for a folder the guard cannot tell; a commit elsewhere counts only after the line switched that checkout to a default
    /// branch, and never in a repository under the temp folder that is no checkout of the task.
    pub(super) fn commits_on_default(
        &self,
        scope: &Scope,
        folder: Option<&GuardPath>,
        may_skip: bool,
    ) -> bool {
        let key = self.key(scope, folder);
        if Self::is_scratch(scope, &key) {
            return false;
        }
        let before = scope.branch.as_deref().filter(|_| key == self.session);
        self.on_default(scope, &key, before, may_skip)
    }
}

fn in_temp(scope: &Scope, folder: &GuardPath) -> bool {
    scope
        .places
        .temp
        .as_deref()
        .is_some_and(|temp| folder.is_within(&GuardPath::new(temp)))
}

/// The narrowest writable folder around `folder`, the temp folder itself apart.
fn checkout_root(scope: &Scope, folder: &GuardPath) -> Option<GuardPath> {
    let temp = scope.places.temp.as_deref().map(GuardPath::new);
    scope
        .writable
        .iter()
        .filter(|root| temp.as_ref() != Some(*root) && folder.is_within(root))
        .max_by_key(|root| root.as_str().len())
        .cloned()
}

/// Where `git switch` or `git checkout` with these arguments moves to; `None` when it moves to no branch the line names,
/// such as a checkout of paths. A lone `checkout` word with a dot in it reads as a path, never as a branch.
pub(super) fn switch_target(sub: &str, args: &[String]) -> Option<Target> {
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
            return words.next().map(|name| Target::Named(name.to_owned()));
        }
        if let Some((flag, name)) = word.split_once('=')
            && CREATING.contains(&flag)
        {
            return Some(Target::Named(name.to_owned()));
        }
        if word == "-" || !word.starts_with('-') {
            positional.push(word);
        }
    }
    if has(&["--detach"]) || (!checkout && has(&["-d"])) {
        return Some(Target::Named(DETACHED.to_owned()));
    }
    let [name] = positional.as_slice() else {
        return None;
    };
    if PREVIOUS.contains(name) {
        return Some(Target::Previous);
    }
    if has(&["-t", "--track"]) {
        return name
            .split_once('/')
            .map(|(_, branch)| Target::Named(branch.to_owned()));
    }
    let path = checkout && (name.contains(['.', '*', '\\']) || name.ends_with('/'));
    (!path).then(|| Target::Named((*name).to_owned()))
}
