extern crate rustc_data_structures;
extern crate rustc_hir;
extern crate rustc_lint;
extern crate rustc_middle;
extern crate rustc_session;
extern crate rustc_span;

use std::ops::ControlFlow;

use clippy_utils::{
    diagnostics::span_lint_and_help, macros::macro_backtrace, visitors::for_each_expr,
};
use rustc_data_structures::fx::{FxHashSet, FxIndexSet};
use rustc_hir::{
    Body, Expr, ExprKind, HirId, LetExpr, LetStmt, Node, Pat, QPath, def::Res, def_id::DefId,
};
use rustc_lint::{LateContext, LateLintPass};
use rustc_middle::ty;
use rustc_span::Span;

rustc_session::declare_tool_lint! {
    /// A value read out of a `Pii` (`Pii::expose`, `Pii::into_inner`) reaches a logging macro, a
    /// span field, an `#[instrument]` field, `Span::record` or `set_attribute`, directly or through
    /// local variables of the same function. That sends personal data to logs and telemetry.
    ///
    /// Out of reach: a value that leaves the function (returned, stored in a struct, passed to a
    /// helper that logs it).
    pub ui_lints::PII_IN_TRACING,
    Allow,
    "personal data read out of a `Pii` reaches tracing"
}

rustc_session::declare_lint_pass!(PiiInTracing => [PII_IN_TRACING]);

pub fn register_lints(_sess: &rustc_session::Session, lint_store: &mut rustc_lint::LintStore) {
    lint_store.register_lints(&[PII_IN_TRACING]);
    lint_store.register_late_lint_pass(Box::new(|_| Box::new(PiiInTracing)));
}

const LOGGING_MACROS: [&str; 12] = [
    "trace",
    "debug",
    "info",
    "warn",
    "error",
    "event",
    "span",
    "trace_span",
    "debug_span",
    "info_span",
    "warn_span",
    "error_span",
];
const INSTRUMENT: &str = "instrument";
const SPAN_SINK_METHODS: [&str; 2] = ["record", "set_attribute"];

impl<'tcx> LateLintPass<'tcx> for PiiInTracing {
    fn check_body(&mut self, cx: &LateContext<'tcx>, body: &Body<'tcx>) {
        let owner = cx.tcx.hir_body_owner_def_id(body.id());
        if cx.tcx.is_closure_like(owner.to_def_id()) {
            return;
        }
        let tainted = tainted_locals(cx, body);
        let mut reported = FxHashSet::default();
        for_each_expr(cx.tcx, body.value, |expr| {
            let carries_pii = is_pii_read(cx, expr)
                || local_of(expr).is_some_and(|local| tainted.contains(&local));
            if carries_pii
                && written_in_source(expr.span)
                && reaches_tracing(cx, expr)
                && reported.insert(expr.span)
            {
                span_lint_and_help(
                    cx,
                    PII_IN_TRACING,
                    expr.span,
                    "personal data read out of a `Pii` reaches tracing",
                    None,
                    "log an id or a redacted value instead",
                );
            }
            ControlFlow::<()>::Continue(())
        });
    }
}

