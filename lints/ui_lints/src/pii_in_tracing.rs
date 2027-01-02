extern crate rustc_ast;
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
use rustc_ast::ast::LitKind;
use rustc_data_structures::fx::{FxHashSet, FxIndexSet};
use rustc_hir::{
    BindingMode, Body, Closure, Expr, ExprKind, HirId, LetExpr, LetStmt, Lit, MatchSource,
    Mutability, Node, Pat, PatKind, QPath, StmtKind, UnOp,
    def::{DefKind, Res},
    def_id::DefId,
    pat_util::EnumerateAndAdjustIterator,
};
use rustc_lint::{LateContext, LateLintPass};
use rustc_middle::ty;
use rustc_span::{Span, Symbol, sym};

rustc_session::declare_tool_lint! {
    /// A value read out of a `Pii` (`Pii::expose`, `Pii::into_inner`) reaches a logging macro, a
    /// span field, an `#[instrument]` field, `Span::record` or `set_attribute`, directly or through
    /// local variables of the same function. That sends personal data to logs and telemetry.
    ///
    /// Out of reach: a value that leaves the function (returned, passed to a helper that logs it), a
    /// struct with a personal field once it is handed to project code or taken apart by a pattern
    /// (`let User { email, .. } = user`, `let (id, email) = pair`), and a write through a cloned handle
    /// to a cell or a lock (`Rc::clone`, `Arc::clone`) once it is read from the original handle.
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
/// `universal_inbox`, `universal_inbox_api` and `universal_inbox_web`.
const PROJECT_CRATE_PREFIX: &str = "universal_inbox";
/// Fields below this depth count as one: writing one of them marks its siblings too.
const MAX_FIELD_DEPTH: usize = 4;

impl<'tcx> LateLintPass<'tcx> for PiiInTracing {
    fn check_body(&mut self, cx: &LateContext<'tcx>, body: &Body<'tcx>) {
        let owner = cx.tcx.hir_body_owner_def_id(body.id());
        if cx.tcx.is_closure_like(owner.to_def_id()) {
            return;
        }
        let tainted = tainted_places(cx, body);
        let mut reported = FxHashSet::default();
        for_each_expr(cx.tcx, body.value, |expr| {
            if is_personal(cx, expr, &tainted)
                && let Some(span) = source_span(expr)
                && reaches_tracing(cx, expr, span)
                && reported.insert(span)
            {
                span_lint_and_help(
                    cx,
                    PII_IN_TRACING,
                    span,
                    "personal data read out of a `Pii` reaches tracing",
                    None,
                    "log an id or a redacted value instead",
                );
            }
            ControlFlow::<()>::Continue(())
        });
    }
}

/// A local, or a field of one: `user.name` is `user` followed by `[name]`.
type Place = (HirId, Vec<Symbol>);

#[derive(Default)]
struct Tainted {
    holding: FxIndexSet<Place>,
    /// The places of `holding` that personal data was written through. Only these change what they
    /// borrow: after `let pair = (&mut address, &mut message)`, a personal `address` makes `pair`
    /// hold personal data, but not `message`.
    written: FxIndexSet<Place>,
}

/// What follows `place` in the places of `places` that are `place` or a field of it.
fn paths_below(places: &FxIndexSet<Place>, (local, path): &Place) -> Vec<Vec<Symbol>> {
    places
        .iter()
        .filter(|(other, _)| other == local)
        .filter_map(|(_, other)| other.strip_prefix(path.as_slice()))
        .map(<[Symbol]>::to_vec)
        .collect()
}

/// The places of `body` (closures included) bound to a value derived from a `Pii` read.
fn tainted_places<'tcx>(cx: &LateContext<'tcx>, body: &Body<'tcx>) -> Tainted {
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
            // `alias = &mut address` changes `alias`, not what it borrowed before.
            if let Some(local) = local_of(lhs) {
                hold(cx, local, rhs, tainted);
                if carries_pii(cx, rhs, tainted) {
                    taint_borrowed(cx, rhs, &[], tainted);
                }
            } else if carries_pii(cx, rhs, tainted) {
                taint_written(cx, lhs, &[], tainted);
            }
            if let Some(assigned) = place_of(cx, lhs) {
                for path in paths_below(&tainted.written, &assigned) {
                    taint_borrowed(cx, rhs, &path, tainted);
                }
            }
        }
        ExprKind::MethodCall(_, receiver, args, _) => {
            taint_from_method(cx, expr, receiver, args, tainted);
            taint_filled_arguments(cx, expr, Some(receiver), args, tainted);
        }
        ExprKind::Call(called, args) => {
            if let Some(closure) = closure_of(cx, called) {
                for (param, arg) in cx.tcx.hir_body(closure.body).params.iter().zip(args) {
                    bind(cx, param.pat, arg, tainted);
                }
            }
            if let [receiver, args @ ..] = args
                && callee(cx, expr).is_some_and(|def_id| is_method(cx, def_id))
            {
                taint_from_method(cx, expr, receiver, args, tainted);
            }
            taint_filled_arguments(cx, expr, None, args, tainted);
        }
        _ => {}
    }
}

