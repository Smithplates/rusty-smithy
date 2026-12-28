//! Embed the target of the shipped executable, including its ABI.

fn main() {
    let target = std::env::var("TARGET").expect("Cargo provides TARGET");
    println!("cargo::rustc-env=RUSTY_SMITHY_TARGET={target}");
}
