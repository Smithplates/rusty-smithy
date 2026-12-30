use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use rusty_smithy_build::FileManifest;
use tempfile::{NamedTempFile, TempDir, TempPath};

use super::{Files, output::destination_exists, private_directory};

pub(super) fn publish(
    manifest: &mut FileManifest,
    files: Files,
    providers: Option<TempDir>,
) -> Result<(), String> {
    let Some(root) = providers else {
        for (relative, bytes) in files {
            manifest.write(relative, bytes)?;
        }
        return Ok(());
    };
    root.close()
        .map_err(|e| format!("cleaning up provider outputs: {e}"))?;

    let mut changes = Changes::default();
    let base = manifest.base_dir();
    for (relative, bytes) in &files {
        if let Err(error) = changes.write(base, relative, bytes) {
            return Err(changes.rollback(format!("{}: {error}", base.join(relative).display())));
        }
    }
    // All paths came from collect. Record them only after the last write succeeds.
    files
        .keys()
        .try_for_each(|relative| manifest.add_file(relative))
        .map_err(|error| changes.rollback(error))
}

#[derive(Default)]
struct Changes {
    originals: Option<TempDir>,
    files: Vec<(PathBuf, Option<PathBuf>)>,
    directories: Vec<PathBuf>,
}

impl Changes {
    fn write(&mut self, base: &Path, relative: &Path, bytes: &[u8]) -> io::Result<()> {
        let mut target = base.to_owned();
        for component in relative.components() {
            let Component::Normal(name) = component else {
                return Err(io::Error::other("invalid artifact path"));
            };
            if !destination_exists(&target, true)? {
                fs::create_dir(&target)?;
                self.directories.push(target.clone());
            }
            target.push(name);
        }
        let parent = target
            .parent()
            .ok_or_else(|| io::Error::other("missing artifact directory"))?;
        let replace = destination_exists(&target, false)?;
        let mut staged = NamedTempFile::new_in(parent)?;
        staged.write_all(bytes)?;
        let staged = staged.into_temp_path();
        if replace {
            return self.replace(base, &target, staged);
        }
        staged.persist_noclobber(&target)?;
        self.files.push((target, None));
        Ok(())
    }

    fn replace(&mut self, base: &Path, target: &Path, staged: TempPath) -> io::Result<()> {
        // Keep originals outside the artifact so no generated name can address them.
        let originals = if let Some(dir) = &self.originals {
            dir
        } else {
            let projection = base
                .parent()
                .ok_or_else(|| io::Error::other("missing projection directory"))?;
            self.originals.insert(private_directory(projection)?)
        };
        let backup = originals.path().join(self.files.len().to_string());
        fs::rename(target, &backup)?;
        self.files.push((target.to_owned(), Some(backup)));
        staged.persist_noclobber(target)?;
        Ok(())
    }

    fn rollback(self, mut failure: String) -> String {
        // Never recursively clean up a directory that may still hold an original.
        let originals = self.originals.map(TempDir::keep);
        for (target, backup) in self.files.into_iter().rev() {
            if let Some(original) = backup {
                if let Err(error) = fs::rename(&original, &target) {
                    let _ = write!(
                        failure,
                        "; restoring {}: {error}; original retained at {}",
                        target.display(),
                        original.display()
                    );
                }
            } else if let Err(error) = fs::remove_file(&target) {
                let _ = write!(failure, "; removing {}: {error}", target.display());
            }
        }
        for directory in self.directories.into_iter().rev().chain(originals) {
            if let Err(error) = fs::remove_dir(&directory) {
                let _ = write!(failure, "; removing {}: {error}", directory.display());
            }
        }
        failure
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use rusty_smithy_build::{
        BuildConfig, PluginContext, ProjectionConfig, SmithyBuild, SmithyBuildPlugin,
    };
    use serde_json::json;
    use test_case::test_case;

    use super::{Changes, NamedTempFile, publish};
    use crate::output::{Budget, collect};

    struct Fixture {
        composed: bool,
        block_last: bool,
    }

    impl SmithyBuildPlugin for Fixture {
        fn name(&self) -> &'static str {
            "publication-fixture"
        }

        fn execute(&self, ctx: &mut PluginContext<'_>) -> Result<(), String> {
            let scratch = tempfile::tempdir().unwrap();
            let stage = scratch.path().join("output");
            fs::create_dir_all(stage.join("a")).unwrap();
            fs::create_dir_all(stage.join("b/nested")).unwrap();
            fs::create_dir_all(stage.join("z")).unwrap();
            fs::write(stage.join("a/first"), b"replacement").unwrap();
            fs::write(stage.join("b/nested/added"), [0, 255]).unwrap();
            fs::write(stage.join("z/last"), b"last").unwrap();
            let base = ctx.manifest.base_dir();
            let files = collect(&stage, None, Some(base), &mut Budget::default()).unwrap();
            if self.block_last {
                // Force the last directory creation to fail after destination checks.
                fs::write(base.join("z"), b"blocker").unwrap();
            }
            let providers = self.composed.then_some(scratch);
            let result = publish(ctx.manifest, files, providers);
            if self.block_last && self.composed {
                assert!(ctx.manifest.files().is_empty());
            }
            result
        }
    }

