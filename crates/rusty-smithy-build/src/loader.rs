use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::{BufReader, ErrorKind, Read, Seek};
use std::path::{Component, Path, PathBuf};

use rusty_smithy_ast::{
    Document, OperationIo, OperationPropertyKind, Shape, ShapeKind, StatementKind, Target,
};
use rusty_smithy_interpreter::{
    AssembledModel, DiagnosticKind, HttpResponseCodeEvent, Model, SourceRange,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::json_ast_to_idl;
use zip::ZipArchive;

use crate::{RELEASE_STAGING_PREFIX, Snapshot};

const JAR_MANIFEST: &str = "META-INF/smithy/manifest";
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_MODEL_BYTES: u64 = 64 * 1024 * 1024;
const MAX_JAR_MODEL_BYTES: u64 = 128 * 1024 * 1024;
// Matches the edit artifacts in rusty-smithy-dependency-cache/src/edit/journal.rs.
const EDIT_STAGING_PREFIX: &str = ".rusty-smithy-edit-";
const EDIT_STAGE_SUFFIX_LEN: usize = 16;

pub(crate) struct Loaded {
    pub snapshot: Snapshot,
    pub sources: BTreeMap<PathBuf, Vec<u8>>,
    pub source_ids: BTreeSet<String>,
    pub source_metadata: BTreeSet<String>,
    pub warnings: Vec<String>,
    // Keep source locations in warnings, but report these events on the final model only.
    pub response_warnings: BTreeMap<usize, HttpResponseCodeEvent>,
}

// Source bytes already live in Loaded::sources. Imports have no output path
// in that map, so retain their text separately, in discovery order.
struct Input {
    name: String,
    relative: PathBuf,
    import: Option<String>,
}

pub(super) struct Cached {
    files: Vec<Input>,
    discovery_warnings: usize,
    loaded: Loaded,
}

impl Cached {
    fn expected(
        &self,
        index: usize,
        name: &str,
        relative: &Path,
        is_source: bool,
    ) -> Option<&[u8]> {
        let file = self.files.get(index)?;
        if file.name != name || file.relative != relative {
            return None;
        }
        match (&file.import, is_source) {
            (None, true) => self.loaded.sources.get(relative).map(Vec::as_slice),
            (Some(text), false) => Some(text.as_bytes()),
            _ => None,
        }
    }
}

#[derive(Default)]
enum Mode<'a> {
    #[default]
    Once,
    Record,
    Probe {
        cached: &'a Cached,
        next: usize,
        scratch: Vec<u8>,
    },
}

#[derive(Default)]
struct Inputs<'a> {
    mode: Mode<'a>,
    files: Vec<Input>,
    seen: HashSet<PathBuf>,
    sources: BTreeMap<PathBuf, Vec<u8>>,
    documents: Vec<(String, Document)>,
    warnings: Vec<String>,
}

pub(crate) fn load(
    sources: &[PathBuf],
    imports: &[PathBuf],
    output: &Path,
) -> Result<Loaded, String> {
    let mut inputs = Inputs::default();
    let source_count = inputs.collect(sources, imports, output)?;
    inputs.assemble(source_count)
}

pub(super) fn refresh<'a>(
    cache: &'a mut Option<Cached>,
    sources: &[PathBuf],
    imports: &[PathBuf],
    output: &Path,
) -> Result<&'a Loaded, String> {
    let unchanged = |previous: &Cached| {
        let mut probe = Inputs {
            mode: Mode::Probe {
                cached: previous,
                next: 0,
                scratch: Vec::new(),
            },
            ..Inputs::default()
        };
        probe.collect(sources, imports, output).is_ok()
            && matches!(probe.mode, Mode::Probe { next, .. } if next == previous.files.len())
            && probe.warnings == previous.loaded.warnings[..previous.discovery_warnings]
    };
    // Replay cold discovery on a miss, including probe errors. An earlier
    // parse error must still win over a later discovery failure.
    let record = || -> Result<Cached, String> {
        let mut inputs = Inputs {
            mode: Mode::Record,
            ..Inputs::default()
        };
        let source_count = inputs.collect(sources, imports, output)?;
        let mut cached = Cached {
            files: std::mem::take(&mut inputs.files),
            discovery_warnings: inputs.warnings.len(),
            loaded: inputs.assemble(source_count)?,
        };
        cached.loaded.snapshot.formats = Some(Box::default());
        Ok(cached)
    };
    let current = match cache {
        Some(previous) => {
            if !unchanged(previous) {
                *previous = record()?;
            }
            previous
        }
        None => cache.insert(record()?),
    };
    Ok(&current.loaded)
}