/// `receiver.method(args)`, or `Type::method(receiver, args)`.
fn taint_from_method<'tcx>(
    cx: &LateContext<'tcx>,
    call: &'tcx Expr<'tcx>,
    receiver: &'tcx Expr<'tcx>,
    args: &'tcx [Expr<'tcx>],
    tainted: &mut Tainted,
) {
    if args.iter().any(|arg| carries_pii(cx, arg, tainted)) && stores_arguments(cx, call, receiver)
    {
        taint_written(cx, receiver, &[], tainted);
    }
    for arg in args {
        let Some(closure) = closure_of(cx, arg) else {
            continue;
        };
        let mut params = cx.tcx.hir_body(closure.body).params;
        if let ([seed, _], [seeded, items @ ..]) = (args, params)
            && callee(cx, call).is_some_and(|def_id| is_std_named(cx, def_id, &SEEDED_METHODS))
        {
            if returns_binding(cx, closure, seeded.pat) {
                // The accumulator can be made of the items, but a write through it changes the seed.
                hold_pattern(cx, seeded.pat, receiver, tainted);
            } else {
                bind(cx, seeded.pat, receiver, tainted);
            }
            bind(cx, seeded.pat, seed, tainted);
            params = items;
        }
        for param in params {
            bind(cx, param.pat, receiver, tainted);
        }
    }
}

/// `|all, name| { ..; all }`: the closure only gives back the parameter that `pat` binds.
fn returns_binding<'tcx>(cx: &LateContext<'tcx>, closure: &Closure<'tcx>, pat: &Pat<'tcx>) -> bool {
    let PatKind::Binding(_, binding, _, None) = pat.kind else {
        return false;
    };
    let body = cx.tcx.hir_body(closure.body).value;
    let returns_early = for_each_expr(cx.tcx, body, |expr| match expr.kind {
        ExprKind::Ret(_) | ExprKind::Break(_, Some(_)) => ControlFlow::Break(()),
        _ => ControlFlow::Continue(()),
    })
    .is_some();
    !returns_early && local_of(tail_of(body)) == Some(binding)
}

fn tail_of<'tcx>(expr: &'tcx Expr<'tcx>) -> &'tcx Expr<'tcx> {
    match expr.kind {
        ExprKind::Block(block, _) => block.expr.map_or(expr, tail_of),
        ExprKind::DropTemps(tail) => tail_of(tail),
        _ => expr,
    }
}

/// The closure that `expr` is, or that the variable `expr` was declared with.
fn closure_of<'tcx>(cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) -> Option<&'tcx Closure<'tcx>> {
    match expr.kind {
        ExprKind::Closure(closure) => Some(closure),
        ExprKind::AddrOf(_, _, inner) => closure_of(cx, inner),
        _ => match cx.tcx.parent_hir_node(local_of(expr)?) {
            Node::LetStmt(LetStmt {
                init: Some(init), ..
            }) => closure_of(cx, init),
            _ => None,
        },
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
            taint_written(cx, filled, &[], tainted);
        }
    }
}

