extern crate rustc_hir;
extern crate rustc_lint;
extern crate rustc_middle;

use clippy_utils::ty::implements_trait;
use rustc_hir::def_id::DefId;
use rustc_lint::LateContext;
use rustc_middle::ty::{self, Ty};

const MARKER_TRAIT: &str = "IntegrationEnum";

/// The `IntegrationEnum` trait seen from the crate being checked, if it sees one.
#[derive(Default)]
pub struct Marker(Option<DefId>);

impl Marker {
    pub fn find(cx: &LateContext<'_>) -> Self {
        Self(
            cx.tcx
                .visible_traits()
                .find(|def_id| cx.tcx.item_name(*def_id).as_str() == MARKER_TRAIT),
        )
    }

    pub fn is_on<'tcx>(&self, cx: &LateContext<'tcx>, ty: Ty<'tcx>) -> bool {
        let ty = ty.peel_refs();
        matches!(ty.kind(), ty::Adt(..))
            && self
                .0
                .is_some_and(|marker| implements_trait(cx, ty, marker, &[]))
    }

    /// Like `is_on`, and also looks inside tuples and `Option`.
    pub fn is_within<'tcx>(&self, cx: &LateContext<'tcx>, ty: Ty<'tcx>) -> bool {
        let ty = ty.peel_refs();
        match ty.kind() {
            ty::Tuple(items) => items.iter().any(|item| self.is_within(cx, item)),
            ty::Adt(adt, args) if cx.tcx.lang_items().option_type() == Some(adt.did()) => {
                args.types().any(|item| self.is_within(cx, item))
            }
            _ => self.is_on(cx, ty),
        }
    }
}