impl Inputs<'_> {
    fn collect(
        &mut self,
        sources: &[PathBuf],
        imports: &[PathBuf],
        output: &Path,
    ) -> Result<usize, String> {
        let output = match output.canonicalize() {
            Ok(path) => Some(path),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(format!("{}: {error}", output.display())),
        };
        for root in sources {
            self.discover(root, output.as_deref(), true)?;
        }
        let source_count = self.documents.len();
        for root in imports {
            self.discover(root, output.as_deref(), false)?;
        }
        Ok(source_count)
    }

    fn assemble(mut self, source_count: usize) -> Result<Loaded, String> {
        let files: Vec<_> = self
            .documents
            .iter()
            .map(|(name, doc)| (name.as_str(), doc))
            .collect();
        let (model, diagnostics) = AssembledModel::assemble(&files);
        let mut response_warnings = BTreeMap::new();
        for diagnostic in diagnostics {
            let mut message = format!(
                "{}: {}: {}",
                location(&diagnostic.primary),
                diagnostic.severity(),
                diagnostic.kind
            );
            if let Some(related) = diagnostic.related {
                message.push_str(" (related: ");
                message.push_str(&location(&related));
                message.push(')');
            }
            if let DiagnosticKind::HttpResponseCodeSemantics(event) = diagnostic.kind {
                drop(response_warnings.insert(self.warnings.len(), event));
            }
            self.warnings.push(message);
        }
        let model = model.ok_or_else(|| self.warnings.join("\n"))?;
        let mut loaded = Loaded {
            snapshot: Snapshot::new(model.into()),
            sources: self.sources,
            source_ids: BTreeSet::new(),
            source_metadata: BTreeSet::new(),
            warnings: self.warnings,
            response_warnings,
        };
        for (_, document) in self.documents.iter().take(source_count) {
            collect_source_declarations(document, &mut loaded);
        }
        Ok(loaded)
    }
}

fn location(range: &SourceRange) -> String {
    format!(
        "{} at bytes {}..{}",
        range.source, range.span.start, range.span.end
    )
}

