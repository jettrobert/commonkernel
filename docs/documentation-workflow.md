# Documentation workflow

Every delivered capability or changed behavior should be described: what it
does, how to use it, relevant decisions, limits and verification. Documentation
and tests accompany implementation in the same pull request.

GitBook is the selected publishing interface for these Markdown files. This
repository remains the versioned documentation source. A site is only considered
connected after Git Sync has imported the selected revision and its pages have
been checked in the published site.

## Understanding is part of the contribution

For Glia development, Robert must understand what is being built. Explain each
new capability and a concrete example before implementation, and discuss material
design choices as they arise. The PR is the central, lasting explanation: lead
with the problem, walk through one execution, explain the tradeoffs and link the
relevant code and evidence. Define unfamiliar terms as they become necessary.

Keep the change small enough to follow. Do not make the reviewer reconstruct its
purpose from a diff or private agent conversation. State the actual decision
requested. When an explanation is unclear, improve it; this is not a quiz for the
reviewer. Test results, independent technical review and Robert's understanding
are separate review states. Only Robert can confirm his understanding. Material
design revisions reopen that discussion. These are this development project's
chosen contribution rules, not compulsory language semantics for every Glia user.

## Code and documentation changes

1. Update the relevant guide and examples with the implementation.
2. Add a `docs/changes/<change>.json` record naming the behavior, changed files,
   documentation and verification. If a fix restores already documented behavior,
   explain that with `existing_docs_reason`.
3. Run the documentation checks and the repository's normal implementation checks.
4. Open a PR explaining the problem, resulting behavior and evidence. Review
   assesses whether the documentation matches the actual change.
5. A maintainer reviews and merges; GitBook syncs the approved branch. Verify
   the published revision separately from the Git merge.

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
`<!-- fixture: path/to/example.glia -->` followed by a `glia` code fence. Fixture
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

## Connect GitBook

For a new GitBook site:

1. Sign in to GitBook and create or select the Common Kernel documentation space.
2. Connect the GitBook GitHub app to **only `jettrobert/commonkernel`**.
3. Select this repository and the `main` branch after the setup PR is merged.
4. Leave the project directory at the repository root. Site-wide sync reads
   `gitbook-docs.yaml`: one default Documentation space mapped to the repository
   root. Its stable key preserves the space identity; do not rename it to change
   a display label. The root `.gitbook.yaml` selects `docs/`, `README.md` and
   `SUMMARY.md`. Recheck the site file in GitBook before starting sync.
   Space-level sync uses `.gitbook.yaml` directly.
5. Choose **GitHub → GitBook** for the initial import into the new, empty space.
   Inspect existing content before using this direction on an existing space.
6. Enable PR previews if the GitHub app permissions permit them. Check the home
   page, runtime guide, Glia page and development report after sync.
7. Publish the site and record its actual URL and synced revision. Until then,
   do not describe the configuration files as a live documentation site.

Git Sync is bidirectional. During initial rollout, author changes through GitHub
PRs; GitBook edits can otherwise commit back to the selected branch. Making this
review requirement mechanically mandatory requires repository branch protection;
the workflow file alone does not configure it. No paid plan or custom domain is
required by these configuration files.

[GitHub sync setup](https://gitbook.com/docs/docs-as-code/git-sync/enabling-github-sync),
[content configuration](https://gitbook.com/docs/docs-as-code/git-sync/content-configuration),
[PR previews](https://gitbook.com/docs/docs-as-code/git-sync/github-pull-request-preview).
