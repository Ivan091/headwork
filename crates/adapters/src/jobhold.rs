//! Holding every process a job starts, so a stop can end them all.
//!
//! Parent links are not enough: Git Bash's `fork` and `exec` leave a shell whose recorded parent is gone, and its
//! children get almost none of its environment, so neither a walk from the job's pid nor a mark finds it. On Windows
//! the process that runs a job therefore puts itself into a Job Object no process can leave: whatever it starts is in
//! it, and the object ends all of it when that process dies. On unix the job leads its own process group.

use crate::proc::{self, ProcError};

/// The job object of this process.
#[derive(Debug)]
pub struct Holder(imp::Held);

impl Holder {
    /// Puts this process into a new job object, which whatever it starts from now on cannot leave.
    ///
    /// # Errors
    ///
    /// Returns [`ProcError::Tool`] when the job object cannot be made or joined.
    pub fn new() -> Result<Self, ProcError> {
        imp::hold().map(Self)
    }

    /// The processes held, this one left out.
    ///
    /// # Errors
    ///
    /// Returns [`ProcError::Tool`] when the job object cannot be read.
    pub fn others(&self) -> Result<Vec<u32>, ProcError> {
        let me = std::process::id();
        Ok(imp::members(&self.0)?
            .into_iter()
            .filter(|pid| *pid != me)
            .collect())
    }

    /// Ends every other held process once; a Zellij server is left running. `jobs_dir` is the folder of the job's
    /// files.
    ///
    /// # Errors
    ///
    /// Returns [`ProcError::Tool`] when the job object cannot be read.
    pub fn end_others(&self, jobs_dir: &std::path::Path) -> Result<(), ProcError> {
        for pid in self.others()? {
            let Some(identity) = proc::identify(pid) else {
                continue;
            };
            proc::record_job_process(jobs_dir, pid);
            match proc::kill_one(pid, &identity) {
                Ok(_) | Err(ProcError::ZellijServer { .. } | ProcError::Refused(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
mod imp {
    use std::mem::ManuallyDrop;

    use win32job::{ExtendedLimitInfo, Job};

    use crate::proc::ProcError;

    /// Never closed before the process ends: closing it ends this process too.
    pub(super) type Held = ManuallyDrop<Job>;

    fn tool(error: impl std::fmt::Display) -> ProcError {
        ProcError::Tool {
            tool: "job object",
            source: std::io::Error::other(error.to_string()),
        }
    }

    pub(super) fn hold() -> Result<Held, ProcError> {
        let mut info = ExtendedLimitInfo::new();
        info.limit_kill_on_job_close();
        let job = ManuallyDrop::new(Job::create_with_limit_info(&info).map_err(tool)?);
        job.assign_current_process().map_err(tool)?;
        Ok(job)
    }

    pub(super) fn members(job: &Held) -> Result<Vec<u32>, ProcError> {
        Ok(job
            .query_process_id_list()
            .map_err(tool)?
            .into_iter()
            .filter_map(|pid| u32::try_from(pid).ok())
            .collect())
    }
}

#[cfg(unix)]
mod imp {
    use crate::proc::ProcError;

    #[derive(Debug)]
    pub(super) struct Held;

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the same signature as the windows module"
    )]
    pub(super) const fn hold() -> Result<Held, ProcError> {
        Ok(Held)
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the same signature as the windows module"
    )]
    pub(super) const fn members(_held: &Held) -> Result<Vec<u32>, ProcError> {
        Ok(Vec::new())
    }
}