impl Inputs<'_> {
    fn discover(
        &mut self,
        root: &Path,
        output: Option<&Path>,
        is_source: bool,
    ) -> Result<(), String> {
        // Resolve explicit roots, but never follow symlinks inside a directory.
        let base = root
            .canonicalize()
            .map_err(|error| format!("{}: {error}", root.display()))?;
        if output.is_some_and(|out| base.starts_with(out)) {
            return Err(format!(
                "input {} is inside the build output directory",
                root.display()
            ));
        }
        let mut pending = vec![base.clone()];
        while let Some(path) = pending.pop() {
            if output.is_some_and(|out| path.starts_with(out)) {
                continue;
            }
            let metadata = path
                .symlink_metadata()
                .map_err(|error| format!("{}: {error}", path.display()))?;
            if metadata.is_dir() {
                let children = discover_children(&path)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                pending.extend(children.into_iter().rev());
            } else if metadata.is_file() {
                let relative = if path == base {
                    Path::new(
                        root.file_name()
                            .ok_or_else(|| format!("invalid model path: {}", root.display()))?,
                    )
                } else {
                    path.strip_prefix(&base)
                        .map_err(|error| error.to_string())?
                };
                match relative.extension().and_then(|ext| ext.to_str()) {
                    Some("smithy" | "json" | "jar") if !self.seen.insert(path.clone()) => {}
                    Some("smithy" | "json") => self.read(&path, relative, is_source)?,
                    Some("jar") => {
                        let name = path.display().to_string();
                        let file =
                            fs::File::open(&path).map_err(|error| format!("{name}: {error}"))?;
                        // SourcesPlugin includes the relative JAR filename for directory roots.
                        let mut prefix = PathBuf::new();
                        if path != base {
                            prefix.push(relative);
                        }
                        prefix.push(
                            relative
                                .file_stem()
                                .ok_or_else(|| format!("Invalid JAR path: {name}"))?,
                        );
                        self.read_jar(BufReader::new(file), &name, is_source.then_some(&prefix))
                            .map_err(|error| format!("{name}: {error}"))?;
                    }
                    _ if path == base => self.warnings.push(format!(
                        "Omitting unsupported model file: {}",
                        path.display()
                    )),
                    _ => {}
                }
            } else if path == base {
                return Err(format!(
                    "{}: expected a regular file or directory",
                    root.display()
                ));
            }
        }
        Ok(())
    }

    fn read(&mut self, path: &Path, relative: &Path, is_source: bool) -> Result<(), String> {
        if let Mode::Probe {
            cached,
            next,
            scratch,
        } = &mut self.mode
        {
            let expected = cached
                .expected(*next, &path.to_string_lossy(), relative, is_source)
                .ok_or("model input changed")?;
            // One byte past the cached length detects appends without relying
            // on metadata. A miss replays discovery and UTF-8 checks in order.
            scratch.clear();
            let _ = fs::File::open(path)
                .and_then(|file| file.take(expected.len() as u64 + 1).read_to_end(scratch))
                .map_err(|error| error.to_string())?;
            if scratch != expected {
                return Err("model input changed".into());
            }
            *next += 1;
            return Ok(());
        }
        let name = path.display().to_string();
        let text = fs::read_to_string(path).map_err(|error| format!("{name}: {error}"))?;
        self.add_model(name, text, relative, is_source)
    }

    fn read_jar(
        &mut self,
        reader: impl Read + Seek,
        name: &str,
        source_prefix: Option<&Path>,
    ) -> Result<(), String> {
        let mut jar = ZipArchive::new(reader).map_err(|error| format!("Invalid JAR: {error}"))?;
        if source_prefix.is_none() && jar.index_for_name(JAR_MANIFEST).is_none() {
            return Ok(());
        }
        if jar.has_duplicate_names() {
            return Err("Duplicate JAR entry names".into());
        }
        let manifest = read_entry(&mut jar, JAR_MANIFEST, MAX_MANIFEST_BYTES)?;
        let mut remaining = MAX_JAR_MODEL_BYTES;
        let mut seen = BTreeSet::new();
        for line in manifest.split(['\r', '\n']) {
            if line.is_empty() || line.starts_with('#') || !seen.insert(line) {
                continue;
            }
            check_resource(line)?;
            let entry = format!("META-INF/smithy/{line}");
            let text = read_entry(&mut jar, &entry, remaining.min(MAX_MODEL_BYTES))?;
            remaining -= text.len() as u64;
            let target = source_prefix.unwrap_or(Path::new("")).join(line);
            self.add_model(
                format!("{name}!/{entry}"),
                text,
                &target,
                source_prefix.is_some(),
            )?;
        }
        Ok(())
    }

    fn add_model(
        &mut self,
        name: String,
        text: String,
        relative: &Path,
        is_source: bool,
    ) -> Result<(), String> {
        if let Mode::Probe { cached, next, .. } = &mut self.mode {
            if cached.expected(*next, &name, relative, is_source) != Some(text.as_bytes()) {
                return Err("model input changed".into());
            }
            *next += 1;
            return Ok(());
        }
        let recorded_name = matches!(self.mode, Mode::Record).then(|| name.clone());
        if relative.extension().is_some_and(|ext| ext == "json") || relative.ends_with(".json") {
            for (file, idl) in json_ast_to_idl(&text).map_err(|error| format!("{name}: {error}"))? {
                self.parse(format!("{name} (generated {file})"), &idl)?;
            }
        } else {
            self.parse(name, &text)?;
        }
        let import = if is_source {
            check_source_path(relative)?;
            if relative
                .ancestors()
                .any(|path| self.sources.contains_key(path))
                || self
                    .sources
                    .range(relative.to_owned()..)
                    .next()
                    .is_some_and(|(path, _)| path.starts_with(relative))
            {
                return Err(format!("Source file conflict: {}", relative.display()));
            }
            drop(self.sources.insert(relative.to_owned(), text.into_bytes()));
            None
        } else {
            Some(text)
        };
        if let Some(name) = recorded_name {
            self.files.push(Input {
                name,
                relative: relative.to_owned(),
                import,
            });
        }
        Ok(())
    }

    fn parse(&mut self, name: String, text: &str) -> Result<(), String> {
        let document = parse_document(text).map_err(|error| format!("{name}: {error}"))?;
        self.documents.push((name, document));
        Ok(())
    }
}

