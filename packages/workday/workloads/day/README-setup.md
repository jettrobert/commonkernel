# Workday setup

This is an advanced example, not an automatically configured assistant. The public
package omits private working notes, schedules and credentials.

Install it with `commonkernel install packages/workday`. Review
`packages/workday/swarms/workday.json` and choose your model, budgets and tool grants.
Bind only the keys and service connections you intend to use. If you enable knowledge,
supply your own knowledge service and project documents. Save the configured template
with `commonkernel swarm add` and inspect `commonkernel run --help` before starting it.

Use synthetic data while learning the report format. Do not share a recording from a
real organization without reviewing its contents: recordings may include model prompts,
responses, files and tool outputs.
