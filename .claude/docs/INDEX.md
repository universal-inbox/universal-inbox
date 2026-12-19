# Documentation Index

Every live agent doc, with its size (~tokens, measured as characters / 4). Load only what the task
needs. `just check-docs` checks the links in every doc below, and the backticked paths and `just`
recipes in the top-level `.claude/*.md` docs.

## Session start (read every session)

| Doc | Covers | ~Tokens |
|-----|--------|---------|
| [COMMON_MISTAKES](../COMMON_MISTAKES.md) | The six failures that recur on this stack | ~1000 |
| [QUICK_START](../QUICK_START.md) | Build/test/DB/service commands, required env | ~1900 |
| [ARCHITECTURE_MAP](../ARCHITECTURE_MAP.md) | Directory map, "where to find X" | ~800 |

## Task-specific learnings

| Doc | Load when | ~Tokens |
|-----|-----------|---------|
| [api-design](learnings/api-design.md) | Routes, error mapping, service wiring | ~1300 |
| [database-patterns](learnings/database-patterns.md) | Migrations, repositories, queries, transactions | ~1100 |
| [frontend-dioxus](learnings/frontend-dioxus.md) | UI components, styling, pages | ~1600 |
| [integrations](learnings/integrations.md) | Adding or changing a third-party source | ~1500 |
| [testing-patterns](learnings/testing-patterns.md) | Writing or fixing tests | ~2100 |
| [observability](learnings/observability.md) | Span levels, attribute names, `error.type` | ~600 |
| [common-pitfalls](learnings/common-pitfalls.md) | A build/test/runtime surprise | ~1300 |

## Reference and maintenance

| Doc | Covers | ~Tokens |
|-----|--------|---------|
| [QUICK_REFERENCE](QUICK_REFERENCE.md) | Fast lookups, code patterns, code style | ~800 |
| [LEARNINGS_INDEX](../LEARNINGS_INDEX.md) | Learnings by task type | ~400 |
| [DOCUMENTATION_MAINTENANCE](../DOCUMENTATION_MAINTENANCE.md) | When to update, add or archive a doc | ~900 |

## Historical (read only when asked)

`.claude/completions/`, `.claude/sessions/` and `.claude/docs/archive/` record past work. They are
not current guidance and `just check-docs` skips them.
