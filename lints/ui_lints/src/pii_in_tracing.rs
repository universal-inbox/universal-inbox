extern crate rustc_data_structures;
extern crate rustc_hir;
extern crate rustc_lint;
extern crate rustc_middle;
extern crate rustc_session;
extern crate rustc_span;

use std::ops::ControlFlow;

use clippy_utils::{
    diagnostics::span_lint_and_help, get_parent_expr, macros::macro_backtrace,
    ty::implements_trait, visitors::for_each_expr,
};
use rustc_data_structures::fx::{FxHashSet, FxIndexSet};
use rustc_hir::{
    Body, Expr, ExprKind, HirId, LetExpr, LetStmt, Mutability, Node, Pat, PatKind, QPath, StmtKind,
    UnOp, def::Res, def_id::DefId, pat_util::EnumerateAndAdjustIterator,
};
use rustc_lint::{LateContext, LateLintPass};
use rustc_middle::ty;
use rustc_span::{Ident, Span, sym};

rustc_session::declare_tool_lint! {
    /// A value read out of a `Pii` (`Pii::expose`, `Pii::into_inner`) reaches a logging macro, a
    /// span field, an `#[instrument]` field, `Span::record` or `set_attribute`, directly or through
    /// local variables of the same function. That sends personal data to logs and telemetry.
    ///
    /// Out of reach: a value that leaves the function (returned, stored in a struct field, passed to
    /// a helper that logs it), `Pii::expose` passed by name (`email.map(Pii::expose)`), a closure
    /// stored in a variable, a write through a shared reference (`Cell::set`) or an awaited lock
    /// guard, and an alias broken out of a `loop`.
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
/// Standard library `&mut self` methods that only compare their arguments with what the receiver
/// holds. Any other method is taken to store them.
const LOOKUP_METHODS: [&str; 4] = ["get_mut", "remove", "remove_entry", "take"];
/// Standard library methods that hand their first argument to the first parameter of their closure.
const SEEDED_METHODS: [&str; 5] = ["fold", "rfold", "scan", "try_fold", "try_rfold"];
const LENGTH_METHODS: [&str; 2] = ["is_empty", "len"];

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
                || local_of(expr).is_some_and(|local| tainted.holding.contains(&local));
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

#[derive(Default)]
struct Tainted {
    holding: FxIndexSet<HirId>,
    /// The locals of `holding` that personal data was written through. Only these change what they
    /// borrow: after `let pair = (&mut address, &mut message)`, a personal `address` makes `pair`
    /// hold personal data, but not `message`.
    written: FxIndexSet<HirId>,
}

/// The locals of `body` (closures included) bound to a value derived from a `Pii` read.
fn tainted_locals<'tcx>(cx: &LateContext<'tcx>, body: &Body<'tcx>) -> Tainted {
    let mut tainted = Tainted::default();
    loop {
        let before = (tainted.holding.len(), tainted.written.len());
        for_each_expr(cx.tcx, body.value, |expr| {
            taint_from(cx, expr, &mut tainted);
            ControlFlow::<()>::Continue(())
        });
        if (tainted.holding.len(), tainted.written.len()) == before {
            return tainted;
        }
    }
}

fn taint_from<'tcx>(cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>, tainted: &mut Tainted) {
    match expr.kind {
        ExprKind::Block(block, _) => {
            for stmt in block.stmts {
                if let StmtKind::Let(LetStmt {
                    pat,
                    init: Some(init),
                    ..
                }) = stmt.kind
                {
                    bind(cx, pat, init, tainted);
                }
            }
        }
        ExprKind::Let(LetExpr { pat, init, .. }) => bind(cx, pat, init, tainted),
        ExprKind::Match(scrutinee, arms, _) => {
            for arm in arms {
                bind(cx, arm.pat, scrutinee, tainted);
            }
        }
        ExprKind::Assign(lhs, rhs, _) | ExprKind::AssignOp(_, lhs, rhs) => {
            if carries_pii(cx, rhs, tainted) {
                taint_written(cx, lhs, tainted);
            }
            if local_of(lhs).is_some_and(|alias| tainted.written.contains(&alias)) {
                taint_borrowed(cx, rhs, tainted);
            }
        }
        ExprKind::MethodCall(_, receiver, args, _) => {
            if args.iter().any(|arg| carries_pii(cx, arg, tainted)) && stores_arguments(cx, expr) {
                taint_written(cx, receiver, tainted);
            }
            for arg in args {
                if let ExprKind::Closure(closure) = arg.kind {
                    let params = cx.tcx.hir_body(closure.body).params;
                    for param in params {
                        bind(cx, param.pat, receiver, tainted);
                    }
                    if let ([seed, _], [seeded, ..]) = (args, params)
                        && callee(cx, expr)
                            .is_some_and(|def_id| is_std_named(cx, def_id, &SEEDED_METHODS))
                    {
                        bind(cx, seeded.pat, seed, tainted);
                    }
                }
            }
            taint_filled_arguments(cx, expr, Some(receiver), args, tainted);
        }
        ExprKind::Call(called, args) => {
            if let ExprKind::Closure(closure) = called.kind {
                for (param, arg) in cx.tcx.hir_body(closure.body).params.iter().zip(args) {
                    bind(cx, param.pat, arg, tainted);
                }
            }
            taint_filled_arguments(cx, expr, None, args, tainted);
        }
        _ => {}
    }
}

