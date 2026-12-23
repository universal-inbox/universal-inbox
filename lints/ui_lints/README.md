# ui_lints: the project's dylint lints

A dylint library, built on its own nightly (`rust-toolchain.toml`) as a separate Cargo
workspace. `just check-dylint` runs it on every crate; the policy for rules and exceptions is
in [`lints/README.md`](../README.md). Work on it inside `devenv --profile dylint shell`.

## Adding a lint

1. Write it in its own module, `src/<name>.rs`, under the `ui_lints` tool and at level `Allow`:

   ```rust
   rustc_session::declare_tool_lint! {
       pub ui_lints::NAME,
       Allow,
       "what it forbids"
   }
   ```

   Not with `dylint_linting::declare_late_lint!` or `declare_early_lint!`: those lints are not
   under `ui_lints`, so `-D ui_lints::<name>` cannot reach them. `just check-dylint` fails when
   `lints/enabled.txt` names a lint the library does not declare, or when a lint is declared
   above `Allow`.

2. The module exposes
   `pub fn register_lints(sess: &rustc_session::Session, lint_store: &mut rustc_lint::LintStore)`,
   which registers the lint and its pass (`lint_store.register_lints`,
   `lint_store.register_late_lint_pass`).

3. In `src/lib.rs`, add only `mod <name>;` and `<name>::register_lints(sess, lint_store);`: the
   `no-loosening` check refuses any other change to an existing `lib.rs`.

4. UI tests go in `ui/<name>/`: `.rs` files and the `.stderr` each one must produce. The lint is
   off by default, so the module's test switches it on:

   ```rust
   #[test]
   fn ui() {
       dylint_testing::ui::Test::src_base(env!("CARGO_PKG_NAME"), "ui/<name>")
           .rustc_flags([
               "-Zcrate-attr=feature(register_tool)",
               "-Zcrate-attr=register_tool(ui_lints)",
               "-D",
               "ui_lints::<name>",
           ])
           .run();
   }
   ```

   Run them with `cargo test` in this directory.

5. Switch the lint on with a `-D ui_lints::<name>` line in `lints/enabled.txt`, and fix the
   existing violations in the same change.

## Configuration

`just check-dylint` hands `lints/ui_lints/dylint.toml` to dylint through `DYLINT_TOML`. dylint
keys the file by library name, so a lint reads the `[ui_lints]` table with
`dylint_linting::config_or_default(env!("CARGO_PKG_NAME"))`. Its entries are exceptions: only
the maintainer writes them.