/// `address.push_str(..)`, `map.entry(1).or_insert(..)`, `cell.set(..)`: a method taking `&mut self`,
/// or a `self` that gives write access to something else, writes its arguments there, unless it only
/// looks them up. Through `&self`, a cell is written by its own methods: those of a trait, such as `eq`,
/// only compare.
fn stores_arguments<'tcx>(
    cx: &LateContext<'tcx>,
    call: &Expr<'tcx>,
    receiver: &Expr<'tcx>,
) -> bool {
    callee(cx, call).is_some_and(|def_id| {
        let sig = cx.tcx.fn_sig(def_id).skip_binder().skip_binder();
        sig.inputs().first().is_some_and(|self_ty| {
            is_mutable_ref(*self_ty)
                || matches!(self_ty.kind(), ty::Adt(_, args) if args.regions().next().is_some())
                || is_std(cx, def_id)
                    && cx.tcx.trait_of_assoc(def_id).is_none()
                    && is_shared_cell(cx, cx.typeck_results().expr_ty_adjusted(receiver))
        }) && !is_std_lookup(cx, def_id)
    })
}

/// `&Cell<_>`, `&OnceLock<_>`, `&AtomicU64`: a shared reference to a type whose methods write through
/// it.
fn is_shared_cell<'tcx>(cx: &LateContext<'tcx>, ty: ty::Ty<'tcx>) -> bool {
    matches!(
        ty.kind(),
        ty::Ref(_, cell, Mutability::Not)
            if matches!(cell.kind(), ty::Adt(adt, _) if is_std(cx, adt.did()))
                && !cell.is_freeze(cx.tcx, cx.typing_env())
    )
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

fn is_project(cx: &LateContext<'_>, def_id: DefId) -> bool {
    def_id.is_local()
        || cx
            .tcx
            .crate_name(def_id.krate)
            .as_str()
            .starts_with(PROJECT_CRATE_PREFIX)
}

fn is_method(cx: &LateContext<'_>, def_id: DefId) -> bool {
    cx.tcx
        .opt_associated_item(def_id)
        .is_some_and(|item| item.is_method())
}

/// Follows `value` into the bindings of `pat`, and a write through one of those bindings back to the
/// places that `value` borrows. The elements of a tuple are followed one by one.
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
    hold_pattern(cx, pat, value, tainted);
    pat.each_binding(|_, local, _, _| {
        if holds_mutable_borrow(cx, cx.typeck_results().node_type(local)) {
            for path in paths_below(&tainted.written, &(local, Vec::new())) {
                // The fields of a part are not the fields of `value`.
                let path = if takes_apart(cx, pat) {
                    Vec::new()
                } else {
                    path
                };
                taint_written(cx, value, &path, tainted);
            }
        }
    });
}

/// A struct that only holds personal data in some fields is not followed into a pattern that takes it
/// apart.
fn hold_pattern<'tcx>(
    cx: &LateContext<'tcx>,
    pat: &'tcx Pat<'tcx>,
    value: &'tcx Expr<'tcx>,
    tainted: &mut Tainted,
) {
    if takes_apart(cx, pat) && personal_fields(cx, value, tainted).is_some() {
        return;
    }
    pat.each_binding(|_, local, _, ident| {
        if written_in_source(ident.span) {
            hold(cx, local, value, tainted);
        }
    });
}

/// `User { id, email }`, unlike `user`, `&user`, `Some(user)` or `Ok(user)`.
fn takes_apart(cx: &LateContext<'_>, pat: &Pat<'_>) -> bool {
    match pat.kind {
        PatKind::Binding(_, _, _, None) => false,
        PatKind::Ref(inner, ..) => takes_apart(cx, inner),
        PatKind::TupleStruct(_, [inner], _)
            if matches!(
                cx.typeck_results().pat_ty(pat).peel_refs().kind(),
                ty::Adt(adt, _) if is_std(cx, adt.did())
            ) =>
        {
            takes_apart(cx, inner)
        }
        _ => true,
    }
}

fn hold<'tcx>(
    cx: &LateContext<'tcx>,
    local: HirId,
    value: &'tcx Expr<'tcx>,
    tainted: &mut Tainted,
) {
    if let Some(fields) = personal_fields(cx, value, tainted) {
        tainted
            .holding
            .extend(fields.into_iter().map(|path| (local, path)));
    } else if can_carry_pii(cx, local) && carries_pii(cx, value, tainted) {
        tainted.holding.insert((local, Vec::new()));
    }
}