fn discover_children(path: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut children = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.as_encoded_bytes();
        let is_edit_artifact = name
            .strip_prefix(EDIT_STAGING_PREFIX.as_bytes())
            .is_some_and(|suffix| {
                matches!(suffix, b"journal" | b"marker")
                    || (suffix.len() == EDIT_STAGE_SUFFIX_LEN
                        && suffix.iter().all(u8::is_ascii_alphanumeric))
            });
        let is_release_staging = name.starts_with(RELEASE_STAGING_PREFIX.as_bytes());
        if is_edit_artifact || is_release_staging {
            // Skip artifacts before queueing paths their owner may remove.
            match entry.file_type() {
                Ok(kind) if is_edit_artifact && !kind.is_dir() => continue,
                Ok(kind) if is_release_staging && kind.is_dir() => continue,
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            }
        }
        children.push(entry.path());
    }
    // Siblings have the same prefix and a single normal filename.
    children.sort_unstable_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    Ok(children)
}

fn check_resource(line: &str) -> Result<(), String> {
    if line.len() > 4096
        || line.split('/').any(|part| matches!(part, "" | "." | ".."))
        || line
            .chars()
            .any(|c| c.is_control() || "\\?%*:|\"'><# ".contains(c))
    {
        return Err(format!(
            "Illegal Smithy model manifest syntax in {JAR_MANIFEST}: `{line}`"
        ));
    }
    if !matches!(line.rsplit_once('.'), Some((_, "smithy" | "json"))) {
        return Err(format!(
            "Invalid file referenced by Smithy JAR manifest: {line}"
        ));
    }
    Ok(())
}

fn read_entry(
    jar: &mut ZipArchive<impl Read + Seek>,
    name: &str,
    limit: u64,
) -> Result<String, String> {
    let entry = jar
        .by_name(name)
        .map_err(|error| format!("{name}: {error}"))?;
    if !entry.is_file() {
        return Err(format!("{name}: expected a regular JAR entry"));
    }
    let size = entry.size();
    if size > limit {
        return Err(format!("{name}: JAR entry exceeds {limit} byte limit"));
    }
    // Bound actual inflation independently of the central directory's size claim.
    let mut text = String::new();
    let count = entry
        .take(size + 1)
        .read_to_string(&mut text)
        .map_err(|error| format!("{name}: {error}"))?;
    if count as u64 != size {
        return Err(format!("{name}: incorrect JAR entry size"));
    }
    Ok(text)
}

