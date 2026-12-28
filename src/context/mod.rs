use std::{
    collections::{HashMap, HashSet},
    fmt,
    str::FromStr,
};

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use strum::{Display, EnumIter, EnumString, IntoStaticStr};
use uuid::Uuid;

use crate::{
    integration_connection::provider::IntegrationProviderKind,
    task::{ProjectId, TaskSummaryWithStatus},
    third_party::integrations::ticktick::is_ticktick_folder_source_id,
    user::UserId,
};

mod attachment;
mod ownership;
mod provider;

pub use attachment::*;
pub use ownership::*;
pub use provider::*;

/// A named place work belongs to. Contexts form a tree and each has exactly one [`Note`].
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, JsonSchema)]
pub struct Context {
    pub id: ContextId,
    pub user_id: UserId,
    pub parent_id: Option<ContextId>,
    pub name: String,
    /// `None`: a UI-owned context, with no upstream. Universal Inbox owns its `name` and `parent_id`.
    pub binding: Option<ContextBinding>,
    pub status: ContextStatus,
    /// `true`: the context mirrors the provider's inbox project, found by the provider's own
    /// flag, never by the name "Inbox". At most one per user and provider.
    pub is_inbox: bool,
    /// Always present: the note is created with the context.
    pub note_id: NoteId,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Context {
    /// Bound to a Todoist project
    pub fn is_todoist_bound(&self) -> bool {
        self.binding
            .as_ref()
            .is_some_and(|binding| binding.provider == IntegrationProviderKind::Todoist)
    }

    /// A task can be created in or moved to it: bound to a Todoist project and `Active` (Todoist
    /// takes no new task in an archived project)
    pub fn is_todoist_destination(&self) -> bool {
        self.is_todoist_bound() && self.status == ContextStatus::Active
    }

    /// Bound to a TickTick folder, which holds lists, never tasks
    pub fn is_ticktick_folder(&self) -> bool {
        self.binding.as_ref().is_some_and(|binding| {
            binding.provider == IntegrationProviderKind::TickTick
                && is_ticktick_folder_source_id(&binding.source_id.0)
        })
    }

    /// Bound to a TickTick list (the inbox included), which holds tasks
    pub fn is_ticktick_list(&self) -> bool {
        self.binding.as_ref().is_some_and(|binding| {
            binding.provider == IntegrationProviderKind::TickTick
                && !is_ticktick_folder_source_id(&binding.source_id.0)
        })
    }

    /// The task manager a task can be created in or moved to through this context: `Active`,
    /// bound to a Todoist project or a TickTick list. `None` for any other context.
    pub fn task_destination_provider(&self) -> Option<IntegrationProviderKind> {
        if self.status != ContextStatus::Active {
            return None;
        }
        if self.is_todoist_bound() {
            Some(IntegrationProviderKind::Todoist)
        } else if self.is_ticktick_list() {
            Some(IntegrationProviderKind::TickTick)
        } else {
            None
        }
    }

    /// The provider that owns the `name` and `parent_id` of the context, if any. A `Tombstoned`
    /// mirrored context keeps it: nothing can rename or move it any more.
    pub fn mirrored_from(&self) -> Option<IntegrationProviderKind> {
        self.binding
            .as_ref()
            .filter(|binding| binding.mirrored)
            .map(|binding| binding.provider)
    }

    /// The provider that owns the children created under the context, if any: a mirrored context
    /// whose upstream project still exists
    fn upstream_parent_of(&self) -> Option<&ContextBinding> {
        self.binding
            .as_ref()
            .filter(|binding| binding.mirrored && self.status != ContextStatus::Tombstoned)
    }
}

/// Link between a context and the upstream project it mirrors. It is made on the provider's
/// `source_id`, never on the project name.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, JsonSchema)]
#[serde(try_from = "ContextBindingData")]
pub struct ContextBinding {
    /// A task service: Todoist or TickTick (see [`ContextBinding::new`])
    pub provider: IntegrationProviderKind,
    /// The provider's project id
    pub source_id: ProjectId,
    /// `true`: the upstream owns the `name` and `parent_id` of the context
    pub mirrored: bool,
}

/// Deserialization shape of [`ContextBinding`], validated through [`ContextBinding::new`]
#[derive(Deserialize, JsonSchema)]
struct ContextBindingData {
    provider: IntegrationProviderKind,
    source_id: ProjectId,
    mirrored: bool,
}

impl TryFrom<ContextBindingData> for ContextBinding {
    type Error = ContextError;

