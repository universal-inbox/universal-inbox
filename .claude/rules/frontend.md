---
paths:
  - "web/**"
---

# Frontend: Dioxus 0.7 and Tailwind v4

The frontend is Dioxus 0.7 compiled to `wasm32-unknown-unknown`, pinned in `web/Cargo.toml`.
Module doc-comments in `web/src/components/ui/*.rs` carry each component's charter.

## Styling decision order (stop at the first that fits)

1. Tailwind v4 utilities backed by `@theme` tokens: `bg-ui-primary`, `text-ui-error`,
   `border-ui-border`, `rounded-ui-md`, `shadow-ui-sm`, `font-ui`, `bg-avatar-hue-7`,
   `text-brand-github`. Dark mode resolves through the `@custom-variant dark` rule and the
   `[data-theme="dark"]` token overrides, so don't duplicate values for dark. If a token is missing,
   add it to the `@theme inline` block at the top of `web/css/universal-inbox.css` instead of
   inlining a literal.
2. FlyonUI native components: `btn`, `badge`, `alert`, `modal`, `dropdown`, `toggle`, `tabs`,
   `accordion`, `tooltip`, `input`. The theme plugin maps the brand palette to FlyonUI's `--color-*`.
3. An existing component in `web/src/components/ui/` (`Button`, `Badge`, `Tag`, `StatusLeaf`,
   `Card*`, `ToggleSwitch`, `UISelect`, `Modal*`, `Kbd`, `BrandTile`, `NavItem`, `PageHeader`...).
   Their variant enums are authoritative. A pattern repeated 3+ times belongs there.
4. A new component in `web/src/components/ui/`: variant-driven, token-aware, with a usage
   doc-comment, registered in `web/src/components/ui/mod.rs` with a matching `pub use`
   (flat-imported via `use crate::components::ui::*;`). Style it with utility classes on the RSX
   element; reuse existing class constants (e.g. `POP_INPUT_CLASSES` in `web/src/components/ui/select.rs`).
5. Custom CSS in `web/css/universal-inbox.css`, last resort, only for `::before`/`::after`
   decorations, `@keyframes`, sibling/parent-state cascades, scrollbar internals,
   `appearance:none` form-control internals, and responsive overrides that don't fit
   `sm:`/`md:`/`lg:`.

Need a missing variant or size? Extend the existing component (an enum variant and its class
mapping); don't fork a parallel one.

## CSS class hooks

Some components (`Tag`, the `Card` Integration variant, the notification row
`.ui-nrow*`) emit legacy CSS class names beside their utilities. Pseudo-element dots, keyframe
animations (`card-body-in`, `notif-enter`, `inbox-zero-pop`) and `:checked +`
sibling cascades are anchored to those names: keep the class strings intact, and document
load-bearing class names in the module doc-comment.

## Don't

- Add a `.foo-bar` CSS class unless a last-resort case above applies.
- Use arbitrary values (`bg-[var(--ui-primary)]`, `bg-[#388fef]`) for tokens that exist.
- Hardcode hex colors, font stacks, pixel radii or shadows in Rust strings.
- Duplicate dark-mode rules.
- Wrap the header of a settings integration card on mobile: keep tile, `CardMeta` (flex-1 min-w-0)
  and `CardRight` on one row, no `max-md:flex-wrap`; make wide buttons icon-only below `sm`
  (`span { class: "hidden sm:inline" }`).
- Store secrets or OIDC codes in local storage, or log them (`web/src/services/local_storage.rs`).
- Use `style="..."` except for truly dynamic values (e.g. `style="--source-accent: {color}"`).

## Building and running

```bash
cd web && just test            # frontend tests (builds assets first)
cd web && just check           # clippy -D warnings (also rebuilds web/public assets)
just start ui-web              # dev server through devenv processes (after `just run-detached`)
just web run false             # dx serve, non-interactive; rewrites the backend port in web/Dioxus.toml
```

- `ui-web` builds Tailwind once (no `--watch`) and the `dx serve` watcher is unreliable in
  worktrees: after adding classes, or when edits don't show, `just stop ui-web && just start ui-web`.
- After editing `web/js/index.js`: `cd web && just bundle-js`, touch a `web/src` file, restart `ui-web`.
- Missing `web/public/js/index.js` after pre-commit: run `just check` in `web/`.
- Before closing the issue of a web change, verify it in the real app with the
  `run-universal-inbox` skill and cite the screenshot (its path or the Inbox attachment).
- Health: `curl -s http://localhost:${API_PORT:-8000}/ping`, then
  `curl -o /dev/null -w "%{http_code}" http://localhost:${DX_SERVE_PORT:-8080}/`.
