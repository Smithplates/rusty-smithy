//! Local Rust code search and duplicate review.

mod extract;
mod repository;
mod structure;
mod symbol;

use std::collections::HashSet;
use std::io;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use symbol::Entry;

#[derive(Parser)]
#[command(bin_name = "cargo xtask")]
enum Task {
    /// Search local Rust code for reusable behavior.
    CodeSearch(Search),
}

#[derive(Args)]
struct Search {
    #[command(subcommand)]
    mode: Mode,
    /// Restrict both sides to this module and its descendants.
    #[arg(long, global = true, value_name = "CRATE::MODULE", value_parser = parse_module)]
    module: Option<String>,
    /// Skip test functions, test modules and integration tests.
    #[arg(long, global = true)]
    exclude_tests: bool,
    /// Inclusive minimum score. Defaults: duplicates 0.8, semantic modes -1.
    #[arg(long, global = true, allow_negative_numbers = true, value_parser = parse_threshold)]
    threshold: Option<f32>,
    /// Maximum neighbors per query or changed function.
    #[arg(long, global = true, default_value = "5")]
    limit: NonZeroUsize,
    #[arg(long, global = true, value_enum, default_value = "text")]
    format: Format,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
}

#[derive(Subcommand)]
enum Mode {
    /// Rank functions by local code embedding similarity.
    SemanticSimilarity(Comparison),
    /// Find normalized structural clones without an embedding model.
    Duplicates {
        #[command(flatten)]
        scope: Comparison,
        /// Skip fully qualified symbols listed one per line, on either side.
        #[arg(long, value_name = "FILE")]
        ignore_matches: Option<PathBuf>,
        /// Exit with status 3 after printing any remaining matches.
        #[arg(long)]
        fail_on_match: bool,
    },
    /// Find functions matching a natural-language description or snippet.
    Find { query: String },
}

#[derive(Args, Default)]
struct Comparison {
    /// Compare working-tree changes since the merge base with this revision.
    #[arg(long, conflicts_with = "delta")]
    base: Option<String>,
    /// Search the right snapshot for functions added or changed since the left.
    #[arg(long, value_name = "FROM..TO", value_parser = parse_delta)]
    delta: Option<(String, String)>,
    /// Select a bare or qualified source symbol within the requested changes.
    #[arg(long)]
    symbol: Option<String>,
}

fn parse_delta(value: &str) -> Result<(String, String)> {
    let (left, right) = value.split_once("..").context("expected FROM..TO")?;
    for endpoint in [left, right] {
        ensure!(
            !endpoint.trim().is_empty()
                && !endpoint.starts_with(['.', '-'])
                && !endpoint.contains(".."),
            "expected two explicit revisions separated by .."
        );
    }
    Ok((left.to_owned(), right.to_owned()))
}

fn parse_threshold(value: &str) -> Result<f32> {
    let score: f32 = value.parse()?;
    ensure!(
        (-1.0..=1.0).contains(&score),
        "expected a score between -1 and 1"
    );
    Ok(score)
}

fn parse_module(value: &str) -> Result<String> {
    ensure!(
        value.split("::").all(|part| !part.is_empty()
            && !part.contains(':')
            && !part.contains(char::is_whitespace)),
        "expected a module path"
    );
    Ok(value.replace('-', "_"))
}

#[derive(Serialize)]
struct Match<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'a Entry>,
    candidate: &'a Entry,
    score: f32,
}