    fn try_from(data: ContextBindingData) -> Result<Self, Self::Error> {
        ContextBinding::new(data.provider, data.source_id, data.mirrored)
    }
}

impl ContextBinding {
    pub fn new(
        provider: IntegrationProviderKind,
        source_id: ProjectId,
        mirrored: bool,
    ) -> Result<Self, ContextError> {
        if !matches!(
            provider,
            IntegrationProviderKind::Todoist | IntegrationProviderKind::TickTick
        ) {
            return Err(ContextError::InvalidBindingProvider(provider));
        }
        if source_id.0.is_empty() {
            return Err(ContextError::EmptyBindingSourceId);
        }

        Ok(Self {
            provider,
            source_id,
            mirrored,
        })
    }
}

#[derive(Debug, PartialEq, Clone, Eq)]
pub enum ContextError {
    InvalidBindingProvider(IntegrationProviderKind),
    EmptyBindingSourceId,
    InvalidStatusChange {
        from: ContextStatus,
        change: ContextStatusChange,
    },
    InvalidNoteBackendKind,
    InvalidAttachmentUrl(String),
}

impl fmt::Display for ContextError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            ContextError::InvalidBindingProvider(provider) => {
                write!(f, "A context cannot be bound to {provider}")
            }
            ContextError::EmptyBindingSourceId => {
                write!(f, "A context binding needs a source id")
            }
            ContextError::InvalidStatusChange { from, change } => {
                write!(f, "A {from} context cannot be changed with {change}")
            }
            ContextError::InvalidNoteBackendKind => {
                write!(f, "An external note backend cannot be of kind Local")
            }
            ContextError::InvalidAttachmentUrl(reason) => {
                write!(f, "An attachment must be an http(s) link: {reason}")
            }
        }
    }
}

impl std::error::Error for ContextError {}

#[derive(
    Debug,
    Serialize,
    Deserialize,
    PartialEq,
    Clone,
    Copy,
    Eq,
    Hash,
    EnumString,
    EnumIter,
    IntoStaticStr,
    Display,
    JsonSchema,
)]
pub enum ContextStatus {
    Active,
    Archived,
    Tombstoned,
}

#[derive(
    Debug,
    Serialize,
    Deserialize,
    PartialEq,
    Clone,
    Copy,
    Eq,
    Hash,
    EnumString,
    EnumIter,
    IntoStaticStr,
    Display,
)]
pub enum ContextStatusChange {
    Archive,
    Unarchive,
    /// The upstream project is gone: the context stays, with everything UI-owned
    Tombstone,
    /// The upstream project came back
    Restore,
}

impl ContextStatus {
    /// The only way to change the status of a context.
    ///
    /// | from       | Archive  | Unarchive | Tombstone  | Restore |
    /// |------------|----------|-----------|------------|---------|
    /// | Active     | Archived | -         | Tombstoned | -       |
    /// | Archived   | -        | Active    | Tombstoned | -       |
    /// | Tombstoned | -        | -         | -          | Active  |
    pub fn apply(self, change: ContextStatusChange) -> Result<ContextStatus, ContextError> {
        match (self, change) {
            (ContextStatus::Active, ContextStatusChange::Archive) => Ok(ContextStatus::Archived),
            (ContextStatus::Archived, ContextStatusChange::Unarchive) => Ok(ContextStatus::Active),
            (ContextStatus::Active | ContextStatus::Archived, ContextStatusChange::Tombstone) => {
                Ok(ContextStatus::Tombstoned)
            }
            (ContextStatus::Tombstoned, ContextStatusChange::Restore) => Ok(ContextStatus::Active),
            (from, change) => Err(ContextError::InvalidStatusChange { from, change }),
        }
    }
}