/// `mem::replace(&mut name, address)`, `ptr::write(&mut name, address)`: a standard library function
/// writes what it is given into its `&mut` arguments. A project function may take one for another
/// reason, such as a database transaction.
fn taint_filled_arguments<'tcx>(
    cx: &LateContext<'tcx>,
    call: &Expr<'tcx>,
    receiver: Option<&'tcx Expr<'tcx>>,
    args: &'tcx [Expr<'tcx>],
    tainted: &mut Tainted,
) {
    if !callee(cx, call).is_some_and(|def_id| is_std(cx, def_id) && !is_std_lookup(cx, def_id)) {
        return;
    }
    for filled in args {
        let filled_with_pii = receiver
            .into_iter()
            .chain(args)
            .any(|source| source.hir_id != filled.hir_id && carries_pii(cx, source, tainted));
        let filled_ty = cx.typeck_results().expr_ty_adjusted(filled);
        if filled_with_pii && (is_mutable_ref(filled_ty) || is_mutable_pointer(filled_ty)) {
            taint_written(cx, filled, tainted);
        }
    }
}

/// `address.push_str(..)`, `map.entry(1).or_insert(..)`: a method taking `&mut self`, or a `self`
/// that gives write access to something else, writes its arguments there, unless it only looks them
/// up.
fn stores_arguments(cx: &LateContext<'_>, call: &Expr<'_>) -> bool {
    callee(cx, call).is_some_and(|def_id| {
        let sig = cx.tcx.fn_sig(def_id).skip_binder().skip_binder();
        sig.inputs().first().is_some_and(|self_ty| {
            is_mutable_ref(*self_ty)
                || matches!(self_ty.kind(), ty::Adt(_, args) if args.regions().next().is_some())
        }) && !is_std_lookup(cx, def_id)
    })
}

/// The methods of `Iterator` only read their arguments too: `names.iter_mut().any(|name| ..)`. Not
/// `nth`, whose argument decides where the iterator stops.
fn is_std_lookup(cx: &LateContext<'_>, def_id: DefId) -> bool {
    is_std_named(cx, def_id, &LOOKUP_METHODS)
        || cx
            .tcx
            .trait_of_assoc(def_id)
            .is_some_and(|trait_id| cx.tcx.is_diagnostic_item(sym::Iterator, trait_id))
            && !is_std_named(cx, def_id, &["nth"])
}

fn is_std_named(cx: &LateContext<'_>, def_id: DefId, names: &[&str]) -> bool {
    names.contains(&cx.tcx.item_name(def_id).as_str()) && is_std(cx, def_id)
}

fn is_std(cx: &LateContext<'_>, def_id: DefId) -> bool {
    ["core", "alloc", "std"].contains(&cx.tcx.crate_name(def_id.krate).as_str())
}

/// Follows `value` into the bindings of `pat`, and a write through one of those bindings back to the
/// locals that `value` borrows. The elements of a tuple are followed one by one.
fn bind<'tcx>(
    cx: &LateContext<'tcx>,
    pat: &'tcx Pat<'tcx>,
    value: &'tcx Expr<'tcx>,
    tainted: &mut Tainted,
) {
    if let (PatKind::Tuple(pats, rest), ExprKind::Tup(values)) = (pat.kind, value.kind) {
        for (index, pat) in pats.iter().enumerate_and_adjust(values.len(), rest) {
            bind(cx, pat, &values[index], tainted);
        }
        return;
    }
    let from_pii = carries_pii(cx, value, tainted);
    let mut writes_back = false;
    pat.each_binding(|_, hir_id, _, ident| {
        if from_pii && written_in_source(ident.span) && can_carry_pii(cx, hir_id) {
            tainted.holding.insert(hir_id);
        }
        writes_back |= tainted.written.contains(&hir_id)
            && holds_mutable_borrow(cx.typeck_results().node_type(hir_id));
    });
    if writes_back {
        taint_written(cx, value, tainted);
    }
}

