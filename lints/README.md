# Lint rules and the exception policy

Agents write rule code; the maintainer owns exceptions, changes to existing rules and the gate
wiring. The maintainer is the person who owns this repository, never an agent.

## Project rules

Project rules are:

- every ast-grep rule in `lints/ast-grep/rules/`;
- every dylint lint `ui_lints::*` (from `lints/ui_lints/`, which rvao.20 creates);
- `clippy::disallowed_*` (configured in `clippy.toml`, which the first such rule creates).

HYG-02 already rejects the inline forms of the last two, so they are covered from day one.

They cannot be silenced in source (HYG-02, checked by `just check-sg`): no `// ast-grep-ignore`
comment, no `#[cfg_attr(dylint_lib = …)]`, no `expect` or `allow` of `clippy::disallowed_*` or
of a group that holds them (`clippy::all`, `clippy::style`, `clippy::restriction`).

Known gap: an attribute inside a `macro_rules!` body is a token tree that ast-grep does not
parse as an attribute, so HYG-02 does not see it there. Review catches it.

A generic clippy or rustc lint is silenced only with `#[expect(<lint>, reason = "…")]` (HYG-01),
and the reason says why.

## Where exceptions live

Exceptions to project rules live in two places only, each entry with a reason and a date:

- dylint: the path allowlists in `lints/ui_lints/dylint.toml` (from rvao.20);
- ast-grep: `ignores:` entries in the rule file (`lints/ast-grep/rules/*.yml`).

An `ignores:` entry that is part of the rule's own statement (a layer the rule does not apply
to) is rule code, not an exception.

## Switching a rule on

- dylint: one `-D ui_lints::<name>` line per lint in `lints/enabled.txt`, read by
  `just check-dylint` (rvao.20 adds that recipe; until then the file stays empty). Nothing else
  goes in that file.
- clippy and rustc: a `deny` entry in `[workspace.lints]` of the root `Cargo.toml`.
- ast-grep: a rule file is on as soon as it exists, with `severity: error`.

Removing a line from `lints/enabled.txt`, lowering a `[workspace.lints]` level or deleting a
rule file switches a rule off: that is loosening.

## Who changes what

| Change | Who | How |
|---|---|---|
| New ast-grep rule and its tests, new dylint lint and its UI tests, new `scripts/check-*` | agent | a PR that the maintainer reviews |
| Switch a rule on: append to `lints/enabled.txt`, add or raise a `[workspace.lints]` entry | agent | a PR that the maintainer reviews |
| Add an exception or allowlist entry | the maintainer | the agent files an exception request (below) |
| Change, loosen, delete or switch off an existing rule | the maintainer | the agent files an exception request with the diff |
| Edit the gate wiring (protected paths below) | the maintainer | the agent posts the diff in the Inbox |

A new rule fixes the existing violations instead of being shaped around them.

## Exception request

When a rule is wrong for the case at hand, the agent does not bend the code to dodge the rule
and does not loop on a failing gate. It stops and:

1. files a beads issue flagged for the maintainer, titled
   `exception request: <rule id> at <file:line>`, with the rule, the code, why the rule does not
   fit and the smallest exception that would do:
   `bd create --title "exception request: <rule id> at <file:line>" --labels human --description "…"`
   (`bd human list` lists them);
2. reports it in its handoff, and goes on with work that does not depend on it.

The maintainer grants the exception (and writes it) or refuses it.

## Protected paths

The gate wiring and the dylint allowlist: `lints/ui_lints/dylint.toml`, `lints/README.md`,
`sgconfig.yml`, `clippy.toml`, `deny.toml`, `.pre-commit-config.yaml`, `.claude/settings.json`,
`.claude/hooks/**`, `.github/**`.

Agents cannot edit these paths: `.claude/settings.json` denies `Edit` on them (which covers
Write, MultiEdit and NotebookEdit), and the Bash hook `.claude/hooks/bash-guard.py` refuses
commands that write to them (redirects, `sed -i`, `tee`, `mv`, `cp`, `rm`, `git checkout`,
`git restore`, `git apply` and the like) and `gh pr merge --admin`.

The `no-loosening` CI job (`.github/workflows/no-loosening.yml`, script
`.github/scripts/no-loosening.py`, tests `scripts/check-no-loosening`) compares a PR with the
merge base of its base branch. It runs on `pull_request_target`, so the workflow and the script
come from the default branch and a PR, stacked or not, cannot change them to pass; the PR is only
fetched as git objects and read, never checked out. It runs again when a PR changes base branch.
It fails a PR that:

1. changes a protected path;
2. removes a line from `lints/enabled.txt`, or adds one that is not `-D ui_lints::<name>`;
3. removes or lowers a `[workspace.lints]` entry, adds one below `deny`, removes a workspace
   member, or leaves a member (in-tree path dependencies included) whose `Cargo.toml` lacks
   `[lints] workspace = true`;
4. changes or deletes an existing file under `lints/ast-grep/`, `lints/ui_lints/` or
   `scripts/check-*` (added lines that only declare or register a dylint lint are allowed);
5. adds an `ignores:` entry to a rule file, or adds an ast-grep rule whose `severity` is not
   `error`;
6. changes or removes an existing `check*` recipe of a justfile, or changes the settings or
   variables of a justfile module (`set shell` changes how its checks run).

The maintainer merges past `no-loosening` as repo admin when the change is theirs or they approved it.

### How the maintainer changes a protected path

Deny rules apply in every Claude Code session and no local setting removes them, so the
maintainer edits protected paths in an editor or a shell outside an agent session (or removes the
deny rule from `.claude/settings.json` by hand first), opens the PR, and merges it past
`no-loosening` as repo admin.

### Residual risk

The lock covers the normal path, not a determined bypass: the Bash hook does not follow
`bash -c`, `eval`, `$(…)`, shell variables (`$PWD/clippy.toml`), interpreters, `patch`,
`unzip`, symlinks that alias a protected file, content staged in the index (`git update-index`,
`git hash-object -w`) and then restored, or branch-level rewrites (`git reset --hard <old>`,
`git stash pop`, `git merge`). MCP tools that write files are outside the deny rules, and an
agent with git credentials outside Claude Code can push a protected change.
Each of these still shows as a failing `no-loosening` check on the PR.

Rule 6 compares `check*` recipes and module settings and variables only: a check recipe that
calls a non-check recipe can be loosened through that recipe. Review catches it.

## Reviewing a rule PR

When an agent's PR adds or changes rule code, the maintainer checks that:

- the failing test cases are real examples of what the rule's statement forbids;
- the scope (`files:`, `ignores:`, path lists) is no narrower than the statement;
- the PR fixes the existing violations instead of shaping the rule around them.