/// The locals of `body` (closures included) bound to a value derived from a `Pii` read.
fn tainted_locals<'tcx>(cx: &LateContext<'tcx>, body: &Body<'tcx>) -> FxIndexSet<HirId> {
    let mut tainted = FxIndexSet::default();
    loop {
        let before = tainted.len();
        for_each_expr(cx.tcx, body.value, |expr| {
            match expr.kind {
                ExprKind::Block(block, _) => {
                    for stmt in block.stmts {
                        if let rustc_hir::StmtKind::Let(LetStmt {
                            pat,
                            init: Some(init),
                            ..
                        }) = stmt.kind
                            && carries_pii(cx, init, &tainted)
                        {
                            bind(cx, pat, &mut tainted);
                        }
                    }
                }
                ExprKind::Let(LetExpr { pat, init, .. }) if carries_pii(cx, init, &tainted) => {
                    bind(cx, pat, &mut tainted);
                }
                ExprKind::Match(scrutinee, arms, _) if carries_pii(cx, scrutinee, &tainted) => {
                    for arm in arms {
                        bind(cx, arm.pat, &mut tainted);
                    }
                }
                ExprKind::Assign(lhs, rhs, _) | ExprKind::AssignOp(_, lhs, rhs)
                    if carries_pii(cx, rhs, &tainted) =>
                {
                    if let Some(local) = local_of(lhs)
                        && can_hold_text(cx, local)
                    {
                        tainted.insert(local);
                    }
                }
                ExprKind::MethodCall(_, receiver, args, _)
                    if args.iter().any(|arg| carries_pii(cx, arg, &tainted))
                        && mutates_receiver(cx, expr) =>
                {
                    if let Some(local) = local_of(receiver)
                        && can_hold_text(cx, local)
                    {
                        tainted.insert(local);
                    }
                }
                _ => {}
            }
            ControlFlow::<()>::Continue(())
        });
        if tainted.len() == before {
            return tainted;
        }
    }
}

/// `address.push_str(..)`, `list.push(..)`: a method taking `&mut self` writes its arguments into
/// its receiver.
fn mutates_receiver(cx: &LateContext<'_>, call: &Expr<'_>) -> bool {
    cx.typeck_results()
        .type_dependent_def_id(call.hir_id)
        .is_some_and(|def_id| {
            let sig = cx.tcx.fn_sig(def_id).skip_binder().skip_binder();
            matches!(
                sig.inputs().first().map(|self_ty| self_ty.kind()),
                Some(ty::Ref(_, _, ty::Mutability::Mut))
            )
        })
}

fn bind(cx: &LateContext<'_>, pat: &Pat<'_>, tainted: &mut FxIndexSet<HirId>) {
    pat.each_binding(|_, hir_id, _, ident| {
        if written_in_source(ident.span) && can_hold_text(cx, hir_id) {
            tainted.insert(hir_id);
        }
    });
}

/// A number, a `bool`, a `char` or `()` computed from personal data (a length, a check) does not
/// carry it.
fn can_hold_text(cx: &LateContext<'_>, local: HirId) -> bool {
    holds_text(cx.typeck_results().node_type(local))
}

fn holds_text(ty: ty::Ty<'_>) -> bool {
    let ty = ty.peel_refs();
    !ty.is_scalar() && !ty.is_unit()
}