    #[test_case(true; "composed artifact restores previous output")]
    #[test_case(false; "ordinary plugin keeps earlier writes")]
    fn late_failure_and_retry(composed: bool) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let base = root.join("source/bundle");
        fs::create_dir_all(base.join("a")).unwrap();
        let first = base.join("a/first");
        let added = base.join("b/nested/added");
        let last = base.join("z/last");
        let unrelated = base.join("a/unrelated");
        fs::write(&first, b"original").unwrap();
        fs::write(&unrelated, b"keep").unwrap();
        let run = |block_last| {
            let mut build = SmithyBuild::new(BuildConfig {
                output_directory: Some(root.clone()),
                projections: [("source".into(), ProjectionConfig::default())].into(),
                plugins: [("publication-fixture::bundle".into(), json!({}))].into(),
                ..BuildConfig::default()
            });
            build.register_plugin(Fixture {
                composed,
                block_last,
            });
            build.build()
        };
        let error = run(true).unwrap_err();
        assert!(
            error.contains(&base.join("z").display().to_string()),
            "{error}"
        );
        assert_eq!(fs::read_dir(root.join("source")).unwrap().count(), 1);
        assert_eq!(fs::read(base.join("z")).unwrap(), b"blocker");
        assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
        if composed {
            assert_eq!(fs::read(&first).unwrap(), b"original");
            assert!(!base.join("b").exists());
        } else {
            assert_eq!(fs::read(&first).unwrap(), b"replacement");
            assert_eq!(fs::read(&added).unwrap(), [0, 255]);
        }

        fs::remove_file(base.join("z")).unwrap();
        let result = run(false).unwrap();
        assert_eq!(fs::read_dir(root.join("source")).unwrap().count(), 1);
        assert_eq!(fs::read(&first).unwrap(), b"replacement");
        assert_eq!(fs::read(&added).unwrap(), [0, 255]);
        assert_eq!(fs::read(&last).unwrap(), b"last");
        assert_eq!(fs::read(unrelated).unwrap(), b"keep");
        assert_eq!(
            result.artifacts["source"]["bundle"],
            [first, added, last].into()
        );
    }

    #[test_case(false; "restore the current file and earlier writes")]
    #[test_case(true; "retain blocked original and continue rollback")]
    fn failed_install_after_displacing_an_original(block_restore: bool) {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("bundle");
        fs::create_dir(&base).unwrap();
        let first = base.join("first");
        let second = base.join("second");
        fs::write(&first, b"one").unwrap();
        fs::write(&second, b"two").unwrap();
        let mut changes = Changes::default();
        changes.write(&base, Path::new("first"), b"new").unwrap();
        let staged = NamedTempFile::new_in(&base).unwrap().into_temp_path();
        fs::remove_file(&staged).unwrap();
        let failure = changes.replace(&base, &second, staged).unwrap_err();
        assert_eq!(failure.kind(), std::io::ErrorKind::NotFound);
        assert!(!second.exists());
        let backup = changes.files[1].1.clone().unwrap();
        if block_restore {
            fs::create_dir(&second).unwrap();
            fs::write(second.join("other"), b"unrelated").unwrap();
        }

        let error = changes.rollback(failure.to_string());
        assert_eq!(fs::read(first).unwrap(), b"one");
        if block_restore {
            assert!(error.contains(&backup.display().to_string()), "{error}");
            assert_eq!(fs::read(backup).unwrap(), b"two");
            assert_eq!(fs::read(second.join("other")).unwrap(), b"unrelated");
        } else {
            assert_eq!(error, failure.to_string());
            assert_eq!(fs::read(second).unwrap(), b"two");
            assert!(!backup.exists());
        }
    }
}