/// `[[name]]` for `user`, `&mut user` or `user.clone()` after `user.name = address`. None when
/// `value` is anything else, or holds no personal data, or is personal data as a whole.
fn personal_fields<'tcx>(
    cx: &LateContext<'tcx>,
    value: &'tcx Expr<'tcx>,
    tainted: &Tainted,
) -> Option<Vec<Vec<Symbol>>> {
    if let ExprKind::MethodCall(_, receiver, [], _) = value.kind
        && callee(cx, value).is_some_and(|def_id| is_std_named(cx, def_id, &["clone"]))
    {
        return personal_fields(cx, receiver, tainted);
    }
    let (local, path) = place_of(cx, value)?;
    let is_personal =
        (0..=path.len()).any(|length| tainted.holding.contains(&(local, path[..length].to_vec())));
    let fields = paths_below(&tainted.holding, &(local, path));
    (!is_personal && !fields.is_empty()).then_some(fields)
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
        if is_personal(cx, e, tainted) && !measured_within(cx, e, expr) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_some()
}

/// Whether `expr` itself, not a part of it, reads a `Pii` or a place that holds personal data.
fn is_personal<'tcx>(cx: &LateContext<'tcx>, expr: &Expr<'tcx>, tainted: &Tainted) -> bool {
    is_pii_read(cx, expr)
        || local_of(expr).is_some_and(|local| tainted.holding.contains(&(local, Vec::new())))
        || has_personal_field(cx, expr, tainted)
}

/// `user.name`, or `user` as a whole, after `user.name = address`. Not `user.id`, nor `user` handed to
/// project code, which may only read its id.
fn has_personal_field<'tcx>(cx: &LateContext<'tcx>, expr: &Expr<'tcx>, tainted: &Tainted) -> bool {
    if !matches!(
        expr.kind,
        ExprKind::Path(_) | ExprKind::Field(..) | ExprKind::Index(..)
    ) || is_base_of_place(cx, expr)
    {
        return false;
    }
    place_of(cx, expr).is_some_and(|(local, path)| {
        !tainted.holding.contains(&(local, Vec::new()))
            && tainted.holding.iter().any(|(holder, field)| {
                *holder == local
                    && !field.is_empty()
                    && (path.starts_with(field)
                        || field.starts_with(&path) && !is_handed_to_project(cx, expr))
            })
    })
}

/// Whether `expr` is the `user` of `user.name`, or the `slots` of `slots[0]`.
fn is_base_of_place(cx: &LateContext<'_>, expr: &Expr<'_>) -> bool {
    get_parent_expr(cx, expr).is_some_and(|parent| match parent.kind {
        ExprKind::Field(..) => true,
        ExprKind::Index(base, ..) => base.hir_id == expr.hir_id,
        ExprKind::Unary(UnOp::Deref, _) | ExprKind::AddrOf(..) => is_base_of_place(cx, parent),
        _ => false,
    })
}

