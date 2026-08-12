//! `godepot` — build custom, stripped Godot export templates.

mod build;
mod cli;
mod config;
mod doctor;
mod godot;
mod lint;
mod naming;
mod paths;
mod platform;
mod profile;
mod runner;

use std::process::ExitCode;

fn main() -> ExitCode {
    match cli::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            // Config problems are the user's TOML; everything else is a build failure.
            if err.downcast_ref::<config::ConfigError>().is_some() {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
