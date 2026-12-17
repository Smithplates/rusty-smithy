---
name: review-feature
description: Run an independent review and fix loop for a rusty-smithy Forgejo pull request before merge.
---

1. Read `fj pr -H git.jacoby6000.com -R origin view NUMBER`. Record the issue,
   worktree, base and head. Verify both SHAs with `git ls-remote origin`.
2. Delegate a read-only review to a fresh agent. Verify the remote head before
   and after. Inspect every commit and the entire base-to-head diff. Check
   correctness, safety, spec evidence, test boundaries and CI. Run the
   duplicate search below on every pass. Flag needless layers, redundant
   cases and fixtures larger than the behavior they prove. Check that each
   new parameterized example appears separately in `cargo test -- --list`.
3. Report actionable findings together on the reviewed commit with evidence.
   For fixes, use a separate agent to verify claims, simplify and run checks.
   Push to the existing branch, reply with evidence, and restart the full
   review with a fresh reviewer. Stop on blockers or stale reviews.
4. Verify the Forgejo Actions checks for the exact reviewed head and base.
   Merge only when authorized, passing that SHA as `head_commit_id` to the
   Forgejo pull request merge API.
   Confirm the merge and issue state. Remove only clean, finished worktrees.

## Duplicate search

1. Describe each changed behavior without its new name. Search the entire
   repository at the reviewed head, including unchanged crates, tests, scripts
   and skills. Try domain synonyms, types, call patterns, distinctive operations
   and diagnostic text. Trace callers to find features already provided by
   composing existing functions. For Rust changes run both checks with
   `RANGE="$(git merge-base <base-SHA> <head-SHA>)..<head-SHA>"` (replace
   placeholders with verified SHAs):
   - `cargo xtask code-search duplicates --delta "$RANGE" --format json`
   - `cargo xtask code-search semantic-similarity --delta "$RANGE" --format json`

   Inspect the strongest matches. If inference is unavailable, record that
   and continue with structural and manual searches.
   Check each `ignore-matches.txt` change against the unfiltered results.
   Verify the PR explains why the named symbol should be exempt.
2. Compare inputs, outputs, errors, spans and side effects. Check callers and
   tests; try the same boundary cases against both paths when practical.
   Similarity scores and matching examples alone cannot prove equivalence.
3. Record searches and candidate dispositions in the review summary, even on
   clean passes. For a finding, cite both locations, show the shared behavior
   and propose a simpler reuse path that preserves visibility, crate dependency
   direction and distinct invariants.

Example: `git grep -nEi 'identifier|ascii_alphanumeric' HEAD` finds
`is_valid_identifier`. Reuse it to validate a complete name. It cannot replace
a scanner that must consume `Foo` from `Foo.bar` and leave the dot untouched.