/// An upstream project as the context mirror sees it: what upstream owns of a mirrored context.
#[derive(Debug, PartialEq, Clone, Eq)]
pub struct MirroredProject {
    pub source_id: ProjectId,
    pub name: String,
    /// The upstream parent project, `None` for a root project
    pub parent_source_id: Option<ProjectId>,
    pub is_archived: bool,
    /// The provider's inbox project
    pub is_inbox: bool,
}

/// Why a project's upstream parent was dropped and the project mirrored at the root
#[derive(Debug, PartialEq, Clone, Copy, Eq)]
pub enum RootedParent {
    /// The parent project is not in the upstream response
    Dangling,
    /// The project is part of a parent cycle
    Cycle,
}

/// The parent `source_id` of each project `source_id`, `None` at the root
pub type MirroredParents = HashMap<ProjectId, Option<ProjectId>>;

/// The parent `source_id` of each project, resolved on `source_id` only, never on a name.
///
/// A parent missing from `projects` or a parent cycle puts the project at the root and is
/// reported in the second value. The order of `projects` does not matter.
pub fn resolve_mirrored_parents(
    projects: &[MirroredProject],
) -> (MirroredParents, Vec<(ProjectId, RootedParent)>) {
    let upstream: HashMap<&ProjectId, Option<&ProjectId>> = projects
        .iter()
        .map(|project| (&project.source_id, project.parent_source_id.as_ref()))
        .collect();
    let mut rooted: Vec<(ProjectId, RootedParent)> = vec![];
    let mut in_cycle: HashSet<&ProjectId> = HashSet::new();
    for project in projects {
        // Walk the ancestors: coming back to a project already on the path closes a cycle
        let mut path: Vec<&ProjectId> = vec![&project.source_id];
        let mut current = &project.source_id;
        while let Some(Some(parent)) = upstream.get(current) {
            if let Some(start) = path.iter().position(|id| id == parent) {
                in_cycle.extend(path[start..].iter().copied());
                break;
            }
            if in_cycle.contains(parent) {
                break;
            }
            path.push(parent);
            current = parent;
        }
    }

    let parents = projects
        .iter()
        .map(|project| {
            let parent = match &project.parent_source_id {
                _ if in_cycle.contains(&project.source_id) => {
                    rooted.push((project.source_id.clone(), RootedParent::Cycle));
                    None
                }
                Some(parent) if !upstream.contains_key(parent) => {
                    rooted.push((project.source_id.clone(), RootedParent::Dangling));
                    None
                }
                parent => parent.clone(),
            };
            (project.source_id.clone(), parent)
        })
        .collect();
    (parents, rooted)
}

/// A context as a reader sees it: its name, where it sits in the tree, its status.
///
/// The name is display only: nothing binds on it, a task or a default is bound on `id`.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, JsonSchema)]
pub struct ContextSummary {
    pub id: ContextId,
    pub name: String,
    /// The names from the root context down to this one (included)
    pub path: Vec<String>,
    pub status: ContextStatus,
    pub is_inbox: bool,
    /// The provider that owns the name and the parent of the context, which are then read-only
    /// in Universal Inbox. `None`: Universal Inbox owns both.
    pub mirrored_from: Option<IntegrationProviderKind>,
}

impl ContextSummary {
    /// The path joined with the ` / ` separator: `Work / Clients / Acme`
    pub fn display_path(&self) -> String {
        self.path.join(CONTEXT_PATH_SEPARATOR)
    }
}

pub const CONTEXT_PATH_SEPARATOR: &str = " / ";

