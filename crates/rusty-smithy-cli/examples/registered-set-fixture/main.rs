//! Warm a disposable Linux CLI cache from a local registry rehearsal.
#![allow(
    unused_crate_dependencies,
    reason = "The fixture uses a subset of the CLI dependencies"
)]

#[cfg(target_os = "linux")]
#[path = "../../tests/github_fixture/catalog.rs"]
#[allow(
    dead_code,
    reason = "Only the fixture registry and test helpers are shared"
)]
mod catalog;
#[cfg(target_os = "linux")]
#[path = "../../src/github.rs"]
#[allow(dead_code, reason = "The fixture supplies its own transport")]
mod github;
#[cfg(target_os = "linux")]
#[path = "../../src/release_lock.rs"]
#[allow(dead_code, reason = "The fixture never edits a project lock")]
mod release_lock;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
const HOST: &str = env!("RUSTY_SMITHY_TARGET");

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use clap::Parser;
    use std::process::ExitCode;

    match linux::Options::parse().prepare() {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> Result<(), &'static str> {
    Err("the registered set fixture requires Linux")
}