fn check_source_path(path: &Path) -> Result<(), String> {
    if path.components().all(|component| {
        matches!(component, Component::Normal(name)
        if name.to_str().is_some_and(|part| !part.contains(['\\', ':', '\r', '\n'])))
    }) && !path.starts_with("manifest")
    {
        Ok(())
    } else {
        Err(format!("Unsafe source manifest path: {}", path.display()))
    }
}

fn collect_source_declarations(document: &Document, loaded: &mut Loaded) {
    let mut namespace = "";
    for statement in &document.statements {
        match &statement.kind {
            StatementKind::Namespace(name) => namespace = &name.value,
            StatementKind::Metadata { key, .. } => {
                let _ = loaded.source_metadata.insert(key.value.clone());
            }
            StatementKind::Shape(shape) => {
                record_shape(
                    namespace,
                    shape,
                    loaded.snapshot.model(),
                    &mut loaded.source_ids,
                );
                if let ShapeKind::Operation { properties, .. } = &shape.kind {
                    for property in properties {
                        if let OperationPropertyKind::Input(OperationIo::Inline(io))
                        | OperationPropertyKind::Output(OperationIo::Inline(io)) = &property.kind
                        {
                            record_shape(
                                namespace,
                                io,
                                loaded.snapshot.model(),
                                &mut loaded.source_ids,
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn record_shape(namespace: &str, shape: &Shape, model: &Model, ids: &mut BTreeSet<String>) {
    let id = format!("{namespace}#{}", shape.name.value);
    // Follow only inline collections declared here, never an imported member
    // inherited through a mixin or a reference to a named shape.
    let mut pending = Vec::new();
    for member in shape.kind.members() {
        if matches!(member.target, Target::List { .. } | Target::Map { .. })
            && let Some(resolved) = model
                .shapes
                .get(&id)
                .and_then(|s| s.members().iter().find(|m| m.name == member.name.value))
        {
            pending.push(&resolved.target);
        }
    }
    let _ = ids.insert(id);
    while let Some(target) = pending.pop() {
        if model
            .traits
            .get(target)
            .is_some_and(|traits| traits.contains_key("smithy.api#synthetic"))
            && ids.insert(target.clone())
            && let Some(collection) = model.shapes.get(target)
        {
            pending.extend(collection.members().iter().map(|member| &member.target));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{Cursor, Write};
    use std::path::{Path, PathBuf};

    use test_case::test_case;
    use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

    use super::{
        Inputs, JAR_MANIFEST, RELEASE_STAGING_PREFIX, check_resource, discover_children, read_entry,
    };

    fn archive(entries: &[(&str, &str)]) -> Cursor<Vec<u8>> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for &(name, contents) in entries {
            writer.start_file(name, options).unwrap();
            writer.write_all(contents.as_bytes()).unwrap();
        }
        writer.finish().unwrap()
    }

    #[test]
    fn reads_only_distinct_manifest_entries() {
        let model = "$version: \"2\"\nnamespace example\nstring Value\n";
        let jar = archive(&[
            (JAR_MANIFEST, "# ignore\r\n\rdir/a.smithy\rdir/a.smithy\n"),
            ("META-INF/smithy/dir/a.smithy", model),
            ("META-INF/smithy/unlisted.smithy", "invalid"),
        ]);
        let mut inputs = Inputs::default();
        inputs
            .read_jar(jar, "example.jar", Some(Path::new("example")))
            .unwrap();
        assert_eq!(inputs.documents.len(), 1);
        assert_eq!(
            inputs.sources[Path::new("example/dir/a.smithy")],
            model.as_bytes()
        );
    }

    #[test]
    fn skips_only_recursive_release_staging_directories() {
        let temp = tempfile::tempdir().unwrap();
        let hidden = temp.path().join(".models");
        let staging = hidden.join(format!("{RELEASE_STAGING_PREFIX}fixture"));
        fs::create_dir_all(&staging).unwrap();
        let model = "$version: \"2\"\nnamespace example\nstring Value\n";
        let prefixed_file = format!("{RELEASE_STAGING_PREFIX}source.smithy");
        fs::write(temp.path().join(&prefixed_file), model).unwrap();
        fs::write(hidden.join(".source.smithy"), model).unwrap();
        fs::write(staging.join("traits.smithy"), model).unwrap();

        let mut inputs = Inputs::default();
        inputs.discover(temp.path(), None, true).unwrap();
        assert_eq!(
            inputs
                .sources
                .keys()
                .map(PathBuf::as_path)
                .collect::<Vec<_>>(),
            [
                Path::new(".models/.source.smithy"),
                Path::new(&prefixed_file)
            ]
        );
        assert_eq!(inputs.documents.len(), 2);

        inputs.discover(&staging, None, false).unwrap();
        assert_eq!(inputs.documents.len(), 3);
    }

    #[test_case(".rusty-smithy-edit-journal"; "journal")]
    #[test_case(".rusty-smithy-edit-marker"; "marker")]
    #[test_case(".rusty-smithy-edit-AbCdEf0123456789"; "stage")]
    fn skips_edit_staging_names_only_during_directory_discovery(name: &str) {
        let temp = tempfile::tempdir().unwrap();
        let staged = temp.path().join(name);
        fs::write(&staged, "").unwrap();
        let model = temp.path().join("model.smithy");
        fs::write(&model, "$version: \"2\"\nnamespace example\nstring Value\n").unwrap();
        assert_eq!(discover_children(temp.path()).unwrap(), [model]);

        let mut inputs = Inputs::default();
        inputs.discover(&staged, None, true).unwrap();
        assert_eq!(
            inputs.warnings,
            [format!(
                "Omitting unsupported model file: {}",
                staged.display()
            )]
        );
    }

    #[test_case(".rusty-smithy-edit-example.smithy"; "prefixed model file")]
    #[test_case(".rusty-smithy-edit-example/model.smithy"; "prefixed directory")]
    #[test_case(".rusty-smithy-edit-AbCdEf0123456789/model.smithy"; "stage-shaped directory")]
    fn discovers_models_under_edit_prefixed_paths(relative: &str) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let model = "$version: \"2\"\nnamespace example\nstring Value\n";
        fs::write(path, model).unwrap();

        let mut inputs = Inputs::default();
        inputs.discover(temp.path(), None, true).unwrap();
        assert_eq!(
            inputs.sources.get(Path::new(relative)).map(Vec::as_slice),
            Some(model.as_bytes())
        );
    }

    #[test]
    fn limits_inflated_bytes() {
        let mut jar = ZipArchive::new(archive(&[(JAR_MANIFEST, "a.smithy")])).unwrap();
        assert!(
            read_entry(&mut jar, JAR_MANIFEST, 7)
                .unwrap_err()
                .contains("exceeds")
        );
    }

    #[test_case("a.smithy", "a.smithy"; "same output")]
    #[test_case("a.smithy", "a.smithy/b.smithy"; "existing file as directory")]
    #[test_case("a.smithy/b.smithy", "a.smithy"; "existing directory as file")]
    fn rejects_conflicting_sources(first: &str, second: &str) {
        let mut inputs = Inputs::default();
        let mut add = |path: &str| {
            inputs.add_model(
                path.into(),
                "namespace example\n".into(),
                Path::new(path),
                true,
            )
        };
        add(first).unwrap();
        assert!(add(second).unwrap_err().contains("Source file conflict"));
    }

    #[test_case("../a.smithy"; "parent")]
    #[test_case("/a.smithy"; "absolute")]
    #[test_case("a//b.json"; "empty segment")]
    #[test_case("a/./b.json"; "dot segment")]
    #[test_case("a\\b.smithy"; "backslash")]
    #[test_case("a%20b.smithy"; "url escape")]
    #[test_case("a.smithy # comment"; "inline comment")]
    fn rejects_illegal_resource(line: &str) {
        assert!(
            check_resource(line)
                .unwrap_err()
                .contains("Illegal Smithy model manifest syntax")
        );
    }
}
