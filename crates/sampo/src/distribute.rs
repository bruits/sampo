use crate::cli::DistributeArgs;
use sampo_core::errors::Result;
use sampo_core::run_distribute;

/// Returns `Ok(true)` if a release reached a channel (or would in dry-run mode),
/// `Ok(false)` if there was nothing to distribute or every channel was up to date.
pub fn run(args: &DistributeArgs) -> Result<bool> {
    let cwd = std::env::current_dir()?;
    let output = run_distribute(&cwd, args.dry_run, &args.tags)?;

    Ok(!output.tags.is_empty())
}
