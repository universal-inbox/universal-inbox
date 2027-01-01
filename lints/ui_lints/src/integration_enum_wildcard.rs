extern crate rustc_hir;
extern crate rustc_lint;
extern crate rustc_session;

use clippy_utils::{diagnostics::span_lint_and_help, in_automatically_derived};
use rustc_hir::{Expr, ExprKind, MatchSource, Pat, PatKind};
use rustc_lint::{LateContext, LateLintPass};

use crate::integration_enum::Marker;

rustc_session::declare_tool_lint! {
    /// A `match` that names a variant of an `IntegrationEnum` type also has a `_` or a catch-all
    /// name, guarded or not. `matches!` always has one. The enum may be inside a tuple, an
    /// `Option` or a struct.
    ///
    /// Out of reach: `if let Variant(..) = value { .. } else { .. }`, a `..` that skips the field
    /// holding the enum, and a catch-all on a struct holding the enum inside a larger pattern, such
    /// as `Some(_)` on an `Option<Connection>`.
    pub ui_lints::INTEGRATION_ENUM_WILDCARD,
    Allow,
    "a catch-all arm in a `match` on an integration enum"
}

#[derive(Default)]
struct IntegrationEnumWildcard {
    marker: Marker,
}

rustc_session::impl_lint_pass!(IntegrationEnumWildcard => [INTEGRATION_ENUM_WILDCARD]);

pub fn register_lints(_sess: &rustc_session::Session, lint_store: &mut rustc_lint::LintStore) {
    lint_store.register_lints(&[INTEGRATION_ENUM_WILDCARD]);
    lint_store.register_late_lint_pass(Box::new(|_| Box::new(IntegrationEnumWildcard::default())));
}

impl<'tcx> LateLintPass<'tcx> for IntegrationEnumWildcard {
    fn check_crate(&mut self, cx: &LateContext<'tcx>) {
        self.marker = Marker::find(cx);
    }

    fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
        let ExprKind::Match(_, arms, MatchSource::Normal) = expr.kind else {
            return;
        };
        if !arms.iter().any(|arm| self.names_variant(cx, arm.pat))
            || in_automatically_derived(cx.tcx, expr.hir_id)
        {
            return;
        }
        for arm in arms {
            if self.has_catch_all(cx, arm.pat) {
                // The arms of `matches!` have their span in `core`, where rustc drops the lint
                span_lint_and_help(
                    cx,
                    INTEGRATION_ENUM_WILDCARD,
                    arm.pat.span.source_callsite(),
                    "this catch-all hides the integrations that the `match` does not handle",
                    None,
                    "list the remaining variants by name, or use `let ... else` to extract a single one",
                );
            }
        }
    }
}

impl IntegrationEnumWildcard {
    fn names_variant(&self, cx: &LateContext<'_>, pat: &Pat<'_>) -> bool {
        any_sub_pattern(pat, |sub| {
            matches!(
                sub.kind,
                PatKind::Struct(..) | PatKind::TupleStruct(..) | PatKind::Expr(..)
            ) && self.marker.is_on(cx, cx.typeck_results().pat_ty(sub))
        })
    }

    /// The whole arm is a catch-all, or the part of it that holds the enum is.
    fn has_catch_all(&self, cx: &LateContext<'_>, pat: &Pat<'_>) -> bool {
        is_catch_all(pat)
            || any_sub_pattern(pat, |sub| {
                is_catch_all(sub) && self.marker.is_within(cx, cx.typeck_results().pat_ty(sub))
            })
    }
}

fn is_catch_all(pat: &Pat<'_>) -> bool {
    matches!(pat.kind, PatKind::Wild | PatKind::Binding(.., None))
}

fn any_sub_pattern(pat: &Pat<'_>, mut test: impl FnMut(&Pat<'_>) -> bool) -> bool {
    let mut found = false;
    pat.walk_always(|sub| found |= test(sub));
    found
}

#[test]
fn ui() {
    dylint_testing::ui::Test::src_base(env!("CARGO_PKG_NAME"), "ui/integration_enum_wildcard")
        .run();
}