fn main() -> Result<ExitCode> {
    let Task::CodeSearch(options) = Task::parse();
    let is_structural = matches!(options.mode, Mode::Duplicates { .. });
    let mut ignored = String::new();
    let mut fail_on_match = false;
    let (scope, query) = match options.mode {
        Mode::SemanticSimilarity(scope) => (scope, None),
        Mode::Duplicates {
            scope,
            ignore_matches,
            fail_on_match: fail,
        } => {
            fail_on_match = fail;
            if let Some(path) = ignore_matches {
                ignored = std::fs::read_to_string(&path)
                    .with_context(|| format!("reading ignore file {}", path.display()))?;
            }
            (scope, None)
        }
        Mode::Find { query } => {
            ensure!(!query.trim().is_empty(), "provide a non-empty search query");
            (Comparison::default(), Some(query))
        }
    };
    let threshold = options
        .threshold
        .unwrap_or(if is_structural { 0.8 } else { -1.0 });
    ensure!(
        !is_structural || threshold >= 0.0,
        "duplicates requires a threshold between 0 and 1"
    );
    let mut entries = repository::collect_functions(scope.base.as_deref(), scope.delta.as_ref())?;
    symbol::exclude_ignored(&mut entries, &ignored)?;
    entries.retain(|entry| !options.exclude_tests || !entry.is_test);
    if let Some(module) = options.module {
        entries.retain(|entry| entry.is_in_module(&module));
    }
    let queries = if query.is_some() {
        vec![entries.len()]
    } else if let Some(name) = scope.symbol.as_deref() {
        let index = symbol::resolve_symbol(&entries, name)?;
        entries[index]
            .changed
            .then_some(index)
            .into_iter()
            .collect()
    } else {
        entries
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| entry.changed.then_some(i))
            .collect()
    };
    let inputs: Vec<_> = entries
        .iter()
        .map(|entry| entry.code.as_str())
        .chain(query.as_deref())
        .collect();
    let mut results = Vec::new();
    if !queries.is_empty() && inputs.len() > 1 {
        let limit = options.limit.get();
        let pairs = if is_structural {
            let fingerprints = entries
                .iter()
                .map(|entry| {
                    structure::Fingerprint::from_source(&entry.code)
                        .with_context(|| format!("fingerprinting {entry}"))
                })
                .collect::<Result<Vec<_>>>()?;
            rank_neighbors(entries.len(), &queries, limit, threshold, |a, b| {
                fingerprints[a].similarity(&fingerprints[b])
            })
        } else {
            let vectors = embed_locally(&inputs)?;
            rank_semantic_neighbors(&vectors, entries.len(), &queries, limit, threshold)
        };
        for (source, candidate, score) in pairs {
            results.push(Match {
                source: entries.get(source),
                candidate: &entries[candidate],
                score,
            });
        }
    }
    results.sort_by(|a, b| b.score.total_cmp(&a.score));
    print_results(options.format, &results)?;
    if fail_on_match && !results.is_empty() {
        eprintln!(
            "Structural matches found. Reuse existing code or review intentional exceptions."
        );
        return Ok(ExitCode::from(3));
    }
    Ok(ExitCode::SUCCESS)
}

