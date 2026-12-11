//! Who is calling: the session `HEADWORK_SESSION` names, with the role the store records for it.
//!
//! `HEADWORK_ROLE` is never read: any shell of a session can change it, so the store's row is the record.

use headwork_core::{Actor, Role};
use headwork_store::{Store, StoreError};

use crate::home::Home;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Caller {
    User,
    Unknown(String),
    Unreadable(String),
    Recorded { id: String, role: Role },
}

/// Who is calling: the user, a session the store does not know, or a session with the role the store records for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity(Caller);

impl Identity {
    /// The user at the CLI: no session is named.
    #[must_use]
    pub const fn user() -> Self {
        Self(Caller::User)
    }

    /// A session with the role the store records for it.
    #[must_use]
    pub fn recorded(id: impl Into<String>, role: Role) -> Self {
        Self(Caller::Recorded {
            id: id.into(),
            role,
        })
    }

    /// The caller named by `HEADWORK_SESSION`, its role read from the store ([`Self::of_session`]); the user over a
    /// sandbox home, whose sessions are made up and whose store the caller wrote.
    ///
    /// # Errors
    ///
    /// Returns a store read error.
    pub fn resolve(home: &Home, store: &Store) -> Result<Self, StoreError> {
        if home.is_sandbox() {
            return Ok(Self::user());
        }
        Self::of_session(
            store,
            std::env::var(headwork_adapters::runtime::ENV_SESSION).ok(),
        )
    }

    /// The caller of `headwork mcp --serve`: [`Self::resolve`], except that over a sandbox home the session
    /// `HEADWORK_SESSION` names is looked up in the sandbox store too, so a seeded worker or analyzer can try
    /// its tools. The sandbox's sessions are made up, so the role forges nothing outside it; every other command keeps the
    /// user as the actor over a sandbox.
    ///
    /// # Errors
    ///
    /// Returns a store read error.
    pub fn resolve_serving(store: &Store) -> Result<Self, StoreError> {
        Self::of_session(
            store,
            std::env::var(headwork_adapters::runtime::ENV_SESSION).ok(),
        )
    }

    /// The caller of a session, its role the one the store records for that session; `HEADWORK_ROLE` is never read.
    ///
    /// The launcher sets `HEADWORK_ROLE` next to `HEADWORK_SESSION`, but any shell of a session can change it, so a
    /// worker could claim another role with an assignment. The session row is written by the launcher before
    /// `claude` starts, so it is the record of who the session is. A session the store does not know keeps its id and
    /// gets no role: unmanaged, it sees no tools and the CLI refuses it a backlog write. No session, or an empty id, is
    /// the user.
    ///
    /// An ended session keeps its stored role. The id of a live session is as readable in the store as an
    /// ended one, so filtering by state would narrow nothing; what holds is the guard's refusal to change
    /// `HEADWORK_SESSION`.
    ///
    /// # Errors
    ///
    /// Returns a store read error.
    pub fn of_session(store: &Store, session: Option<String>) -> Result<Self, StoreError> {
        let Some(id) = session.filter(|id| !id.is_empty()) else {
            return Ok(Self::user());
        };
        Ok(match store.hook_session(&id)?.map(|row| row.role) {
            Some(role) => Self(Caller::Recorded { id, role }),
            None => Self(Caller::Unknown(id)),
        })
    }

    /// The caller named by `HEADWORK_SESSION` for a command that needs no store of its own ([`Self::at_session`]).
    #[must_use]
    pub fn at(home: &Home) -> Self {
        Self::at_session(
            home,
            std::env::var(headwork_adapters::runtime::ENV_SESSION).ok(),
        )
    }

    /// The caller of `session` read without writing or creating anything.
    ///
    /// No session, an empty id, or a sandbox home is the user and the store is not touched. A named session opens the store read only,
    /// and only when `state.db` is a file; its row's role is the role. No store, or an id the store has no row for, is
    /// [`Self::is_unknown`]; an open or read error (a store behind a migration included) is [`Self::is_unreadable`]. Both
    /// leave the id with no role, which acts as a worker: a named session never acts as the user.
    #[must_use]
    pub fn at_session(home: &Home, session: Option<String>) -> Self {
        let Some(id) = session.filter(|id| !id.is_empty() && !home.is_sandbox()) else {
            return Self::user();
        };
        let path = home.store_path();
        if !path.is_file() {
            return Self(Caller::Unknown(id));
        }
        match Store::open_read_only(&path) {
            Ok(store) => {
                Self::of_session(&store, Some(id.clone())).unwrap_or(Self(Caller::Unreadable(id)))
            }
            Err(_) => Self(Caller::Unreadable(id)),
        }
    }

    /// The session id, when one is named.
    #[must_use]
    pub fn session(&self) -> Option<&str> {
        match &self.0 {
            Caller::User => None,
            Caller::Unknown(id) | Caller::Unreadable(id) | Caller::Recorded { id, .. } => Some(id),
        }
    }

    /// The role the store records for the session, when it knows it.
    #[must_use]
    pub const fn role(&self) -> Option<Role> {
        match &self.0 {
            Caller::Recorded { role, .. } => Some(*role),
            Caller::User | Caller::Unknown(_) | Caller::Unreadable(_) => None,
        }
    }

    /// Whether a session is named that the store does not know.
    #[must_use]
    pub const fn is_unknown(&self) -> bool {
        matches!(self.0, Caller::Unknown(_))
    }

    /// Whether a session is named but the store could not be read (it is behind a migration, or an open or read failed).
    ///
    /// Such a caller acts as a worker, like an unknown one; callers that log events can say the actor is a fallback.
    #[must_use]
    pub const fn is_unreadable(&self) -> bool {
        matches!(self.0, Caller::Unreadable(_))
    }

    /// Who acts for this identity: a worker, the console, or the user when no session is named.
    ///
    /// A session the store does not know acts as a worker, the role with the fewest rights, never as the user: only the
    /// user's own shell names no session.
    #[must_use]
    pub const fn actor(&self) -> Actor {
        match &self.0 {
            Caller::Recorded {
                role: Role::Worker, ..
            }
            | Caller::Unknown(_)
            | Caller::Unreadable(_) => Actor::Worker,
            Caller::Recorded {
                role: Role::Console,
                ..
            } => Actor::Console,
            Caller::Recorded {
                role: Role::Desk, ..
            } => Actor::Desk,
            Caller::User => Actor::User,
        }
    }

    /// The session and its role, when the store records the session.
    #[must_use]
    pub fn managed(&self) -> Option<(&str, Role)> {
        match &self.0 {
            Caller::Recorded { id, role } => Some((id, *role)),
            Caller::User | Caller::Unknown(_) | Caller::Unreadable(_) => None,
        }
    }
}
