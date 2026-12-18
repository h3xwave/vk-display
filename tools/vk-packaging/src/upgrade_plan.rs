//! Print a per-user upgrade/rollback proposal. The planner has no write path.
#[derive(clap::Args)]
pub(crate) struct Args {
    /// Registered VK Display installation under local Programs.
    #[arg(long)]
    target: String,
    /// Proposed new same-volume backup directory.
    #[arg(long)]
    backup: String,
    /// Trusted portable ZIP outside the install, backup and profile.
    #[arg(long)]
    portable_zip: String,
    /// Candidate's complete source commit.
    #[arg(long)]
    revision: String,
    /// Independently obtained SHA-256 of the candidate ZIP.
    #[arg(long)]
    sha256: String,
}

#[cfg(windows)]
mod native;
#[cfg(any(windows, test))]
mod plan;
#[cfg(test)]
mod transaction;

pub(crate) fn run(_args: Args) -> i32 {
    #[cfg(not(windows))]
    {
        eprintln!("BLOCKED: the installed-edition plan requires Windows.");
        2
    }
    #[cfg(windows)]
    {
        let result = plan::inspect(
            &_args,
            std::env::var("LOCALAPPDATA").ok().as_deref(),
            std::env::var("APPDATA").ok().as_deref(),
            &crate::upgrade_preflight::local::Native,
            crate::installer::inspect_candidate,
        );
        match result {
            Ok(report) => {
                println!("{report}");
                0
            }
            Err(error) => {
                eprintln!("BLOCKED: {error}");
                2
            }
        }
    }
}