/// The summary of each context of `contexts`, with its path computed from the parents found in
/// `contexts`. A parent missing from `contexts` ends the path; a parent cycle (which the tree
/// writers prevent) is cut where it closes.
pub fn summarize_contexts(contexts: &[Context]) -> HashMap<ContextId, ContextSummary> {
    let by_id: HashMap<ContextId, &Context> = contexts.iter().map(|c| (c.id, c)).collect();
    contexts
        .iter()
        .map(|context| {
            let mut path = vec![context.name.clone()];
            let mut seen: HashSet<ContextId> = HashSet::from([context.id]);
            let mut current = context;
            while let Some(parent) = current.parent_id.and_then(|id| by_id.get(&id).copied())
                && seen.insert(parent.id)
            {
                path.push(parent.name.clone());
                current = parent;
            }
            path.reverse();
            (
                context.id,
                ContextSummary {
                    id: context.id,
                    name: context.name.clone(),
                    path,
                    status: context.status,
                    is_inbox: context.is_inbox,
                    mirrored_from: context.mirrored_from(),
                },
            )
        })
        .collect()
}

/// A context in the tree, with what a client may write to it and what it holds
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, JsonSchema)]
pub struct ContextNode {
    #[serde(flatten)]
    pub context: Context,
    #[serde(flatten)]
    pub capabilities: ContextCapabilities,
    #[serde(flatten)]
    pub counts: ContextCounts,
}

/// What a context holds itself, not counting its child contexts
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Copy, Eq, Default, JsonSchema)]
pub struct ContextCounts {
    pub attachment_count: usize,
    pub active_task_count: usize,
}

/// A context with everything it holds
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, JsonSchema)]
pub struct ContextDetail {
    #[serde(flatten)]
    pub node: ContextNode,
    pub attachments: Vec<Attachment>,
    /// Its active tasks
    pub tasks: Vec<TaskSummaryWithStatus>,
    pub note: Note,
}

/// A context found by a search, with what a client may write to it
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq)]
pub struct ContextSearchResult {
    #[serde(flatten)]
    pub summary: ContextSummary,
    #[serde(flatten)]
    pub capabilities: ContextCapabilities,
}

/// What a search of contexts is for
#[derive(
    Debug,
    Serialize,
    Deserialize,
    PartialEq,
    Clone,
    Copy,
    Eq,
    Default,
    EnumString,
    EnumIter,
    IntoStaticStr,
    Display,
)]
#[serde(rename_all = "snake_case")]
pub enum ContextSearchPurpose {
    /// Picking where a task goes: only the contexts a task can be created in
    #[default]
    Destination,
    /// Going to a context: every context, task destination or not
    Navigate,
}

/// The contexts of `contexts` with `status` (`None`: every one), each with the ancestors it has in
/// `contexts`, whatever their status, so that every `parent_id` of the tree is in the tree. The
/// order of `contexts` is kept. A context missing from `counts` holds nothing.
pub fn context_tree(
    contexts: &[Context],
    status: Option<ContextStatus>,
    counts: &HashMap<ContextId, ContextCounts>,
) -> Vec<ContextNode> {
    let by_id: HashMap<ContextId, &Context> = contexts.iter().map(|c| (c.id, c)).collect();
    let parent_of = |context: &Context| context.parent_id.and_then(|id| by_id.get(&id).copied());
    let mut kept: HashSet<ContextId> = HashSet::new();
    for context in contexts
        .iter()
        .filter(|context| status.is_none_or(|status| context.status == status))
    {
        let mut current = Some(context);
        while let Some(context) = current
            && kept.insert(context.id)
        {
            current = parent_of(context);
        }
    }
    contexts
        .iter()
        .filter(|context| kept.contains(&context.id))
        .map(|context| ContextNode {
            context: context.clone(),
            capabilities: context_capabilities(context, parent_of(context)),
            counts: counts.get(&context.id).copied().unwrap_or_default(),
        })
        .collect()
}

/// The markdown note of a context. Universal Inbox owns its body.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, JsonSchema)]
pub struct Note {
    pub id: NoteId,
    pub context_id: ContextId,
    pub body: String,
    pub backend: NoteBackend,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, JsonSchema)]
