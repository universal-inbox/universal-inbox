// compile-flags: -Zcrate-attr=feature(register_tool) -Zcrate-attr=register_tool(ui_lints) -D ui_lints::integration_enum_eq
#![allow(dead_code)]

trait IntegrationEnum {}

#[derive(Clone, Copy, PartialEq, Debug)]
enum IntegrationProviderKind {
    Github,
    Todoist,
}

impl IntegrationEnum for IntegrationProviderKind {}

#[derive(Clone, PartialEq, Debug)]
enum ThirdPartyItemData {
    LinearIssue { id: u32 },
    TodoistItem(String),
}

impl IntegrationEnum for ThirdPartyItemData {}

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Active,
    Done,
}

struct Connection {
    kind: IntegrationProviderKind,
}

fn parse(_kind: IntegrationProviderKind) -> Status {
    Status::Done
}

fn equal(kind: IntegrationProviderKind) -> bool {
    kind == IntegrationProviderKind::Todoist
}

fn not_equal(kind: IntegrationProviderKind) -> bool {
    kind != IntegrationProviderKind::Todoist
}

fn variant_on_the_left(connection: &Connection) -> bool {
    IntegrationProviderKind::Todoist == connection.kind
}

fn through_a_reference(kind: &IntegrationProviderKind) -> bool {
    kind == &IntegrationProviderKind::Todoist
}

fn in_an_option(kind: Option<IntegrationProviderKind>) -> bool {
    kind == Some(IntegrationProviderKind::Todoist)
}

fn in_a_tuple(kind: IntegrationProviderKind, status: Status) -> bool {
    (kind, status) == (IntegrationProviderKind::Todoist, Status::Active)
}

fn variant_with_data(data: &ThirdPartyItemData, item: String) -> bool {
    *data == ThirdPartyItemData::TodoistItem(item)
}

fn variant_with_fields(data: &ThirdPartyItemData, id: u32) -> bool {
    *data == (ThirdPartyItemData::LinearIssue { id })
}

fn in_an_assert(kind: IntegrationProviderKind) {
    assert!(kind == IntegrationProviderKind::Github);
}

impl IntegrationProviderKind {
    fn through_self(self) -> bool {
        self == Self::Todoist
    }
}

fn two_values(left: &Connection, right: &Connection) -> bool {
    left.kind == right.kind
}

fn two_optional_values(left: Option<IntegrationProviderKind>, right: &Connection) -> bool {
    left == Some(right.kind)
}

fn assert_eq_macro(kind: IntegrationProviderKind) {
    assert_eq!(kind, IntegrationProviderKind::Github);
    assert_ne!(kind, IntegrationProviderKind::Todoist);
}

fn another_enum(status: Status) -> bool {
    status == Status::Active
}

fn variant_given_to_a_function(status: Status) -> bool {
    parse(IntegrationProviderKind::Todoist) == status
}

#[derive(PartialEq)]
struct Source {
    kind: IntegrationProviderKind,
    id: u32,
}

fn in_a_struct(source: &Source, id: u32) -> bool {
    *source
        == (Source {
            kind: IntegrationProviderKind::Todoist,
            id,
        })
}

fn struct_without_a_variant(source: &Source, kind: IntegrationProviderKind) -> bool {
    *source == (Source { kind, id: 1 })
}

fn main() {}
