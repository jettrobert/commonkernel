# Documentation workflow

Every delivered capability or changed behavior should be described: what it
does, how to use it, relevant decisions, limits and verification. Documentation
and tests accompany implementation in the same pull request.

The documentation source lives in the [Common Kernel repository](https://github.com/jettrobert/commonkernel/tree/main/docs).
To suggest a correction or add an explanation, edit the relevant Markdown page
and open a pull request. Accepted changes appear on this site.

## Understanding is part of the contribution

A contribution should make the change understandable to its reviewer. Lead with
the problem, follow one concrete example through the changed behavior, explain
the important choices, and link the relevant code and evidence. Introduce
unfamiliar terms where they are needed.

Discuss a new Gila capability before implementing it, and revisit the discussion
when its design changes. Keep each increment small enough to follow. Reviewers
should be able to understand the proposal without access to private conversations
or agent traces. Passing tests establish technical evidence; they do not replace
a clear explanation or maintainer review.

## Code and documentation changes

1. Update the relevant guide and examples with the implementation.
2. Add a `docs/changes/<change>.json` record naming the behavior, changed files,
   documentation and verification. If a fix restores already documented behavior,
   explain that with `existing_docs_reason`.
3. Run the documentation checks and the repository's normal implementation checks.
4. Open a PR explaining the problem, resulting behavior and evidence. Review
   assesses whether the documentation matches the actual change.
5. A maintainer reviews and merges the contribution. Approved documentation
   changes are then published on this site.

A change record has this shape; replace the illustrative file paths with the
actual changed files and documentation:

```json
{
  "behavior": "Describe the resulting behavior",
  "files": ["src/example.rs"],
  "docs": ["docs/example.md"],
  "verification": "Describe the checks and their outcomes"
}
```

Run from the repository root:

```sh
python3 scripts/check-docs.py
python3 -m unittest discover -s tests/docs -p 'test_*.py'
python3 scripts/check-docs.py --base <base-commit>
```

The base comparison checks committed changes against `HEAD`. CI passes the PR's
base revision. The configured implementation paths include Rust, agent, browser,
program and runtime-configuration files. Extend them when adding a new surface.

The checker verifies local file links, navigation, exact marked fixture examples,
and documentation change records. A marked example uses a repository-relative
`<!-- fixture: path/to/example.gila -->` followed by a `gila` code fence. Fixture
execution belongs to the relevant implementation tests.

It also flags some recognizable private material in public pages. These are
limited mechanical checks: they do not prove prose accuracy, semantic coverage
or absence of secrets, and they do not check remote URLs or heading fragments.
The review must assess content, examples and evidence. A changed Markdown file
alone is not evidence that a feature is documented.

## Build in public from private development

Public development reports can describe outputs from private agent work:
experiments, patches, evaluation summaries, mistakes, design decisions and next
steps. A report should distinguish proposed, implemented, verified and published
states. Label private evidence as reported when readers cannot reproduce it.

Prepare a selected, readable report instead of exporting the private repository
or raw transcripts. Exclude credentials, client information, access-bearing links
and raw operational recordings. Include failures and uncertainties that help
readers understand the work. Each report goes through the same public PR review.