/// A `bool` or `()` computed from personal data (a check) does not carry it. A number or a `char`
/// can: a parsed phone number, an initial.
fn can_carry_pii(cx: &LateContext<'_>, local: HirId) -> bool {
    type_can_carry_pii(cx.typeck_results().node_type(local))
}

fn type_can_carry_pii(ty: ty::Ty<'_>) -> bool {
    let ty = ty.peel_refs();
    !ty.is_bool() && !ty.is_unit()
}

fn carries_pii<'tcx>(cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>, tainted: &Tainted) -> bool {
    for_each_expr(cx.tcx, expr, |e| {
        if (is_pii_read(cx, e) || local_of(e).is_some_and(|local| tainted.holding.contains(&local)))
            && !measured_within(cx, e, expr)
        {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_some()
}

/// `email.expose().len().to_string()`: only the length of `expr` leaves `outer`. Any other number or
/// `bool` can still carry the value: `parse::<u64>()`, or the `==` of a `find`.
fn measured_within(cx: &LateContext<'_>, expr: &Expr<'_>, outer: &Expr<'_>) -> bool {
    let mut child = expr;
    while child.hir_id != outer.hir_id {
        let Some(parent) = get_parent_expr(cx, child) else {
            return false;
        };
        if is_length_of(cx, parent, child.hir_id) {
            return true;
        }
        child = parent;
    }
    false
}

fn is_length_of(cx: &LateContext<'_>, call: &Expr<'_>, measured: HirId) -> bool {
    matches!(
        call.kind,
        ExprKind::MethodCall(method, receiver, ..)
            if receiver.hir_id == measured
                && LENGTH_METHODS.contains(&method.ident.as_str())
    ) && cx
        .typeck_results()
        .type_dependent_def_id(call.hir_id)
        .is_some_and(|def_id| is_std(cx, def_id))
}

/// Taints the locals that a write through `place` changes: `names` for `names[0]`,
/// `names.last_mut().unwrap()` or `&mut names`.
fn taint_written<'tcx>(cx: &LateContext<'tcx>, place: &Expr<'tcx>, tainted: &mut Tainted) {
    match place.kind {
        ExprKind::Unary(UnOp::Deref, inner)
        | ExprKind::AddrOf(_, Mutability::Mut, inner)
        | ExprKind::Index(inner, ..)
        | ExprKind::DropTemps(inner) => taint_written(cx, inner, tainted),
        ExprKind::Block(block, _) => {
            if let Some(tail) = block.expr {
                taint_written(cx, tail, tainted);
            }
        }
        ExprKind::If(_, then, otherwise) => {
            taint_written(cx, then, tainted);
            if let Some(otherwise) = otherwise {
                taint_written(cx, otherwise, tainted);
            }
        }
        ExprKind::Match(_, arms, _) => {
            for arm in arms {
                taint_written(cx, arm.body, tainted);
            }
        }
        ExprKind::Tup(values) | ExprKind::Array(values) | ExprKind::Call(_, values) => {
            for value in values {
                taint_borrowed(cx, value, tainted);
            }
        }
        ExprKind::Struct(_, fields, _) => {
            for field in fields {
                taint_borrowed(cx, field.expr, tainted);
            }
        }
        ExprKind::Field(base, field) => {
            if let Some(value) = literal_field(cx, base, field) {
                taint_borrowed(cx, value, tainted);
            }
        }
        ExprKind::MethodCall(_, receiver, ..) if lends_receiver(cx, place, receiver) => {
            taint_written(cx, receiver, tainted);
        }
        _ => {
            if let Some(local) = local_of(place)
                && can_carry_pii(cx, local)
            {
                tainted.holding.insert(local);
                tainted.written.insert(local);
            }
        }
    }
}

/// Taints the locals that `value` mutably borrows: `address` for `&mut address`, none for a copy.
fn taint_borrowed<'tcx>(cx: &LateContext<'tcx>, value: &Expr<'tcx>, tainted: &mut Tainted) {
    if holds_mutable_borrow(cx.typeck_results().expr_ty(value)) {
        taint_written(cx, value, tainted);
    }
}

