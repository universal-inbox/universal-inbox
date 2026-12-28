extern crate rustc_hir;
extern crate rustc_lint;
extern crate rustc_middle;
extern crate rustc_session;

use clippy_utils::diagnostics::span_lint_and_help;
use rustc_hir::{
    Expr, ExprKind,
    def::{DefKind, Res},
    def_id::DefId,
};
use rustc_lint::{LateContext, LateLintPass};
use rustc_middle::ty;

rustc_session::declare_tool_lint! {
    /// The key given to `Span::record` or `set_attribute` is not a constant defined in a module
    /// named `attributes` (the `attr` registry). The constant is resolved to its definition, so a
    /// re-export or an import under another name counts.
    ///
    /// Out of reach: the keys of `#[instrument]` fields, which the ast-grep rule
    /// `trace-04-span-keys-from-attr` checks, and those of the span and event macros.
    pub ui_lints::SPAN_KEY_NOT_ATTR,
    Allow,
    "a span key that is not an `attr` constant"
}

rustc_session::declare_lint_pass!(SpanKeyNotAttr => [SPAN_KEY_NOT_ATTR]);

pub fn register_lints(_sess: &rustc_session::Session, lint_store: &mut rustc_lint::LintStore) {
    lint_store.register_lints(&[SPAN_KEY_NOT_ATTR]);
    lint_store.register_late_lint_pass(Box::new(|_| Box::new(SpanKeyNotAttr)));
}

const SPAN_KEY_METHODS: [&str; 2] = ["record", "set_attribute"];
const REGISTRY_MODULE: &str = "attributes";

impl<'tcx> LateLintPass<'tcx> for SpanKeyNotAttr {
    fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
        if let Some(key) = span_key(cx, expr)
            && !is_registry_constant(cx, key)
            && !expr.span.in_external_macro(cx.tcx.sess.source_map())
        {
            // A key built by `format!` has its span in `std`, where rustc drops the lint
            span_lint_and_help(
                cx,
                SPAN_KEY_NOT_ATTR,
                key.span.source_callsite(),
                "this span key is not an `attr` constant",
                None,
                "add the key to the `attributes` module and use its constant",
            );
        }
    }
}

/// The key of `span.record(key, ..)` or `Span::record(&span, key, ..)`, and the same for
/// `set_attribute`.
fn span_key<'tcx>(cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) -> Option<&'tcx Expr<'tcx>> {
    let (callee, receiver, key) = match expr.kind {
        ExprKind::MethodCall(_, receiver, [key, ..], _) => (
            cx.typeck_results().type_dependent_def_id(expr.hir_id)?,
            receiver,
            key,
        ),
        ExprKind::Call(
            func @ Expr {
                kind: ExprKind::Path(qpath),
                ..
            },
            [receiver, key, ..],
        ) => (
            cx.qpath_res(qpath, func.hir_id).opt_def_id()?,
            receiver,
            key,
        ),
        _ => return None,
    };
    let is_span_method = SPAN_KEY_METHODS.contains(&cx.tcx.opt_item_name(callee)?.as_str())
        && matches!(
            cx.typeck_results().expr_ty_adjusted(receiver).peel_refs().kind(),
            ty::Adt(adt, _) if is_tracing_span(cx, adt.did())
        );
    is_span_method.then_some(key)
}

fn is_tracing_span(cx: &LateContext<'_>, adt: DefId) -> bool {
    let path = cx.get_def_path(adt);
    path.last().is_some_and(|name| name.as_str() == "Span")
        && path.iter().any(|name| name.as_str() == "tracing")
}

fn is_registry_constant(cx: &LateContext<'_>, key: &Expr<'_>) -> bool {
    let ExprKind::Path(ref qpath) = key.kind else {
        return false;
    };
    let Res::Def(DefKind::Const { .. }, constant) = cx.qpath_res(qpath, key.hir_id) else {
        return false;
    };
    cx.tcx
        .opt_item_name(cx.tcx.parent(constant))
        .is_some_and(|module| module.as_str() == REGISTRY_MODULE)
}

#[test]
fn ui() {
    dylint_testing::ui::Test::src_base(env!("CARGO_PKG_NAME"), "ui/span_key_not_attr").run();
}
