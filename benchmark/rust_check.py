"""Compile a fresh Smithplates Rust client with the locked offline fixture."""

import os
import shutil
import subprocess
import tempfile
from pathlib import Path

from dependencies import HERE, WORK

FIXTURE = HERE / "rust-check"
TARGET = WORK / "rust-check-target"


def check_rust(directory):
    """Check the generated Catalog module without modifying the output tree."""
    source = Path(directory) / "src"
    catalog = source / "generated/catalog/mod.rs"
    if not catalog.is_file() or not catalog.stat().st_size:
        raise ValueError(f"Missing or empty generated Rust module: {catalog}")

    WORK.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="rust-check-", dir=WORK) as tmp:
        crate = Path(tmp)
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copyfile(FIXTURE / name, crate / name)
        shutil.copytree(source, crate / "src")
        # Cargo tracks env! in the local crate's fingerprint, even for identical mtimes.
        (crate / "lib.rs").write_text(
            'const _: &str = env!("SMITHPLATES_RUST_CHECK_ROOT");\n'
            '#[path = "src/generated/catalog/mod.rs"]\n'
            "pub mod catalog;\n"
            "pub use catalog::client::Client;\n",
            encoding="utf-8",
        )
        subprocess.run(
            [
                "cargo",
                "check",
                "--locked",
                "--offline",
                "--lib",
                "--target-dir",
                str(TARGET),
            ],
            cwd=crate,
            env={
                **os.environ,
                "SMITHPLATES_RUST_CHECK_ROOT": str(crate),
            },
            check=True,
            timeout=120,
        )
