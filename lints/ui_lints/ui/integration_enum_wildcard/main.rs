// compile-flags: -Zcrate-attr=feature(register_tool) -Zcrate-attr=register_tool(ui_lints) -D ui_lints::integration_enum_wildcard
#![allow(dead_code)]

trait IntegrationEnum {}

#[derive(Clone, Copy, PartialEq, Debug)]
enum IntegrationProviderKind {
    Github,
    Linear,
    Todoist,
}

impl IntegrationEnum for IntegrationProviderKind {}

#[derive(Clone, PartialEq, Debug)]
enum ThirdPartyItemData {
    GithubNotification(u32),
    LinearIssue { id: u32 },
    TodoistItem(String),
}

impl IntegrationEnum for ThirdPartyItemData {}

#[derive(Clone, Copy)]
enum Status {
    Active,
    Done,
    Deleted,
}

struct Connection {
    kind: IntegrationProviderKind,
    status: Status,
}

fn wildcard(kind: IntegrationProviderKind) -> bool {
    match kind {
        IntegrationProviderKind::Todoist => true,
        _ => false,
    }
}

fn wildcard_on_a_reference(kind: &IntegrationProviderKind) -> bool {
    match kind {
        IntegrationProviderKind::Todoist => true,
        _ => false,
    }
}

fn catch_all_name(kind: IntegrationProviderKind) -> String {
    match kind {
        IntegrationProviderKind::Todoist => String::new(),
        other => format!("{other:?}"),
    }
}

fn guarded_catch_all(kind: IntegrationProviderKind, enabled: bool) -> bool {
    match kind {
        _ if enabled => true,
        IntegrationProviderKind::Github => true,
        IntegrationProviderKind::Linear | IntegrationProviderKind::Todoist => false,
    }
}

fn wildcard_on_variants_with_data(data: &ThirdPartyItemData) -> Option<u32> {
    match data {
        ThirdPartyItemData::LinearIssue { id } => Some(*id),
        _ => None,
    }
}

fn matches_macro(kind: IntegrationProviderKind) -> bool {
    matches!(
        kind,
        IntegrationProviderKind::Github | IntegrationProviderKind::Linear
    )
}

fn in_an_option(kind: Option<IntegrationProviderKind>) -> bool {
    match kind {
        Some(IntegrationProviderKind::Todoist) => true,
        Some(_) => false,
        None => false,
    }
}

fn in_a_tuple(kind: IntegrationProviderKind, status: Status) -> bool {
    match (kind, status) {
        (IntegrationProviderKind::Todoist, Status::Active) => true,
        (_, Status::Done) => true,
        _ => false,
    }
}

fn in_a_struct(connection: &Connection) -> bool {
    match connection {
        Connection {
            kind: IntegrationProviderKind::Todoist,
            ..
        } => true,
        _ => false,
    }
}

fn let_else(data: ThirdPartyItemData) -> Result<String, ()> {
    let ThirdPartyItemData::TodoistItem(item) = data else {
        return Err(());
    };
    Ok(item)
}

fn every_variant(kind: IntegrationProviderKind) -> bool {
    match kind {
        IntegrationProviderKind::Todoist => true,
        IntegrationProviderKind::Github | IntegrationProviderKind::Linear => false,
    }
}

fn named_group(kind: IntegrationProviderKind) -> String {
    match kind {
        IntegrationProviderKind::Todoist => String::new(),
        other @ (IntegrationProviderKind::Github | IntegrationProviderKind::Linear) => {
            format!("{other:?}")
        }
    }
}

fn wildcard_on_the_data(data: &ThirdPartyItemData) -> bool {
    match data {
        ThirdPartyItemData::GithubNotification(_) => true,
        ThirdPartyItemData::LinearIssue { id: _ } => false,
        ThirdPartyItemData::TodoistItem(_) => false,
    }
}

fn wildcard_beside_every_variant(kind: IntegrationProviderKind, status: Status) -> bool {
    match (kind, status) {
        (IntegrationProviderKind::Todoist, _) => true,
        (IntegrationProviderKind::Github | IntegrationProviderKind::Linear, _) => false,
    }
}

fn wildcard_on_another_enum(status: Status) -> bool {
    match status {
        Status::Active => true,
        _ => false,
    }
}

fn option_without_a_variant(kind: Option<IntegrationProviderKind>) -> bool {
    match kind {
        Some(_) => true,
        None => false,
    }
}

type Kind = IntegrationProviderKind;

fn through_a_type_alias(kind: Option<Kind>) -> bool {
    match kind {
        Some(Kind::Todoist) => true,
        Some(_) => false,
        None => false,
    }
}

fn main() {}