fn carries_pii<'tcx>(
    cx: &LateContext<'tcx>,
    expr: &'tcx Expr<'tcx>,
    tainted: &FxIndexSet<HirId>,
) -> bool {
    for_each_expr(cx.tcx, expr, |e| {
        if is_pii_read(cx, e) || local_of(e).is_some_and(|local| tainted.contains(&local)) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_some()
}

fn local_of(expr: &Expr<'_>) -> Option<HirId> {
    match expr.kind {
        ExprKind::Path(QPath::Resolved(
            None,
            rustc_hir::Path {
                res: Res::Local(local),
                ..
            },
        )) => Some(*local),
        _ => None,
    }
}

/// `pii.expose()`, `pii.into_inner()` or `Pii::expose(&pii)`, on a type named `Pii`.
fn is_pii_read(cx: &LateContext<'_>, expr: &Expr<'_>) -> bool {
    let callee = match expr.kind {
        ExprKind::MethodCall(..) => cx.typeck_results().type_dependent_def_id(expr.hir_id),
        ExprKind::Call(func, _) => match func.kind {
            ExprKind::Path(ref qpath) => cx.qpath_res(qpath, func.hir_id).opt_def_id(),
            _ => None,
        },
        _ => None,
    };
    callee.is_some_and(|def_id| is_pii_accessor(cx, def_id))
}

fn is_pii_accessor(cx: &LateContext<'_>, def_id: DefId) -> bool {
    let name = cx.tcx.item_name(def_id);
    if name.as_str() != "expose" && name.as_str() != "into_inner" {
        return false;
    }
    let Some(impl_id) = cx.tcx.inherent_impl_of_assoc(def_id) else {
        return false;
    };
    matches!(
        cx.tcx.type_of(impl_id).instantiate_identity().skip_normalization().kind(),
        ty::Adt(adt, _) if cx.tcx.item_name(adt.did()).as_str() == "Pii"
    )
}

/// Whether `expr` is an argument of a logging macro or of a span sink.
fn reaches_tracing(cx: &LateContext<'_>, expr: &Expr<'_>) -> bool {
    let mut child = expr.hir_id;
    for (parent_id, node) in cx.tcx.hir_parent_iter(expr.hir_id) {
        match node {
            Node::Expr(parent) => {
                if logging_macro_takes(cx, parent.span, expr.span)
                    || is_span_sink_arg(cx, parent, child)
                {
                    return true;
                }
                if reduces_to_scalar(cx, parent, child) {
                    return false;
                }
            }
            Node::Item(_) | Node::ImplItem(_) | Node::TraitItem(_) => return false,
            _ => {}
        }
        child = parent_id;
    }
    false
}

/// `address.len()`, `address == other`, `!flag`: a source-written operation on `child` that yields
/// a number, a `bool`, a `char` or `()`. Code generated around `child` (by `#[instrument]`) is not
/// one.
fn reduces_to_scalar(cx: &LateContext<'_>, parent: &Expr<'_>, child: HirId) -> bool {
    let operates_on_child = match parent.kind {
        ExprKind::MethodCall(_, receiver, ..) => receiver.hir_id == child,
        ExprKind::Binary(..) | ExprKind::Unary(..) => true,
        _ => false,
    };
    operates_on_child
        && written_in_source(parent.span)
        && !holds_text(cx.typeck_results().expr_ty(parent))
}

/// Whether `span` comes from a logging macro (or `#[instrument]`) whose invocation, as written,
/// starts `argument`. An `#[instrument]` wraps the whole function body, but only its own
/// attribute holds the fields it records. Only the start is compared: `#[instrument]` gives a
/// field a span that runs from the attribute to the function's parameter of the same name.
fn logging_macro_takes(cx: &LateContext<'_>, span: Span, argument: Span) -> bool {
    macro_backtrace(span).any(|call| {
        let name = cx.tcx.item_name(call.def_id);
        (name.as_str() == INSTRUMENT || LOGGING_MACROS.contains(&name.as_str()))
            && call.span.contains(argument.shrink_to_lo())
    })
}

fn written_in_source(span: Span) -> bool {
    macro_backtrace(span).next().is_none()
}

/// `span.record(.., value)` or `Span::record(&span, .., value)`, and the same for `set_attribute`.
fn is_span_sink_arg(cx: &LateContext<'_>, parent: &Expr<'_>, child: HirId) -> bool {
    let (callee, receiver, args) = match parent.kind {
        ExprKind::MethodCall(_, receiver, args, _) => (
            cx.typeck_results().type_dependent_def_id(parent.hir_id),
            receiver,
            args,
        ),
        ExprKind::Call(
            func @ Expr {
                kind: ExprKind::Path(qpath),
                ..
            },
            [receiver, args @ ..],
        ) => (
            cx.qpath_res(qpath, func.hir_id).opt_def_id(),
            receiver,
            args,
        ),
        _ => return false,
    };
    callee.is_some_and(|def_id| SPAN_SINK_METHODS.contains(&cx.tcx.item_name(def_id).as_str()))
        && args.iter().any(|arg| arg.hir_id == child)
        && matches!(
            cx.typeck_results().expr_ty(receiver).peel_refs().kind(),
            ty::Adt(adt, _) if cx.tcx.item_name(adt.did()).as_str() == "Span"
        )
}

#[test]
fn ui() {
    dylint_testing::ui::Test::src_base(env!("CARGO_PKG_NAME"), "ui/pii_in_tracing").run();
}
