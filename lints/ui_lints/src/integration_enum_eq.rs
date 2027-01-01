extern crate rustc_hir;
extern crate rustc_lint;
extern crate rustc_session;

use clippy_utils::diagnostics::span_lint_and_help;
use rustc_hir::{
    BinOpKind, Expr, ExprKind,
    def::{DefKind, Res},
};
use rustc_lint::{LateContext, LateLintPass};

use crate::integration_enum::Marker;

rustc_session::declare_tool_lint! {
    /// One side of an `==` or `!=` names a variant of an `IntegrationEnum` type, alone, in a
    /// tuple, in a struct or in another constructor such as `Some(..)`. Comparing two values is
    /// fine: it leaves no integration out.
    ///
    /// Out of reach: a variant held in a variable, a constant, an array or the `..base` of a struct,
    /// `.eq()`, `[A, B].contains(&kind)`, `assert_eq!` and `assert_ne!`.
    pub ui_lints::INTEGRATION_ENUM_EQ,
    Allow,
    "`==` or `!=` with a named variant of an integration enum"
}

#[derive(Default)]
struct IntegrationEnumEq {
    marker: Marker,
}

rustc_session::impl_lint_pass!(IntegrationEnumEq => [INTEGRATION_ENUM_EQ]);

pub fn register_lints(_sess: &rustc_session::Session, lint_store: &mut rustc_lint::LintStore) {
    lint_store.register_lints(&[INTEGRATION_ENUM_EQ]);
    lint_store.register_late_lint_pass(Box::new(|_| Box::new(IntegrationEnumEq::default())));
}

impl<'tcx> LateLintPass<'tcx> for IntegrationEnumEq {
    fn check_crate(&mut self, cx: &LateContext<'tcx>) {
        self.marker = Marker::find(cx);
    }

    fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
        if let ExprKind::Binary(op, left, right) = expr.kind
            && matches!(op.node, BinOpKind::Eq | BinOpKind::Ne)
            && (self.names_variant(cx, left) || self.names_variant(cx, right))
        {
            span_lint_and_help(
                cx,
                INTEGRATION_ENUM_EQ,
                expr.span.source_callsite(),
                "this comparison with one integration hides the others",
                None,
                "use a `match` that lists every variant",
            );
        }
    }
}

impl IntegrationEnumEq {
    fn names_variant<'tcx>(&self, cx: &LateContext<'tcx>, expr: &Expr<'tcx>) -> bool {
        let expr = expr.peel_borrows();
        let is_marked = || self.marker.is_on(cx, cx.typeck_results().expr_ty(expr));
        match expr.kind {
            ExprKind::Path(..) => is_constructor(cx, expr) && is_marked(),
            ExprKind::Struct(_, fields, _) => {
                is_marked()
                    || fields
                        .iter()
                        .any(|field| self.names_variant(cx, field.expr))
            }
            ExprKind::Call(callee, args) => {
                is_constructor(cx, callee)
                    && (is_marked() || args.iter().any(|arg| self.names_variant(cx, arg)))
            }
            ExprKind::Tup(items) => items.iter().any(|item| self.names_variant(cx, item)),
            _ => false,
        }
    }
}

fn is_constructor(cx: &LateContext<'_>, expr: &Expr<'_>) -> bool {
    matches!(expr.kind, ExprKind::Path(ref qpath)
        if matches!(cx.qpath_res(qpath, expr.hir_id), Res::Def(DefKind::Ctor(..), _)))
}

#[test]
fn ui() {
    dylint_testing::ui::Test::src_base(env!("CARGO_PKG_NAME"), "ui/integration_enum_eq").run();
}