#[serde(tag = "type", content = "content")]
pub enum NoteBackend {
    Local,
    External(NoteBackendBinding),
}

/// Where an external note lives. Opaque to the storage so that adding a backend needs no migration.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, JsonSchema)]
#[serde(try_from = "NoteBackendBindingData")]
pub struct NoteBackendBinding {
    kind: String,
    binding: serde_json::Value,
}

/// Deserialization shape of [`NoteBackendBinding`], validated through [`NoteBackendBinding::new`]
#[derive(Deserialize, JsonSchema)]
struct NoteBackendBindingData {
    kind: String,
    binding: serde_json::Value,
}

impl TryFrom<NoteBackendBindingData> for NoteBackendBinding {
    type Error = ContextError;

    fn try_from(data: NoteBackendBindingData) -> Result<Self, Self::Error> {
        NoteBackendBinding::new(data.kind, data.binding)
    }
}

impl NoteBackendBinding {
    pub fn new(kind: String, binding: serde_json::Value) -> Result<Self, ContextError> {
        if kind == NOTE_BACKEND_LOCAL {
            return Err(ContextError::InvalidNoteBackendKind);
        }
        Ok(Self { kind, binding })
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    pub fn binding(&self) -> &serde_json::Value {
        &self.binding
    }
}

/// Value of `note.backend_kind` for a local note
pub const NOTE_BACKEND_LOCAL: &str = "Local";

/// 1 MiB: the body is encrypted and loaded whole, so it is bounded
pub const NOTE_BODY_MAX_BYTES: usize = 1024 * 1024;

macro_rules! uuid_newtype {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Serialize, Deserialize, PartialEq, Copy, Clone, Eq, Hash, JsonSchema)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }

        impl From<Uuid> for $name {
            fn from(uuid: Uuid) -> Self {
                Self(uuid)
            }
        }

        impl From<$name> for Uuid {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;

            fn from_str(uuid: &str) -> Result<Self, Self::Err> {
                Ok(Self(Uuid::parse_str(uuid)?))
            }
        }
    };
}

uuid_newtype!(ContextId);
uuid_newtype!(NoteId);
uuid_newtype!(AttachmentId);

#[cfg(test)]
mod tests {
    use super::*;

    mod status {
        use super::*;
        use rstest::*;

        const STATUSES: [ContextStatus; 3] = [
            ContextStatus::Active,
            ContextStatus::Archived,
            ContextStatus::Tombstoned,
        ];
        const CHANGES: [ContextStatusChange; 4] = [
            ContextStatusChange::Archive,
            ContextStatusChange::Unarchive,
            ContextStatusChange::Tombstone,
            ContextStatusChange::Restore,
        ];

