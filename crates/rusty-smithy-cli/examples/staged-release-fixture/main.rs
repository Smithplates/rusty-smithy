//! Prepare and measure the staged release fixture without contacting GitHub.
#![allow(
    unused_crate_dependencies,
    reason = "The fixture uses a subset of the CLI dependencies"
)]

#[cfg(target_os = "linux")]
#[path = "../../tests/github_fixture/catalog.rs"]
#[allow(
    dead_code,
    reason = "The consumer tests also exercise catalog withdrawals"
)]
mod catalog;
#[cfg(target_os = "linux")]
#[path = "../../src/github.rs"]
#[allow(dead_code, reason = "The fixture only uses local catalog storage")]
mod github;
#[cfg(target_os = "linux")]
#[path = "../../src/release_lock.rs"]
#[allow(
    dead_code,
    reason = "The fixture resolves releases without operating on a project lock"
)]
mod release_lock;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
const HOST: &str = env!("RUSTY_SMITHY_TARGET");

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "linux")]
    let result = linux::run();
    #[cfg(not(target_os = "linux"))]
    let result: Result<(), &str> = Err("the staged release fixture requires Linux");
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
