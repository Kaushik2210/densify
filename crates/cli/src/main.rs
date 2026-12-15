//! `densify`: shrink images and videos without losing content. Inputs are never modified.

mod args;
mod commands;
mod phone;
mod ticker;
mod walk;

use clap::Parser;

fn main() -> std::process::ExitCode {
    let cli = args::Cli::parse();
    match commands::run(cli) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("densify: {err:#}");
            std::process::ExitCode::FAILURE
        }
    }
}