fn print_results(format: Format, results: &[Match<'_>]) -> Result<()> {
    match format {
        Format::Json => serde_json::to_writer(io::stdout().lock(), results)?,
        Format::Text => {
            if results.is_empty() {
                println!("No candidates.");
            }
            for result in results {
                print!("{:.4}  ", result.score);
                if let Some(source) = result.source {
                    print!("{source} -> ");
                }
                println!("{}", result.candidate);
            }
        }
    }
    Ok(())
}

fn embed_locally(inputs: &[&str]) -> Result<Vec<Vec<f32>>> {
    let mut child = Command::new("uv")
        .args([
            "run",
            "--script",
            concat!(env!("CARGO_MANIFEST_DIR"), "/embed.py"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("install uv to run local code embeddings")?;
    let written = serde_json::to_writer(child.stdin.take().context("missing stdin")?, inputs);
    let output = child.wait_with_output()?;
    ensure!(
        output.status.success(),
        "local embedding failed: {}",
        output.status
    );
    written?;
    let vectors: Vec<Vec<f32>> = serde_json::from_slice(&output.stdout)?;
    ensure!(
        vectors.len() == inputs.len() && vectors.iter().all(|v| v.len() == 768),
        "unexpected Jina embedding dimensions"
    );
    Ok(vectors)
}

// Correct for rounding in the Jina vectors' normalization.
#[expect(
    clippy::cast_possible_truncation,
    reason = "scores are bounded to [-1, 1]"
)]
fn cosine_similarity(left: &[f32], right: &[f32]) -> f32 {
    let (mut dot, mut left_squared, mut right_squared) = (0.0, 0.0, 0.0);
    for (&left, &right) in left.iter().zip(right) {
        let (left, right) = (f64::from(left), f64::from(right));
        dot += left * right;
        left_squared += left * left;
        right_squared += right * right;
    }
    let norm_product = (left_squared * right_squared).sqrt();
    if norm_product > 0.0 {
        (dot / norm_product).clamp(-1.0, 1.0) as f32
    } else {
        0.0
    }
}

fn rank_semantic_neighbors(
    vectors: &[Vec<f32>],
    candidate_count: usize,
    queries: &[usize],
    limit: usize,
    threshold: f32,
) -> Vec<(usize, usize, f32)> {
    rank_neighbors(candidate_count, queries, limit, threshold, |a, b| {
        cosine_similarity(&vectors[a], &vectors[b])
    })
}

fn rank_neighbors(
    candidate_count: usize,
    queries: &[usize],
    limit: usize,
    threshold: f32,
    similarity: impl Fn(usize, usize) -> f32,
) -> Vec<(usize, usize, f32)> {
    let mut seen = HashSet::new();
    let mut results = Vec::new();
    for &query in queries {
        let mut scores: Vec<_> = (0..candidate_count)
            .filter(|&index| index != query)
            .map(|index| (index, similarity(query, index)))
            .filter(|&(_, score)| score >= threshold)
            .collect();
        scores.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (index, score) in scores.into_iter().take(limit) {
            if seen.insert((query.min(index), query.max(index))) {
                results.push((query, index, score));
            }
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::{
        Task, embed_locally, parse_module, parse_threshold,
        rank_semantic_neighbors as rank_neighbors,
    };
    use clap::Parser;

    #[test]
    fn comparisons_accept_only_explicit_two_endpoint_deltas() {
        for mode in ["semantic-similarity", "duplicates"] {
            let args = ["xtask", "code-search", mode, "--delta"];
            for delta in ["main..HEAD", "v0.1.0..topic/next"] {
                assert!(Task::try_parse_from(args.into_iter().chain([delta])).is_ok());
            }
            for delta in ["main", "main..", "..HEAD", "main...HEAD", "a..b..c"] {
                assert!(Task::try_parse_from(args.into_iter().chain([delta])).is_err());
            }
            assert!(
                Task::try_parse_from(args.into_iter().chain(["a..b", "--base", "HEAD"])).is_err()
            );
        }
    }

    #[test]
    fn validates_module_paths() {
        for value in [
            "",
            "::xtask",
            "xtask::",
            "xtask::::extract",
            "xtask:::extract",
            "xtask:extract",
            " xtask::extract",
            "xtask::extract ",
            "xtask::ex tract",
            "xtask::\textract",
        ] {
            assert!(parse_module(value).is_err(), "{value:?}");
        }
        for (value, expected) in [
            ("xtask", "xtask"),
            ("xtask::missing", "xtask::missing"),
            ("rusty-smithy::parser", "rusty_smithy::parser"),
        ] {
            assert_eq!(parse_module(value).unwrap(), expected);
        }
    }

    #[test]
    fn ranks_non_axis_aligned_cosine_endpoints() {
        let component = 0.577_350_26;
        for (candidate, threshold, expected) in [
            ([component; 3], 1.0, Some(1.0)),
            ([-component; 3], -1.0, Some(-1.0)),
            ([-component; 3], -0.999_999_94, None),
            ([component, component, component + 0.001], 1.0, None),
            ([0.0; 3], 0.0, Some(0.0)),
        ] {
            let vectors = [vec![component; 3], candidate.to_vec()];
            assert_eq!(
                rank_neighbors(&vectors, 2, &[0], 1, threshold),
                expected.map(|score| (0, 1, score)).as_slice(),
                "{candidate:?}, threshold {threshold}"
            );
        }
    }

    #[test]
    fn thresholds_are_inclusive_finite_cosine_scores() {
        for value in ["NaN", "inf", "1.1", "-1.1"] {
            assert!(parse_threshold(value).is_err(), "{value}");
        }
        let vectors = [vec![1.], vec![-1.]];
        for (value, count) in [("-1", 1), ("0", 0), ("1", 0)] {
            assert_eq!(
                rank_neighbors(&vectors, 2, &[0], 1, parse_threshold(value).unwrap()).len(),
                count
            );
        }
    }

    #[test]
    #[ignore = "requires uv and downloads the pinned code model on first use"]
    fn retrieves_duplicate_checks_ahead_of_unrelated_code() {
        let vectors = embed_locally(&[
            "fn has_duplicates(xs: &[u8]) -> bool { let mut seen = HashSet::new(); xs.iter().any(|x| !seen.insert(x)) }",
            "fn format_path(path: &Path) -> String { path.display().to_string() }",
            "fn contains_repeated_entries(items: &[u8]) -> bool { items.iter().collect::<HashSet<_>>().len() != items.len() }",
            "detect duplicate values in a slice",
        ]).unwrap();
        for query in [2, 3] {
            assert_eq!(rank_neighbors(&vectors, 2, &[query], 1, -1.)[0].1, 0);
        }
    }

    #[test]
    fn ranks_neighbors_without_self_or_mirrored_pairs() {
        let vectors = [vec![1., 0.], vec![0., 1.], vec![1., 0.]];
        for (queries, count, expected) in [
            (vec![0, 2], 3, vec![(0, 2, 1.)]),
            (vec![1], 3, vec![(1, 0, 0.)]),
            (vec![2], 2, vec![(2, 0, 1.)]),
        ] {
            assert_eq!(rank_neighbors(&vectors, count, &queries, 1, -1.), expected);
        }
    }
}