/// `save(&user)`, `user.summary()`, or `save(Some(&user))`.
fn is_handed_to_project(cx: &LateContext<'_>, expr: &Expr<'_>) -> bool {
    get_parent_expr(cx, expr).is_some_and(|parent| match parent.kind {
        ExprKind::Unary(UnOp::Deref, _) | ExprKind::AddrOf(..) => is_handed_to_project(cx, parent),
        _ => callee(cx, parent).is_some_and(|def_id| match cx.tcx.def_kind(def_id) {
            DefKind::Ctor(..) if is_std(cx, def_id) => is_handed_to_project(cx, parent),
            DefKind::Fn | DefKind::AssocFn => is_project(cx, def_id),
            _ => false,
        }),
    })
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

/// Taints what a write to the field `path` of `place` changes: `names` for `names[0]`,
/// `names.last_mut().unwrap()` or `&mut names`. An empty `path` is a write to `place` itself.
fn taint_written<'tcx>(
    cx: &LateContext<'tcx>,
    place: &'tcx Expr<'tcx>,
    path: &[Symbol],
    tainted: &mut Tainted,
) {
    match place.kind {
        ExprKind::Unary(UnOp::Deref, inner)
        | ExprKind::AddrOf(_, _, inner)
        | ExprKind::DropTemps(inner) => taint_written(cx, inner, path, tainted),
        ExprKind::Index(base, index, _) => match borrow_slot(cx, base, index) {
            Some(slot) => taint_written(cx, base, &below(slot, path), tainted),
            None => taint_written(cx, base, path, tainted),
        },
        ExprKind::Field(base, field) => {
            if type_can_carry_pii(cx.typeck_results().expr_ty(place)) {
                taint_written(cx, base, &below(field.name, path), tainted);
            }
        }
        ExprKind::Block(block, _) => {
            if let Some(tail) = block.expr {
                taint_written(cx, tail, path, tainted);
            }
        }
        ExprKind::Loop(..) => {
            for_each_expr(cx.tcx, place, |expr| {
                if let ExprKind::Break(target, Some(value)) = expr.kind
                    && target.target_id == Ok(place.hir_id)
                {
                    taint_written(cx, value, path, tainted);
                }
                ControlFlow::<()>::Continue(())
            });
        }
        ExprKind::If(_, then, otherwise) => {
            taint_written(cx, then, path, tainted);
            if let Some(otherwise) = otherwise {
                taint_written(cx, otherwise, path, tainted);
            }
        }
        // `name.lock().await`, which is a `match` on `into_future(name.lock())`
        ExprKind::Match(awaited, _, MatchSource::AwaitDesugar) => {
            if let ExprKind::Call(_, [future]) = awaited.kind
                && let ExprKind::MethodCall(_, receiver, ..) = future.kind
                && holds_guard(cx, cx.typeck_results().expr_ty(place))
            {
                taint_written(cx, receiver, path, tainted);
            }
        }
        ExprKind::Match(_, arms, _) => {
            for arm in arms {
                taint_written(cx, arm.body, path, tainted);
            }
        }
        ExprKind::Tup(values) | ExprKind::Array(values) => {
            let element = path
                .split_first()
                .and_then(|(index, rest)| Some((index.as_str().parse::<usize>().ok()?, rest)));
            match element {
                Some((index, rest)) if index < values.len() => {
                    taint_borrowed(cx, &values[index], rest, tainted);
                }
                _ => {
                    for value in values {
                        taint_borrowed(cx, value, path, tainted);
                    }
                }
            }
        }
        ExprKind::Call(_, values) => {
            let path = if callee(cx, place).is_some_and(|def_id| is_std(cx, def_id)) {
                path
            } else {
                &[]
            };
            for value in values {
                taint_borrowed(cx, value, path, tainted);
            }
        }
        ExprKind::Struct(_, fields, _) => {
            for field in fields {
                match path.split_first() {
                    Some((name, rest)) if *name == field.ident.name => {
                        taint_borrowed(cx, field.expr, rest, tainted);
                    }
                    Some(_) => {}
                    None => taint_borrowed(cx, field.expr, path, tainted),
                }
            }
        }
        ExprKind::MethodCall(_, receiver, ..) if lends_receiver(cx, place, receiver) => {
            // `holder.user_mut()` lends a field whose name is unknown here.
            let path = if callee(cx, place).is_some_and(|def_id| is_project(cx, def_id)) {
                &[]
            } else {
                path
            };
            taint_written(cx, receiver, path, tainted);
        }
        _ => {
            if let Some(local) = local_of(place)
                && can_carry_pii(cx, local)
            {
                // Without a limit, `node = &mut node.next` in a loop would never stop.
                let path = path[..path.len().min(MAX_FIELD_DEPTH)].to_vec();
                tainted.holding.insert((local, path.clone()));
                tainted.written.insert((local, path));
            }
        }
    }
}

/// Taints the places that `value` mutably borrows: `address` for `&mut address`, none for a copy.
fn taint_borrowed<'tcx>(
    cx: &LateContext<'tcx>,
    value: &'tcx Expr<'tcx>,
    path: &[Symbol],
    tainted: &mut Tainted,
) {
    if holds_mutable_borrow(cx, cx.typeck_results().expr_ty(value)) {
        taint_written(cx, value, path, tainted);
    }
}

fn below(field: Symbol, path: &[Symbol]) -> Vec<Symbol> {
    [&[field], path].concat()
}

fn place_of<'tcx>(cx: &LateContext<'tcx>, expr: &Expr<'tcx>) -> Option<Place> {
    match expr.kind {
        ExprKind::Field(base, field) => {
            let (local, mut path) = place_of(cx, base)?;
            path.push(field.name);
            Some((local, path))
        }
        ExprKind::Index(base, index, _) => {
            let (local, mut path) = place_of(cx, base)?;
            path.extend(borrow_slot(cx, base, index));
            Some((local, path))
        }
        ExprKind::Unary(UnOp::Deref, inner)
        | ExprKind::AddrOf(_, _, inner)
        | ExprKind::DropTemps(inner) => place_of(cx, inner),
        _ => local_of(expr).map(|local| (local, Vec::new())),
    }
}

