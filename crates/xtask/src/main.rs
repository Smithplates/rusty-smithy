//! Local Rust code search and duplicate review.

mod extract;
mod repository;

use std::collections::HashSet;
use std::io;
use std::num::NonZeroUsize;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use repository::Entry;
use serde::Serialize;

#[derive(Parser)]
#[command(
    name = "cargo xtask",
    about = "Find Rust code to reuse in this Git working tree"
)]
struct Options {
    #[command(subcommand)]
    task: Task,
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
enum Task {
    /// Compare changed functions to all functions. Scores are advisory.
    Duplicates {
        /// Compare from the merge base with this revision. Omit for a full scan.
        #[arg(long)]
        base: Option<String>,
    },
    /// Find functions matching a natural-language description or snippet.
    FindExisting { query: String },
}

#[derive(Serialize)]
struct Match<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'a Entry>,
    candidate: &'a Entry,
    score: f32,
}

fn main() -> Result<()> {
    let options = Options::parse();
    let (base, query) = match &options.task {
        Task::Duplicates { base } => (base.as_deref(), None),
        Task::FindExisting { query } => {
            ensure!(!query.trim().is_empty(), "provide a non-empty search query");
            (None, Some(query.as_str()))
        }
    };
    let entries = repository::collect_functions(base)?;
    let queries = if query.is_some() {
        vec![entries.len()]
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
        for (source, candidate, score) in
            rank_neighbors(&vectors, entries.len(), &queries, options.limit.get())
        {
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

// Jina vectors are normalized, so the dot product is cosine similarity.
fn rank_neighbors(
    vectors: &[Vec<f32>],
    candidate_count: usize,
    queries: &[usize],
    limit: usize,
) -> Vec<(usize, usize, f32)> {
    let mut seen = HashSet::new();
    let mut results = Vec::new();
    for &query in queries {
        let mut scores: Vec<_> = vectors[..candidate_count]
            .iter()
            .enumerate()
            .filter(|&(index, _)| index != query)
            .map(|(index, vector)| {
                let score: f32 = vector.iter().zip(&vectors[query]).map(|(a, b)| a * b).sum();
                (index, score.clamp(-1.0, 1.0))
            })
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
    use super::{embed_locally, rank_neighbors};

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
            assert_eq!(rank_neighbors(&vectors, 2, &[query], 1)[0].1, 0);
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
            assert_eq!(rank_neighbors(&vectors, count, &queries, 1), expected);
        }
    }
}
