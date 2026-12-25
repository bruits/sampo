mod add;
mod ci;
mod cli;
mod distribute;
mod init;
mod names;
mod prerelease;
mod publish;
mod release;
mod ui;
#[cfg(feature = "self-update")]
mod update;
mod version_check;

use cli::{Cli, Commands};
use std::process::ExitCode;
use version_check::VersionCheckResult;

/// Exit codes following Linux conventions.
mod exit {
    use std::process::ExitCode;

    /// Success, changes were made (or would be made in dry-run).
    pub const SUCCESS: ExitCode = ExitCode::SUCCESS;

    /// Error occurred.
    pub const ERROR: ExitCode = ExitCode::FAILURE;

    /// Success, but no changes were needed (no-op).
    /// no_changes() is a function rather than a const because ExitCode::from(2) isn't const-evaluable in stable Rust.
    pub fn no_changes() -> ExitCode {
        ExitCode::from(2)
    }

    /// Terminated by Ctrl-C (128 + SIGINT).
    pub const INTERRUPTED: i32 = 130;
}

/// Dialoguer leaves the cursor hidden when SIGINT kills a prompt (console-rs/dialoguer#77).
fn restore_cursor_on_interrupt() {
    let _ = ctrlc::set_handler(|| exit_interrupted());
}

fn exit_interrupted() -> ! {
    let term = dialoguer::console::Term::stderr();
    if term.is_term() {
        let _ = term.show_cursor();
    }
    std::process::exit(exit::INTERRUPTED);
}

fn main() -> ExitCode {
    restore_cursor_on_interrupt();

    let cli = Cli::from_argv(std::env::args_os()).unwrap_or_else(|error| error.exit());

    check_and_notify_update();

    match cli.command {
        Commands::Init => {
            let cwd = match std::env::current_dir() {
                Ok(dir) => dir,
                Err(e) => {
                    eprintln!("Failed to get current directory: {e}");
                    return exit::ERROR;
                }
            };
            match init::init_from_cwd(&cwd) {
                Ok(report) => {
                    println!("Initialized Sampo at {}", report.root.display());
                    let dir = report.root.join(".sampo");
                    if report.created_dir {
                        println!("  created: {}", dir.display());
                    }
                    if report.created_readme {
                        println!("  created: {}", dir.join("README.md").display());
                    }
                    if report.created_config {
                        println!("  created: {}", dir.join("config.toml").display());
                    }
                    if report.created_example {
                        println!("  created: {}", dir.join("changeset.md.example").display());
                    }
                }
                Err(e) => {
                    eprintln!("init error: {e}");
                    return exit::ERROR;
                }
            }
        }
        Commands::Add(args) => {
            if let Err(e) = add::run(&args) {
                eprintln!("Failed to add changeset: {e}");
                return exit::ERROR;
            }
        }
        Commands::Publish(args) => match publish::run(&args) {
            Ok(true) => {}
            Ok(false) => return exit::no_changes(),
            Err(e) => {
                eprintln!("Failed to publish packages: {e}");
                return exit::ERROR;
            }
        },
        Commands::Release(args) => match release::run(&args) {
            Ok(true) => {}
            Ok(false) => return exit::no_changes(),
            Err(e) => {
                eprintln!("Failed to release packages: {e}");
                return exit::ERROR;
            }
        },
        Commands::Distribute(args) => match distribute::run(&args) {
            Ok(true) => {}
            Ok(false) => return exit::no_changes(),
            Err(e) => {
                eprintln!("Failed to distribute releases: {e}");
                return exit::ERROR;
            }
        },
        // A pipeline takes any other code than 0 for a failure, so having nothing to do is a success.
        Commands::Ci(args) => {
            if let Err(e) = ci::run(&args.command) {
                eprintln!("Failed to run sampo ci: {e}");
                return exit::ERROR;
            }
        }
        Commands::Pre(args) => match prerelease::run(&args) {
            Ok(true) => {}
            Ok(false) => return exit::no_changes(),
            Err(e) => {
                eprintln!("Failed to manage pre-release versions: {e}");
                return exit::ERROR;
            }
        },
        #[cfg(feature = "self-update")]
        Commands::Update(args) => match update::run(&args) {
            Ok(true) => {}
            Ok(false) => return exit::no_changes(),
            Err(e) => {
                eprintln!("Failed to update Sampo: {e}");
                return exit::ERROR;
            }
        },
    }

    exit::SUCCESS
}

/// Checks for CLI updates and prints a hint if a newer version is available. Non-blocking, best-effort.
fn check_and_notify_update() {
    if let VersionCheckResult::UpdateAvailable { current, latest } =
        version_check::check_for_updates()
    {
        ui::log_hint(&format!(
            "A new version of Sampo is available: {current} → {latest}."
        ));

        if cfg!(feature = "self-update") {
            ui::log_hint("Run `sampo update` to update.");
        }
    }
}
