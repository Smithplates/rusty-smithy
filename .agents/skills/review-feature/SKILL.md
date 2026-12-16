---
name: review-feature
description: Run an independent review and fix loop for a rusty-smithy GitHub pull request before merge.
---

1. Record the issue, worktree, base and head with
   `gh pr view NUMBER --json baseRefOid,headRefOid,body`. Check the local SHA.
2. Delegate a read-only review to a fresh agent. Verify the remote head before
   and after. Inspect every commit and the entire base-to-head diff. Check
   correctness, safety, spec evidence, test boundaries and CI. Look for code
   to delete: repeated logic, needless layers, redundant cases and fixtures
   larger than the behavior they prove.
3. Report actionable findings together on the reviewed commit with evidence.
   For fixes, use a separate agent to verify claims, simplify and run checks.
   Push to the existing branch, reply with evidence, and restart the full
   review with a fresh reviewer. Stop on blockers or stale reviews.
4. Record the clean head and verify `gh pr checks NUMBER` for that revision.
   Merge only when authorized, using `--match-head-commit` with that SHA.
   Confirm the merge and issue state. Remove only clean, finished worktrees.
