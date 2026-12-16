//! Local Rust code search and duplicate review.

mod extract;
mod repository;
mod symbol;

use std::collections::HashSet;
use std::io;
use std::num::NonZeroUsize;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use symbol::Entry;

#[derive(Parser)]
#[command(bin_name = "cargo xtask")]
enum Task {
    /// Search local Rust code for reusable behavior.
    SemanticSearch(Search),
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
    /// Minimum cosine similarity, inclusive (-1 to 1).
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
    /// Find neighbors of one function or method by bare or qualified name.
    Similar {
        #[arg(long)]
        symbol: String,
    },
    /// Review duplicate candidates across functions, optionally scoped to changes.
    Duplicate {
        /// Compare from the merge base with this revision. Omit for a full scan.
        #[arg(long)]
        base: Option<String>,
        /// Restrict the sources to one symbol, intersecting with --base.
        #[arg(long)]
        symbol: Option<String>,
    },
    /// Find functions matching a natural-language description or snippet.
    Find { query: String },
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

fn main() -> Result<()> {
    let Task::SemanticSearch(options) = Task::parse();
    let (base, query, symbol) = match &options.mode {
        Mode::Similar { symbol } => (None, None, Some(symbol.as_str())),
        Mode::Duplicate { base, symbol } => (base.as_deref(), None, symbol.as_deref()),
        Mode::Find { query } => {
            ensure!(!query.trim().is_empty(), "provide a non-empty search query");
            (None, Some(query.as_str()), None)
        }
    };
    let mut entries = repository::collect_functions(base)?;
    entries.retain(|entry| !options.exclude_tests || !entry.is_test);
    if let Some(module) = options.module {
        entries.retain(|entry| entry.is_in_module(&module));
    }
    let queries = if query.is_some() {
        vec![entries.len()]
    } else if let Some(name) = symbol {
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
        .chain(query)
        .collect();
    let mut results = Vec::new();
    if !queries.is_empty() && inputs.len() > 1 {
        let vectors = embed_locally(&inputs)?;
        for (source, candidate, score) in rank_neighbors(
            &vectors,
            entries.len(),
            &queries,
            options.limit.get(),
            options.threshold.unwrap_or(-1.0),
        ) {
            results.push(Match {
                source: entries.get(source),
                candidate: &entries[candidate],
                score,
            });
        }
    }
    results.sort_by(|a, b| b.score.total_cmp(&a.score));
    match options.format {
        Format::Json => serde_json::to_writer(io::stdout().lock(), &results)?,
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

fn rank_neighbors(
    vectors: &[Vec<f32>],
    candidate_count: usize,
    queries: &[usize],
    limit: usize,
    threshold: f32,
) -> Vec<(usize, usize, f32)> {
    let mut seen = HashSet::new();
    let mut results = Vec::new();
    for &query in queries {
        let mut scores: Vec<_> = vectors[..candidate_count]
            .iter()
            .enumerate()
            .filter(|&(index, _)| index != query)
            .map(|(index, vector)| (index, cosine_similarity(vector, &vectors[query])))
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
    use super::{embed_locally, parse_module, parse_threshold, rank_neighbors};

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
