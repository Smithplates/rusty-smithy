//! Search names derived from conventional workspace paths and inline modules.

use std::collections::HashSet;
use std::fmt;

use anyhow::{Result, bail};
use serde::Serialize;

use crate::extract::Function;

#[derive(Serialize)]
pub(super) struct Entry {
    path: String,
    line: usize,
    column: usize,
    module: String,
    symbol: String,
    #[serde(skip)]
    pub(super) is_test: bool,
    #[serde(skip)]
    pub(super) code: String,
    #[serde(skip)]
    pub(super) changed: bool,
}

impl Entry {
    pub(super) fn new(path: &str, function: Function, changed: bool) -> Self {
        let mut module = file_module(path);
        if !function.module.is_empty() {
            module.push_str("::");
            module.push_str(&function.module);
        }
        let name = function.name;
        let symbol = match function.owner {
            Some(owner) => format!("{module}::{owner}::{name}"),
            None => format!("{module}::{name}"),
        };
        Self {
            path: path.to_owned(),
            line: function.start.line,
            column: function.start.column + 1,
            symbol,
            is_test: function.is_test
                || path.starts_with("crates/integration-tests/")
                || module.split("::").any(|part| part == "tests"),
            module,
            code: function.code,
            changed,
        }
    }

    fn location(&self) -> String {
        format!("{}:{}:{}", self.path, self.line, self.column)
    }

    pub(super) fn is_in_module(&self, module: &str) -> bool {
        self.module == module
            || self
                .module
                .strip_prefix(module)
                .is_some_and(|rest| rest.starts_with("::"))
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.location(), self.symbol)
    }
}

fn file_module(path: &str) -> String {
    let stem = path.strip_suffix(".rs").unwrap_or(path);
    let parts: Vec<_> = stem.split('/').collect();
    let (root, rest) = match parts.as_slice() {
        ["crates", name, "src", rest @ ..] | ["crates", name, rest @ ..] => (*name, rest),
        ["src", rest @ ..] => ("crate", rest),
        _ => ("crate", parts.as_slice()),
    };
    let rest = match rest {
        ["lib" | "main"] => &[][..],
        [modules @ .., "mod"] => modules,
        _ => rest,
    };
    if rest.is_empty() {
        root.replace('-', "_")
    } else {
        format!("{root}::{}", rest.join("::")).replace('-', "_")
    }
}

pub(super) fn exclude_ignored(entries: &mut Vec<Entry>, contents: &str) -> Result<()> {
    let ignored: HashSet<_> = contents
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if ignored.is_empty() {
        return Ok(());
    }
    let mut matched = HashSet::new();
    for entry in &*entries {
        let name = entry.symbol.as_str();
        if ignored.contains(name) && !matched.insert(name) {
            bail!("ambiguous ignore match: {name}");
        }
    }
    entries.retain(|entry| !ignored.contains(entry.symbol.as_str()));
    Ok(())
}

pub(super) fn resolve_symbol(entries: &[Entry], name: &str) -> Result<usize> {
    if let Some(index) = entries.iter().position(|entry| entry.location() == name) {
        return Ok(index);
    }
    let name = name.replace('-', "_");
    let suffix = format!("::{name}");
    let exact = entries.iter().any(|entry| entry.symbol == name);
    let matches: Vec<_> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.symbol == name || (!exact && entry.symbol.ends_with(&suffix)))
        .collect();
    match matches.as_slice() {
        [] => bail!("no symbol named {name} in the selected scope"),
        [(index, _)] => Ok(*index),
        _ => {
            let locations = matches
                .iter()
                .map(|(_, entry)| entry.to_string())
                .collect::<Vec<_>>();
            bail!("ambiguous symbol {name}: {}", locations.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Entry, exclude_ignored, resolve_symbol};
    use crate::extract::extract_functions;

    fn methods_with_same_name() -> Vec<Entry> {
        extract_functions("impl A { fn get() {} } impl B { fn get() {} }")
            .unwrap()
            .into_iter()
            .map(|f| Entry::new("src/lib.rs", f, true))
            .collect()
    }

    #[test]
    fn ignores_only_exact_qualified_symbols() {
        for (contents, remaining) in [
            ("", 2),
            ("get\nA::get\ncrate::*", 2),
            ("  crate::A::get\r\n\ncrate::A::get\n", 1),
            ("crate::A::get\ncrate::B::get", 0),
        ] {
            let mut entries = methods_with_same_name();
            exclude_ignored(&mut entries, contents).unwrap();
            assert_eq!(entries.len(), remaining, "{contents:?}");
        }
    }

    #[test]
    fn distinguishes_module_boundaries_and_test_files() {
        for (path, module, test) in [
            ("crates/my-lib/src/lib.rs", "my_lib", false),
            ("crates/my-lib/src/parser/mod.rs", "my_lib::parser", false),
            ("crates/my-lib/tests/api.rs", "my_lib::tests::api", true),
            (
                "crates/integration-tests/src/lib.rs",
                "integration_tests",
                true,
            ),
        ] {
            let function = extract_functions("mod nested { fn check() {} }")
                .unwrap()
                .remove(0);
            let entry = Entry::new(path, function, true);
            assert!(entry.is_in_module(module), "{path}");
            assert!(!entry.is_in_module(&format!("{module}::nest")));
            assert_eq!(entry.is_test, test, "{path}");
        }
    }

    fn same_line_methods_with_same_symbol() -> Vec<Entry> {
        extract_functions("impl A { fn get() {} } impl Foo for A { fn get() {} }")
            .unwrap()
            .into_iter()
            .map(|f| Entry::new("crates/my-lib/src/lib.rs", f, true))
            .collect()
    }

    #[test]
    fn rejects_ambiguous_ignore_matches() {
        let mut entries = same_line_methods_with_same_symbol();
        let error = exclude_ignored(&mut entries, "my_lib::A::get").unwrap_err();
        assert_eq!(error.to_string(), "ambiguous ignore match: my_lib::A::get");
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn selects_same_line_methods_by_location() {
        let entries = same_line_methods_with_same_symbol();
        let error = resolve_symbol(&entries, "my_lib::A::get").unwrap_err();
        for (index, column) in [10, 41].into_iter().enumerate() {
            let location = format!("crates/my-lib/src/lib.rs:1:{column}");
            assert!(error.to_string().contains(&location));
            assert_eq!(resolve_symbol(&entries, &location).unwrap(), index);
        }
    }

    #[test]
    fn disambiguates_methods_by_owner() {
        let entries = methods_with_same_name();
        for (symbol, index) in [
            ("get", None),
            ("missing", None),
            ("A::get", Some(0)),
            ("crate::B::get", Some(1)),
        ] {
            assert_eq!(resolve_symbol(&entries, symbol).ok(), index, "{symbol}");
        }
    }
}