/// `0` for `slots[0]` after `let slots = [&mut address, &mut status]`, whose borrows never move and are
/// each followed on their own. Any other array or index stands for the whole collection.
fn borrow_slot<'tcx>(
    cx: &LateContext<'tcx>,
    base: &Expr<'tcx>,
    index: &Expr<'tcx>,
) -> Option<Symbol> {
    let ty::Array(element, _) = cx.typeck_results().expr_ty(base).peel_refs().kind() else {
        return None;
    };
    let Node::LetStmt(LetStmt {
        pat:
            Pat {
                kind: PatKind::Binding(BindingMode::NONE, ..),
                ..
            },
        init: Some(Expr {
            kind: ExprKind::Array(_),
            ..
        }),
        ..
    }) = cx.tcx.parent_hir_node(local_of(base)?)
    else {
        return None;
    };
    match index.kind {
        ExprKind::Lit(Lit {
            node: LitKind::Int(index, _),
            ..
        }) if holds_mutable_borrow(cx, *element) => Some(Symbol::intern(&index.to_string())),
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
        _ => holds_mutable_borrow(cx, receiver_ty) && holds_mutable_borrow(cx, lent),
    }
}

/// `&mut String`, `*mut String`, `&Cell<u64>`, `Option<&mut String>`, `[&mut String; 2]`, or a type
/// with a lifetime (`Entry<'_, ..>`, `IterMut<'_, _>`), which may hold one.
fn holds_mutable_borrow<'tcx>(cx: &LateContext<'tcx>, ty: ty::Ty<'tcx>) -> bool {
    match ty.kind() {
        ty::Ref(_, _, mutability) => mutability.is_mut() || is_shared_cell(cx, ty),
        ty::RawPtr(_, mutability) => mutability.is_mut(),
        ty::Array(element, _) => holds_mutable_borrow(cx, *element),
        ty::Adt(_, args) => {
            args.regions().next().is_some() || args.types().any(|arg| holds_mutable_borrow(cx, arg))
        }
        ty::Tuple(types) => types
            .iter()
            .any(|element| holds_mutable_borrow(cx, element)),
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

/// `pii.expose()`, `pii.into_inner()`, `Pii::expose(&pii)`, or `Pii::expose` passed by name, on a
/// type named `Pii`.
fn is_pii_read(cx: &LateContext<'_>, expr: &Expr<'_>) -> bool {
    let accessor = match expr.kind {
        ExprKind::Path(ref qpath) if !is_called(cx, expr) => {
            match cx.qpath_res(qpath, expr.hir_id) {
                Res::Def(DefKind::AssocFn, def_id) => Some(def_id),
                _ => None,
            }
        }
        _ => callee(cx, expr),
    };
    accessor.is_some_and(|def_id| is_pii_accessor(cx, def_id))
}

fn is_called(cx: &LateContext<'_>, func: &Expr<'_>) -> bool {
    matches!(
        get_parent_expr(cx, func),
        Some(Expr { kind: ExprKind::Call(called, _), .. }) if called.hir_id == func.hir_id
    )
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
fn reaches_tracing(cx: &LateContext<'_>, expr: &Expr<'_>, written: Span) -> bool {
    let mut child = expr.hir_id;
    for (parent_id, node) in cx.tcx.hir_parent_iter(expr.hir_id) {
        match node {
            Node::Expr(parent) => {
                if logging_macro_takes(cx, parent.span, written)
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

/// Where `expr` is written in the source. `info!(user.email)` rebuilds `user.email` from its names, so
/// only the names keep their place in the source.
fn source_span(expr: &Expr<'_>) -> Option<Span> {
    if written_in_source(expr.span) {
        return Some(expr.span);
    }
    let span = match expr.kind {
        ExprKind::Path(QPath::Resolved(None, path)) => path.segments.last()?.ident.span,
        ExprKind::Field(base, field) => source_span(base)?.to(field.span),
        _ => return None,
    };
    written_in_source(span).then_some(span)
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
