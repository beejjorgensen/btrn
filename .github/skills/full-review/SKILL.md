---
name: full-review
description: Complete engineering review of code, tests, and docs. Use when the user asks for a "complete review", "full review", or "code review" of a repo, directory, or branch. Reports findings only; does not edit files unless asked.
---

# Full Review

Review the target the user names (default: the whole repo, or the current
branch's diff against main if there is one). Report findings. Do NOT modify
files unless the user asks afterward.

## The prime directive: good enough is good enough

The goal is a codebase that is easier to work in, not a different codebase.
Before reporting anything, apply this test:

> Would a competent teammate be materially slowed down, misled, or bitten by
> this? If not, it is not a finding.

- Working, readable, tested code is left alone, even if you'd have written it
  differently. Style preference is not a finding.
- Do not suggest abstractions for code that appears once or twice. Duplication
  becomes a finding at roughly three copies, or when the copies have already
  diverged by accident.
- Do not suggest renames unless the current name is misleading or wrong, not
  merely imperfect.
- Do not propose refactors whose cost exceeds the pain they remove.
- Prefer a short list of findings that matter over an exhaustive list.
  Fewer than 10 per section is normal. Zero is a valid result.
- Every finding needs evidence (file:line) and a concrete consequence.
  If you can't state the consequence, drop it.

End the report with a **"Reviewed and fine"** section listing notable areas you
examined and deliberately recommend leaving alone. This is as important as the
findings.

## Pass 1: Code

Look for things that actually cost people time or cause bugs:
- Mixed levels of abstraction within one function
- Functions or classes doing several unrelated jobs
- Duplicated logic that has drifted or will need to change in lockstep
- Misleading names (names that say something false) and unclear boundaries
- Error handling that swallows failures, or inconsistent error conventions
- Hidden coupling, global state, surprising side effects
- Dead code, unused parameters, stale TODOs referencing finished work
- Needless complexity: indirection or generality with exactly one use

## Pass 2: Tests (also a bug hunt)

Judge tests by whether they would catch a real regression.
- **Useless:** tests that assert nothing meaningful, mirror the implementation,
  only test mocks, or can't fail
- **Bad:** flaky or order-dependent, over-mocked, testing private details,
  vague names, several unrelated assertions per test
- **Missing:** untested branches, error paths, boundaries (empty, null, zero,
  max, unicode, concurrency), and public behavior with no test at all
- Run the test suite and note failures, skips, and suspicious slowness.

**Bug hunt:** while reading tests, treat every gap as a hypothesis. For each
untested branch or edge case in important code, ask "what would break here?"
Trace the code by hand. For a suspected bug, try to confirm it by writing a
throwaway failing test in a scratch location or by running a snippet. Report
confirmed bugs separately from suspected ones, with the reproduction. Don't
leave scratch files in the repo.

## Pass 3: Docs

Check README, docs/, docstrings, comments, and agent instruction files
(AGENTS.md, CLAUDE.md, .github/copilot-instructions.md). Instruction files
that contradict each other or the code are a finding.

- **Incorrect:** claims that contradict the code (verify commands, flags,
  paths, examples, and config names actually exist and work)
- **Redundant:** the same information in several places, comments that merely
  restate the code, sections that will inevitably drift
- **Missing:** only if a newcomer could not get started or would be misled

## Output format

1. **Summary**: 3-5 sentences on overall health and the top issues.
2. **Bugs** (confirmed, then suspected), most severe first
3. **Code findings**, **Test findings**, **Doc findings**. Each item:
   `[severity: high/med/low] file:line: problem, consequence, suggested fix`
4. **Reviewed and fine**: what to leave alone
5. **Suggested order of work**, only for the findings worth doing

Severity: high = bug or likely to cause one; med = real recurring friction;
low = minor, only fix if you're already in that file.
