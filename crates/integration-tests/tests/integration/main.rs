//! Cross-crate tests for Smithy parsing and assembly.

use rusty_smithy_build_executable as _;

mod assembly;
mod bindings;
mod build_config;
mod controls;
mod diagnostics;
mod entities;
mod enums;
mod graph;
mod headers;
mod http_method;
mod http_response;
mod indexes;
mod inline;
mod lexical;
mod metadata;
mod nodes;
mod operations;
mod prelude;
mod reconcile;
mod resolution;
mod selectors;
mod shapes;
mod smithplates;
mod snapshots;
mod traits;
mod versions;