/// `&mut address` for `pair.0` after `let pair = (&mut address, 1)`, for `(&mut address, 1).0`, or
/// for the field of a struct literal. Any other field is left out: marking `user` for `user.name`
/// would report `user.id`.
fn literal_field<'tcx>(
    cx: &LateContext<'tcx>,
    base: &'tcx Expr<'tcx>,
    field: Ident,
) -> Option<&'tcx Expr<'tcx>> {
    let literal = match local_of(base) {
        Some(local) => match cx.tcx.parent_hir_node(local) {
            Node::LetStmt(LetStmt { init, .. }) => (*init)?,
            _ => return None,
        },
        None => base,
    };
    match literal.kind {
        ExprKind::Tup(values) => values.get(field.as_str().parse::<usize>().ok()?),
        ExprKind::Struct(_, fields, _) => fields
            .iter()
            .find(|literal| literal.ident.name == field.name)
            .map(|literal| literal.expr),
        _ => None,
    }
}

/// `names.last_mut()`, `map.entry(1).or_default()`, `cell.borrow_mut()`: a write through the result
/// of `call` changes its receiver. `names.clone()` and `name.chars()` give no such access.
fn lends_receiver<'tcx>(cx: &LateContext<'tcx>, call: &Expr<'tcx>, receiver: &Expr<'tcx>) -> bool {
    let lent = cx.typeck_results().expr_ty(call);
    let receiver_ty = cx.typeck_results().expr_ty_adjusted(receiver);
    match receiver_ty.kind() {
        ty::Ref(_, _, Mutability::Not) => holds_guard(cx, lent),
        _ => holds_mutable_borrow(receiver_ty) && holds_mutable_borrow(lent),
    }
}

/// `&mut String`, `*mut String`, `Option<&mut String>`, `[&mut String; 2]`, or a type with a
/// lifetime (`Entry<'_, ..>`, `IterMut<'_, _>`), which may hold one.
fn holds_mutable_borrow(ty: ty::Ty<'_>) -> bool {
    match ty.kind() {
        ty::Ref(_, _, mutability) | ty::RawPtr(_, mutability) => mutability.is_mut(),
        ty::Array(element, _) => holds_mutable_borrow(*element),
        ty::Adt(_, args) => {
            args.regions().next().is_some() || args.types().any(holds_mutable_borrow)
        }
        ty::Tuple(types) => types.iter().any(holds_mutable_borrow),
        _ => false,
    }
}

/// `RefMut<'_, _>`, `Result<MutexGuard<'_, _>, _>`: write access given out by a shared reference.
fn holds_guard<'tcx>(cx: &LateContext<'tcx>, ty: ty::Ty<'tcx>) -> bool {
    let ty::Adt(_, args) = ty.kind() else {
        return false;
    };
    let is_guard = args.regions().next().is_some()
        && cx
            .tcx
            .lang_items()
            .deref_mut_trait()
            .is_some_and(|deref_mut| implements_trait(cx, ty, deref_mut, &[]));
    is_guard || args.types().any(|arg| holds_guard(cx, arg))
}

fn is_mutable_ref(ty: ty::Ty<'_>) -> bool {
    matches!(ty.kind(), ty::Ref(_, _, Mutability::Mut))
}

fn is_mutable_pointer(ty: ty::Ty<'_>) -> bool {
    matches!(ty.kind(), ty::RawPtr(_, Mutability::Mut))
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
    callee(cx, expr).is_some_and(|def_id| is_pii_accessor(cx, def_id))
}

fn callee(cx: &LateContext<'_>, call: &Expr<'_>) -> Option<DefId> {
    match call.kind {
        ExprKind::MethodCall(..) => cx.typeck_results().type_dependent_def_id(call.hir_id),
        ExprKind::Call(func, _) => match func.kind {
            ExprKind::Path(ref qpath) => cx.qpath_res(qpath, func.hir_id).opt_def_id(),
            _ => None,
        },
        _ => None,
    }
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
                if is_length_of(cx, parent, child) || reduces_to_check(cx, parent, child) {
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

/// `address == other`, `address.contains('@')`: a source-written operation on `child`, which holds
/// text, that yields a `bool` or `()`. A check on a number (`*phone.expose() == 0`) is still
/// reported. Code generated around `child` (by `#[instrument]`) is not such an operation.
fn reduces_to_check(cx: &LateContext<'_>, parent: &Expr<'_>, child: HirId) -> bool {
    let operand = match parent.kind {
        ExprKind::MethodCall(_, receiver, ..) => Some(receiver),
        ExprKind::Binary(_, left, right) => Some(if left.hir_id == child { left } else { right }),
        ExprKind::Unary(_, operand) => Some(operand),
        _ => None,
    };
    operand.is_some_and(|operand| {
        let operand_ty = cx.typeck_results().expr_ty(operand).peel_refs();
        operand.hir_id == child && !operand_ty.is_scalar() && !operand_ty.is_unit()
    }) && written_in_source(parent.span)
        && !type_can_carry_pii(cx.typeck_results().expr_ty(parent))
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