        #[rstest]
        #[case(
            ContextStatus::Active,
            ContextStatusChange::Archive,
            ContextStatus::Archived
        )]
        #[case(
            ContextStatus::Active,
            ContextStatusChange::Tombstone,
            ContextStatus::Tombstoned
        )]
        #[case(
            ContextStatus::Archived,
            ContextStatusChange::Unarchive,
            ContextStatus::Active
        )]
        #[case(
            ContextStatus::Archived,
            ContextStatusChange::Tombstone,
            ContextStatus::Tombstoned
        )]
        #[case(
            ContextStatus::Tombstoned,
            ContextStatusChange::Restore,
            ContextStatus::Active
        )]
        fn test_valid_transitions(
            #[case] from: ContextStatus,
            #[case] change: ContextStatusChange,
            #[case] expected: ContextStatus,
        ) {
            assert_eq!(from.apply(change), Ok(expected));
        }

        #[test]
        fn test_every_status_is_reachable_and_leavable() {
            for status in STATUSES {
                let reachable = STATUSES
                    .iter()
                    .any(|from| CHANGES.iter().any(|c| from.apply(*c) == Ok(status)));
                let leavable = CHANGES
                    .iter()
                    .any(|c| status.apply(*c).is_ok_and(|to| to != status));
                assert!(reachable, "{status} is not reachable");
                assert!(leavable, "{status} cannot be left");
            }
        }

        #[test]
        fn test_every_other_change_is_rejected() {
            let valid = [
                (ContextStatus::Active, ContextStatusChange::Archive),
                (ContextStatus::Active, ContextStatusChange::Tombstone),
                (ContextStatus::Archived, ContextStatusChange::Unarchive),
                (ContextStatus::Archived, ContextStatusChange::Tombstone),
                (ContextStatus::Tombstoned, ContextStatusChange::Restore),
            ];
            for from in STATUSES {
                for change in CHANGES {
                    if !valid.contains(&(from, change)) {
                        assert_eq!(
                            from.apply(change),
                            Err(ContextError::InvalidStatusChange { from, change })
                        );
                    }
                }
            }
        }
    }

    mod binding {
        use super::*;
        use rstest::*;

        #[rstest]
        #[case(IntegrationProviderKind::Todoist)]
        #[case(IntegrationProviderKind::TickTick)]
        fn test_task_services_can_be_bound(#[case] provider: IntegrationProviderKind) {
            let binding = ContextBinding::new(provider, "6Q4fGPwp957gjxwr".into(), true).unwrap();
            assert_eq!(binding.provider, provider);
            assert_eq!(binding.source_id, ProjectId("6Q4fGPwp957gjxwr".to_string()));
            assert!(binding.mirrored);
        }

        #[rstest]
        #[case(IntegrationProviderKind::Github)]
        #[case(IntegrationProviderKind::Slack)]
        #[case(IntegrationProviderKind::Linear)]
        fn test_other_providers_cannot_be_bound(#[case] provider: IntegrationProviderKind) {
            assert_eq!(
                ContextBinding::new(provider, "1".into(), false),
                Err(ContextError::InvalidBindingProvider(provider))
            );
        }

        #[test]
        fn test_empty_source_id_is_rejected() {
            assert_eq!(
                ContextBinding::new(IntegrationProviderKind::Todoist, "".into(), false),
                Err(ContextError::EmptyBindingSourceId)
            );
        }
    }

    #[test]
    fn test_deserialization_goes_through_the_validated_constructors() {
        assert!(
            serde_json::from_value::<ContextBinding>(
                serde_json::json!({ "provider": "Github", "source_id": "1", "mirrored": true })
            )
            .is_err()
        );
        assert!(
            serde_json::from_value::<NoteBackendBinding>(
                serde_json::json!({ "kind": "Local", "binding": {} })
            )
            .is_err()
        );
        let binding =
            ContextBinding::new(IntegrationProviderKind::Todoist, "1".into(), true).unwrap();
        let round_trip: ContextBinding =
            serde_json::from_value(serde_json::to_value(&binding).unwrap()).unwrap();
        assert_eq!(round_trip, binding);
    }

    #[test]
    fn test_external_note_backend_cannot_be_local() {
        assert_eq!(
            NoteBackendBinding::new("Local".to_string(), serde_json::json!({})),
            Err(ContextError::InvalidNoteBackendKind)
        );
        assert!(NoteBackendBinding::new("Obsidian".to_string(), serde_json::json!({})).is_ok());
    }

    mod mirrored_parents {
        use super::*;

        fn project(source_id: &str, parent: Option<&str>) -> MirroredProject {
            MirroredProject {
                source_id: ProjectId(source_id.to_string()),
                name: source_id.to_string(),
                parent_source_id: parent.map(|id| ProjectId(id.to_string())),
                is_archived: false,
                is_inbox: false,
            }
        }

        fn parent_of(
            parents: &HashMap<ProjectId, Option<ProjectId>>,
            source_id: &str,
        ) -> Option<String> {
            parents[&ProjectId(source_id.to_string())]
                .as_ref()
                .map(|id| id.0.clone())
        }

        #[test]
        fn test_a_tree_resolves_in_any_order() {
            let mut projects = vec![
                project("A", None),
                project("B", Some("A")),
                project("C", Some("B")),
                project("D", Some("C")),
            ];
            let (parents, rooted) = resolve_mirrored_parents(&projects);
            projects.reverse();
            let (reversed, _) = resolve_mirrored_parents(&projects);

            assert_eq!(parents, reversed);
            assert_eq!(parent_of(&parents, "A"), None);
            assert_eq!(parent_of(&parents, "B"), Some("A".to_string()));
            assert_eq!(parent_of(&parents, "D"), Some("C".to_string()));
            assert!(rooted.is_empty());
        }

        #[test]
        fn test_cycles_and_dangling_parents_go_to_the_root() {
            let projects = vec![
                project("X", Some("Y")),
                project("Y", Some("X")),
                project("S", Some("S")),
                project("Z", Some("X")),
                project("O", Some("gone")),
            ];
            let (parents, mut rooted) = resolve_mirrored_parents(&projects);
            rooted.sort_by(|a, b| a.0.0.cmp(&b.0.0));

            assert_eq!(parent_of(&parents, "X"), None);
            assert_eq!(parent_of(&parents, "Y"), None);
            assert_eq!(parent_of(&parents, "S"), None);
            // Under a cycle member, not in the cycle
            assert_eq!(parent_of(&parents, "Z"), Some("X".to_string()));
            assert_eq!(parent_of(&parents, "O"), None);
            assert_eq!(
                rooted,
                vec![
                    (ProjectId("O".to_string()), RootedParent::Dangling),
                    (ProjectId("S".to_string()), RootedParent::Cycle),
                    (ProjectId("X".to_string()), RootedParent::Cycle),
                    (ProjectId("Y".to_string()), RootedParent::Cycle),
                ]
            );
        }
    }

    mod tree {
        use super::*;

        fn context(name: &str, parent: Option<&Context>, status: ContextStatus) -> Context {
            let now = Utc::now();
            Context {
                id: ContextId(Uuid::new_v4()),
                user_id: UserId(Uuid::new_v4()),
                parent_id: parent.map(|parent| parent.id),
                name: name.to_string(),
                binding: None,
                status,
                is_inbox: false,
                note_id: NoteId(Uuid::new_v4()),
                created_at: now,
                updated_at: now,
            }
        }

        fn names(nodes: &[ContextNode]) -> Vec<&str> {
            nodes
                .iter()
                .map(|node| node.context.name.as_str())
                .collect()
        }

        #[test]
        fn test_a_status_filter_keeps_the_ancestors_of_what_it_finds() {
            let old = context("Old", None, ContextStatus::Archived);
            let kept = context("Kept", Some(&old), ContextStatus::Active);
            let gone = context("Gone", Some(&old), ContextStatus::Tombstoned);
            let home = context("Home", None, ContextStatus::Active);
            let contexts = vec![old, kept, gone, home];

            let tree = context_tree(&contexts, Some(ContextStatus::Active), &HashMap::new());

            assert_eq!(names(&tree), vec!["Old", "Kept", "Home"]);
            let ids: HashSet<ContextId> = tree.iter().map(|node| node.context.id).collect();
            assert!(
                tree.iter()
                    .filter_map(|node| node.context.parent_id)
                    .all(|parent_id| ids.contains(&parent_id))
            );
        }

        #[test]
        fn test_no_filter_keeps_every_context() {
            let old = context("Old", None, ContextStatus::Archived);
            let kept = context("Kept", Some(&old), ContextStatus::Active);
            let contexts = vec![old, kept];

            assert_eq!(
                names(&context_tree(&contexts, None, &HashMap::new())),
                vec!["Old", "Kept"]
            );
        }

        #[test]
        fn test_a_parent_cycle_ends_the_walk() {
            let mut a = context("A", None, ContextStatus::Active);
            let b = context("B", Some(&a), ContextStatus::Active);
            a.parent_id = Some(b.id);
            let contexts = vec![a, b];

            assert_eq!(
                names(&context_tree(
                    &contexts,
                    Some(ContextStatus::Active),
                    &HashMap::new()
                )),
                vec!["A", "B"]
            );
        }
    }
}
