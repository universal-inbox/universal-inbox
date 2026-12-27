//! Who owns the name and the parent of a context, and so which writes Universal Inbox accepts:
//! the provider owns those of a mirrored context, Universal Inbox those of every other one.

use std::{
    collections::{HashMap, HashSet},
    fmt,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Context, ContextId, ContextStatus};
use crate::{integration_connection::provider::IntegrationProviderKind, task::ProjectId};

/// Where a new context is created, decided by its parent
#[derive(Debug, PartialEq, Clone, Eq)]
pub enum ContextCreation {
    /// In Universal Inbox only: unbound, no provider is called
    Local,
    /// In the provider first, under `parent_source_id` (`None`: at the root), then bound to the
    /// project it returns
    Upstream {
        provider: UpstreamProvider,
        parent_source_id: Option<ProjectId>,
    },
}

/// A provider Universal Inbox creates projects in
#[derive(Debug, PartialEq, Clone, Copy, Eq)]
pub enum UpstreamProvider {
    Todoist,
    TickTick,
}

impl From<UpstreamProvider> for IntegrationProviderKind {
    fn from(provider: UpstreamProvider) -> Self {
        match provider {
            UpstreamProvider::Todoist => IntegrationProviderKind::Todoist,
            UpstreamProvider::TickTick => IntegrationProviderKind::TickTick,
        }
    }
}

impl UpstreamProvider {
    pub fn of(provider: IntegrationProviderKind) -> Option<Self> {
        match provider {
            IntegrationProviderKind::Todoist => Some(UpstreamProvider::Todoist),
            IntegrationProviderKind::TickTick => Some(UpstreamProvider::TickTick),
            _ => None,
        }
    }
}

/// Why a provider could not create a project
#[derive(Debug, PartialEq, Clone, Copy, Eq)]
pub enum UpstreamCreationFailure {
    /// Any failure the provider does not tell apart
    Unknown,
    /// TickTick answered a list creation with its unspecific server error, which is what it
    /// answers once the plan's list limit is reached. The limit depends on the plan: it is never
    /// assumed.
    ListLimitReachedMaybe,
}

/// The message shown when `provider` could not create the project `name`: nothing was stored
pub fn upstream_creation_failed_message(
    name: &str,
    provider: UpstreamProvider,
    failure: UpstreamCreationFailure,
) -> String {
    let provider = IntegrationProviderKind::from(provider);
    match failure {
        UpstreamCreationFailure::Unknown => format!(
            "Couldn’t create ‘{name}’ in {provider}, so nothing was created here. Please try again."
        ),
        UpstreamCreationFailure::ListLimitReachedMaybe => format!(
            "Couldn’t create ‘{name}’ in {provider}, so nothing was created here. Your \
             {provider} plan may have reached its list limit: if so, remove a list in \
             {provider} first. Otherwise, please try again."
        ),
    }
}

/// A write to a context refused by its ownership. The message is shown to the user as is.
#[derive(Debug, PartialEq, Clone, Eq)]
pub enum ContextWriteError {
    MirroredName {
        name: String,
        provider: IntegrationProviderKind,
    },
    MirroredParent {
        name: String,
        provider: IntegrationProviderKind,
    },
    ArchivedMirroredParent {
        parent: String,
        provider: IntegrationProviderKind,
    },
    ArchivedParent {
        parent: String,
    },
    LocalUnderMirroredParent {
        name: String,
        parent: String,
        provider: IntegrationProviderKind,
    },
    UpstreamCreationUnsupported {
        parent: String,
        provider: IntegrationProviderKind,
    },
    ParentIsSelf {
        name: String,
    },
    ParentIsDescendant {
        name: String,
        parent: String,
    },
    /// TickTick lists do not nest. `folder`: the folder holding the list, if any.
    UnderTickTickList {
        list: String,
        folder: Option<String>,
    },
    TickTickFolderUnderParent {
        parent: String,
    },
    TickTickFolderWithoutTickTick,
    SyncedArchive {
        name: String,
        provider: IntegrationProviderKind,
    },
    NotTombstoned {
        name: String,
    },
}

impl fmt::Display for ContextWriteError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            ContextWriteError::MirroredName { name, provider } => write!(
                f,
                "‘{name}’ is synced from {provider}, which owns its name. Rename it in {provider} \
                 and the new name will show here after the next sync."
            ),
            ContextWriteError::MirroredParent { name, provider } => write!(
                f,
                "‘{name}’ is synced from {provider}, which owns where it sits. Move it in \
                 {provider} and the change will show here after the next sync."
            ),
            ContextWriteError::ArchivedMirroredParent { parent, provider } => write!(
                f,
                "‘{parent}’ is archived in {provider}, so nothing can be added under it. \
                 Unarchive it in {provider} first, or choose another parent."
            ),
            ContextWriteError::ArchivedParent { parent } => write!(
                f,
                "‘{parent}’ is archived, so nothing can be added under it. Choose another parent."
            ),
            ContextWriteError::LocalUnderMirroredParent {
                name,
                parent,
                provider,
            } => write!(
                f,
                "‘{name}’ exists only in Universal Inbox and can’t be moved under ‘{parent}’, \
                 which is synced from {provider}. Create a new project under ‘{parent}’ instead \
                 and it will be added to {provider} too."
            ),
            ContextWriteError::UpstreamCreationUnsupported { parent, provider } => write!(
                f,
                "‘{parent}’ is synced from {provider}, and Universal Inbox can’t add projects to \
                 {provider} yet. Create the project under ‘{parent}’ in {provider} and it will \
                 show here after the next sync."
            ),
            ContextWriteError::ParentIsSelf { name } => write!(
                f,
                "‘{name}’ can’t be moved under itself. Choose another parent."
            ),
            ContextWriteError::ParentIsDescendant { name, parent } => write!(
                f,
                "‘{name}’ can’t be moved under ‘{parent}’, because ‘{parent}’ is inside it. \
                 Choose another parent."
            ),
            ContextWriteError::UnderTickTickList {
                list,
                folder: Some(folder),
            } => write!(
                f,
                "‘{list}’ is a TickTick list, and TickTick lists can’t hold other lists. Create \
                 the new list under its folder ‘{folder}’ instead."
            ),
            ContextWriteError::UnderTickTickList { list, folder: None } => write!(
                f,
                "‘{list}’ is a TickTick list, and TickTick lists can’t hold other lists. Create \
                 a TickTick folder at the root first and the new list under it, or create the \
                 list in TickTick and it will show here after the next sync."
            ),
            ContextWriteError::TickTickFolderUnderParent { parent } => write!(
                f,
                "TickTick folders sit at the root only, so a folder can’t be created under \
                 ‘{parent}’. Create the folder at the root instead."
            ),
            ContextWriteError::TickTickFolderWithoutTickTick => write!(
                f,
                "Folders are TickTick folders, and TickTick isn’t your context provider. Create \
                 a context instead."
            ),
            ContextWriteError::SyncedArchive { name, provider } => write!(
                f,
                "‘{name}’ is synced from {provider}, which owns whether it is archived. Archive \
                 or unarchive it in {provider} and the change will show here after the next sync."
            ),
            ContextWriteError::NotTombstoned { name } => write!(
                f,
                "‘{name}’ is not a deleted project, so there is nothing to keep as a local project."
            ),
        }
    }
}

impl std::error::Error for ContextWriteError {}

/// Where a context is created under `parent` (`None`: at the root): the provider owns the
/// children of a mirrored parent, and the `context_provider` the root, when there is one. An
/// archived parent takes no child, and a TickTick list none either: TickTick lists only sit in
/// folders. `parent_of_parent` names the folder holding such a list.
pub fn plan_context_creation(
    parent: Option<&Context>,
    parent_of_parent: Option<&Context>,
    context_provider: Option<UpstreamProvider>,
) -> Result<ContextCreation, ContextWriteError> {
    let Some(parent) = parent else {
        return Ok(match context_provider {
            Some(provider) => ContextCreation::Upstream {
                provider,
                parent_source_id: None,
            },
            None => ContextCreation::Local,
        });
    };
    let upstream = parent.upstream_parent_of();
    if parent.status == ContextStatus::Archived {
        return Err(match upstream {
            Some(binding) => ContextWriteError::ArchivedMirroredParent {
                parent: parent.name.clone(),
                provider: binding.provider,
            },
            None => ContextWriteError::ArchivedParent {
                parent: parent.name.clone(),
            },
        });
    }
    let Some(binding) = upstream else {
        return Ok(ContextCreation::Local);
    };
    if parent.is_ticktick_list() {
        return Err(ContextWriteError::UnderTickTickList {
            list: parent.name.clone(),
            folder: parent_of_parent
                .filter(|folder| folder.is_ticktick_folder())
                .map(|folder| folder.name.clone()),
        });
    }
    match UpstreamProvider::of(binding.provider) {
        Some(provider) => Ok(ContextCreation::Upstream {
            provider,
            parent_source_id: Some(binding.source_id.clone()),
        }),
        None => Err(ContextWriteError::UpstreamCreationUnsupported {
            parent: parent.name.clone(),
            provider: binding.provider,
        }),
    }
}

/// Where a TickTick folder is created: TickTick folders hold lists and sit at the root only, so
/// only at the root, and only when TickTick is the `context_provider`.
pub fn plan_ticktick_folder_creation(
    parent: Option<&Context>,
    context_provider: Option<UpstreamProvider>,
) -> Result<(), ContextWriteError> {
    if let Some(parent) = parent {
        return Err(ContextWriteError::TickTickFolderUnderParent {
            parent: parent.name.clone(),
        });
    }
    match context_provider {
        Some(UpstreamProvider::TickTick) => Ok(()),
        _ => Err(ContextWriteError::TickTickFolderWithoutTickTick),
    }
}

/// Rename `context` to `name`: only Universal Inbox's own contexts can be. Keeping the name is
/// not a write.
pub fn check_context_rename(context: &Context, name: &str) -> Result<(), ContextWriteError> {
    match context.mirrored_from() {
        Some(provider) if context.name != name => Err(ContextWriteError::MirroredName {
            name: context.name.clone(),
            provider,
        }),
        _ => Ok(()),
    }
}

/// Move `context` under `new_parent` (`None`: to the root). Only Universal Inbox's own contexts
/// can move, never under a parent the provider owns the children of, an archived one, or one of
/// their own descendants. `contexts` holds the ancestors of `new_parent`. Keeping the parent is
/// not a write.
pub fn check_context_reparent(
    context: &Context,
    new_parent: Option<&Context>,
    contexts: &[Context],
) -> Result<(), ContextWriteError> {
    if context.parent_id == new_parent.map(|parent| parent.id) {
        return Ok(());
    }
    if let Some(provider) = context.mirrored_from() {
        return Err(ContextWriteError::MirroredParent {
            name: context.name.clone(),
            provider,
        });
    }
    let Some(new_parent) = new_parent else {
        return Ok(());
    };
    if new_parent.id == context.id {
        return Err(ContextWriteError::ParentIsSelf {
            name: context.name.clone(),
        });
    }
    if let Some(binding) = new_parent.upstream_parent_of() {
        return Err(ContextWriteError::LocalUnderMirroredParent {
            name: context.name.clone(),
            parent: new_parent.name.clone(),
            provider: binding.provider,
        });
    }
    if new_parent.status == ContextStatus::Archived {
        return Err(ContextWriteError::ArchivedParent {
            parent: new_parent.name.clone(),
        });
    }
    let by_id: HashMap<ContextId, &Context> = contexts.iter().map(|c| (c.id, c)).collect();
    let mut seen: HashSet<ContextId> = HashSet::new();
    let mut current = Some(new_parent);
    while let Some(ancestor) = current
        && seen.insert(ancestor.id)
    {
        if ancestor.id == context.id {
            return Err(ContextWriteError::ParentIsDescendant {
                name: context.name.clone(),
                parent: new_parent.name.clone(),
            });
        }
        current = ancestor.parent_id.and_then(|id| by_id.get(&id).copied());
    }
    Ok(())
}

/// Archive or unarchive `context`, unless it is mirrored from a provider project: the provider
/// owns the archive state of a mirrored context. A tombstoned context has no upstream any more:
/// its status change is refused by [`ContextStatus::apply`].
pub fn check_context_archive(context: &Context) -> Result<(), ContextWriteError> {
    match context.mirrored_from() {
        Some(provider) if context.status != ContextStatus::Tombstoned => {
            Err(ContextWriteError::SyncedArchive {
                name: context.name.clone(),
                provider,
            })
        }
        _ => Ok(()),
    }
}

/// The parent of the tombstoned `context` once it is kept as a local project: its current
/// `parent`, unless the provider owns the children of that parent, where a local project can't
/// sit. It then goes to the root.
pub fn plan_keep_as_local(
    context: &Context,
    parent: Option<&Context>,
) -> Result<Option<ContextId>, ContextWriteError> {
    if context.status != ContextStatus::Tombstoned {
        return Err(ContextWriteError::NotTombstoned {
            name: context.name.clone(),
        });
    }
    Ok(parent
        .filter(|parent| parent.upstream_parent_of().is_none())
        .map(|parent| parent.id))
}

/// Where a context created under a context goes
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Copy, Eq, JsonSchema)]
#[serde(tag = "type", content = "content")]
pub enum CreateGoesTo {
    Local,
    Upstream(IntegrationProviderKind),
}

/// What a client may write to a context, from the same rules as the writes themselves
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, JsonSchema)]
pub struct ContextCapabilities {
    pub can_rename: bool,
    pub can_move: bool,
    /// `None`: nothing can be created under the context, `create_blocked_reason` says why
    pub create_goes_to: Option<CreateGoesTo>,
    pub create_blocked_reason: Option<String>,
}

/// The capabilities of `context`, under `parent`
pub fn context_capabilities(context: &Context, parent: Option<&Context>) -> ContextCapabilities {
    let owned = context.mirrored_from().is_none();
    let (create_goes_to, create_blocked_reason) =
        match plan_context_creation(Some(context), parent, None) {
            Ok(ContextCreation::Local) => (Some(CreateGoesTo::Local), None),
            Ok(ContextCreation::Upstream { provider, .. }) => {
                (Some(CreateGoesTo::Upstream(provider.into())), None)
            }
            Err(err) => (None, Some(err.to_string())),
        };
    ContextCapabilities {
        can_rename: owned,
        can_move: owned,
        create_goes_to,
        create_blocked_reason,
    }
}

/// The capabilities of each context of `contexts`, with its parent found in `contexts`
pub fn capabilities_of(contexts: &[Context]) -> HashMap<ContextId, ContextCapabilities> {
    let by_id: HashMap<ContextId, &Context> = contexts.iter().map(|c| (c.id, c)).collect();
    contexts
        .iter()
        .map(|context| {
            let parent = context.parent_id.and_then(|id| by_id.get(&id).copied());
            (context.id, context_capabilities(context, parent))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use rstest::*;
    use uuid::Uuid;

    use super::*;
    use crate::{
        context::{Context, ContextBinding, NoteId, summarize_contexts},
        user::UserId,
    };

    const TODOIST: IntegrationProviderKind = IntegrationProviderKind::Todoist;

    fn context(name: &str, binding: Option<(IntegrationProviderKind, bool)>) -> Context {
        let now = Utc::now();
        Context {
            id: ContextId(Uuid::new_v4()),
            user_id: UserId(Uuid::new_v4()),
            parent_id: None,
            name: name.to_string(),
            binding: binding.map(|(provider, mirrored)| {
                ContextBinding::new(provider, format!("{name}-id").into(), mirrored).unwrap()
            }),
            status: ContextStatus::Active,
            is_inbox: false,
            note_id: NoteId(Uuid::new_v4()),
            created_at: now,
            updated_at: now,
        }
    }

    fn mirrored(name: &str) -> Context {
        context(name, Some((TODOIST, true)))
    }

    fn unbound(name: &str) -> Context {
        context(name, None)
    }

    fn with_status(mut context: Context, status: ContextStatus) -> Context {
        context.status = status;
        context
    }

    fn under(mut context: Context, parent: &Context) -> Context {
        context.parent_id = Some(parent.id);
        context
    }

    #[test]
    fn test_a_root_context_is_created_locally_without_a_context_provider() {
        assert_eq!(
            plan_context_creation(None, None, None),
            Ok(ContextCreation::Local)
        );
    }

    #[rstest]
    #[case::todoist(UpstreamProvider::Todoist)]
    #[case::ticktick(UpstreamProvider::TickTick)]
    fn test_a_root_context_is_created_at_the_root_of_the_context_provider(
        #[case] provider: UpstreamProvider,
    ) {
        assert_eq!(
            plan_context_creation(None, None, Some(provider)),
            Ok(ContextCreation::Upstream {
                provider,
                parent_source_id: None,
            })
        );
    }

    #[rstest]
    #[case::active(ContextStatus::Active)]
    #[case::tombstoned(ContextStatus::Tombstoned)]
    fn test_a_child_of_a_local_parent_is_created_locally(#[case] status: ContextStatus) {
        let parent = with_status(unbound("Home"), status);
        assert_eq!(
            plan_context_creation(Some(&parent), None, None),
            Ok(ContextCreation::Local)
        );
    }

    #[test]
    fn test_a_child_of_a_tombstoned_mirrored_parent_is_created_locally() {
        let parent = with_status(mirrored("Gone"), ContextStatus::Tombstoned);
        assert_eq!(
            plan_context_creation(Some(&parent), None, None),
            Ok(ContextCreation::Local)
        );
    }

    #[test]
    fn test_a_child_of_a_not_mirrored_bound_parent_is_created_locally() {
        let parent = context("Shared", Some((TODOIST, false)));
        assert_eq!(
            plan_context_creation(Some(&parent), None, None),
            Ok(ContextCreation::Local)
        );
    }

    #[test]
    fn test_a_child_of_an_active_mirrored_parent_is_created_upstream() {
        let parent = mirrored("Work");
        assert_eq!(
            plan_context_creation(Some(&parent), None, None),
            Ok(ContextCreation::Upstream {
                provider: UpstreamProvider::Todoist,
                parent_source_id: Some("Work-id".into()),
            })
        );
    }

    #[test]
    fn test_an_archived_parent_takes_no_child() {
        let parent = with_status(mirrored("Old"), ContextStatus::Archived);
        let err = plan_context_creation(Some(&parent), None, None).unwrap_err();
        assert_eq!(
            err,
            ContextWriteError::ArchivedMirroredParent {
                parent: "Old".to_string(),
                provider: TODOIST
            }
        );
        assert_eq!(
            err.to_string(),
            "‘Old’ is archived in Todoist, so nothing can be added under it. Unarchive it in \
             Todoist first, or choose another parent."
        );

        let parent = with_status(unbound("Old"), ContextStatus::Archived);
        let err = plan_context_creation(Some(&parent), None, None).unwrap_err();
        assert_eq!(
            err.to_string(),
            "‘Old’ is archived, so nothing can be added under it. Choose another parent."
        );
    }

    #[test]
    fn test_a_failed_upstream_creation_names_the_provider() {
        assert_eq!(
            upstream_creation_failed_message(
                "Launch",
                UpstreamProvider::Todoist,
                UpstreamCreationFailure::Unknown
            ),
            "Couldn’t create ‘Launch’ in Todoist, so nothing was created here. Please try again."
        );
    }

    #[test]
    fn test_a_list_limit_failure_names_the_limit_without_a_number() {
        assert_eq!(
            upstream_creation_failed_message(
                "Trips",
                UpstreamProvider::TickTick,
                UpstreamCreationFailure::ListLimitReachedMaybe
            ),
            "Couldn’t create ‘Trips’ in TickTick, so nothing was created here. Your TickTick \
             plan may have reached its list limit: if so, remove a list in TickTick first. \
             Otherwise, please try again."
        );
    }

    fn ticktick(name: &str, source_id: &str) -> Context {
        let mut context = context(name, None);
        context.binding = Some(
            ContextBinding::new(
                IntegrationProviderKind::TickTick,
                source_id.to_string().into(),
                true,
            )
            .unwrap(),
        );
        context
    }

    #[test]
    fn test_a_child_of_a_ticktick_folder_is_created_upstream() {
        let folder = ticktick("Personal", "group:f1");
        assert_eq!(
            plan_context_creation(Some(&folder), None, None),
            Ok(ContextCreation::Upstream {
                provider: UpstreamProvider::TickTick,
                parent_source_id: Some("group:f1".into()),
            })
        );
    }

    #[test]
    fn test_a_ticktick_list_in_a_folder_takes_no_child() {
        let folder = ticktick("Personal", "group:f1");
        let list = under(ticktick("Errands", "l1"), &folder);
        let err = plan_context_creation(Some(&list), Some(&folder), None).unwrap_err();
        assert_eq!(
            err,
            ContextWriteError::UnderTickTickList {
                list: "Errands".to_string(),
                folder: Some("Personal".to_string())
            }
        );
        assert_eq!(
            err.to_string(),
            "‘Errands’ is a TickTick list, and TickTick lists can’t hold other lists. Create the \
             new list under its folder ‘Personal’ instead."
        );
    }

    #[rstest]
    #[case::at_the_root(None)]
    #[case::under_a_local_context(Some(unbound("Home")))]
    fn test_a_ticktick_list_without_a_folder_takes_no_child(#[case] above: Option<Context>) {
        let list = ticktick("Errands", "l1");
        let err = plan_context_creation(Some(&list), above.as_ref(), None).unwrap_err();
        assert_eq!(
            err,
            ContextWriteError::UnderTickTickList {
                list: "Errands".to_string(),
                folder: None
            }
        );
        assert_eq!(
            err.to_string(),
            "‘Errands’ is a TickTick list, and TickTick lists can’t hold other lists. Create a \
             TickTick folder at the root first and the new list under it, or create the list in \
             TickTick and it will show here after the next sync."
        );
    }

    #[test]
    fn test_a_ticktick_folder_is_created_at_the_root_of_ticktick() {
        assert_eq!(
            plan_ticktick_folder_creation(None, Some(UpstreamProvider::TickTick)),
            Ok(())
        );
    }

    #[rstest]
    #[case::folder(ticktick("Personal", "group:f1"))]
    #[case::list(ticktick("Errands", "l1"))]
    #[case::local(unbound("Home"))]
    fn test_a_ticktick_folder_is_never_created_under_a_parent(#[case] parent: Context) {
        let err = plan_ticktick_folder_creation(Some(&parent), Some(UpstreamProvider::TickTick))
            .unwrap_err();
        assert_eq!(
            err,
            ContextWriteError::TickTickFolderUnderParent {
                parent: parent.name.clone()
            }
        );
        assert_eq!(
            err.to_string(),
            format!(
                "TickTick folders sit at the root only, so a folder can’t be created under ‘{}’. \
                 Create the folder at the root instead.",
                parent.name
            )
        );
    }

    #[rstest]
    #[case::todoist(Some(UpstreamProvider::Todoist))]
    #[case::no_context_provider(None)]
    fn test_a_ticktick_folder_needs_ticktick_as_context_provider(
        #[case] context_provider: Option<UpstreamProvider>,
    ) {
        let err = plan_ticktick_folder_creation(None, context_provider).unwrap_err();
        assert_eq!(err, ContextWriteError::TickTickFolderWithoutTickTick);
        assert_eq!(
            err.to_string(),
            "Folders are TickTick folders, and TickTick isn’t your context provider. Create a \
             context instead."
        );
    }

    #[test]
    fn test_the_ticktick_inbox_takes_no_child() {
        let inbox = ticktick("Inbox", "inbox");
        assert!(matches!(
            plan_context_creation(Some(&inbox), None, None),
            Err(ContextWriteError::UnderTickTickList { folder: None, .. })
        ));
    }

    #[rstest]
    #[case::active(ContextStatus::Active)]
    #[case::archived(ContextStatus::Archived)]
    #[case::tombstoned(ContextStatus::Tombstoned)]
    fn test_a_mirrored_context_cannot_be_renamed(#[case] status: ContextStatus) {
        let work = with_status(mirrored("Work"), status);
        let err = check_context_rename(&work, "Job").unwrap_err();
        assert_eq!(
            err.to_string(),
            "‘Work’ is synced from Todoist, which owns its name. Rename it in Todoist and the \
             new name will show here after the next sync."
        );
        assert_eq!(check_context_rename(&work, "Work"), Ok(()));
    }

    #[rstest]
    #[case::active(ContextStatus::Active)]
    #[case::archived(ContextStatus::Archived)]
    fn test_a_local_context_can_be_renamed(#[case] status: ContextStatus) {
        let home = with_status(unbound("Home"), status);
        assert_eq!(check_context_rename(&home, "House"), Ok(()));
    }

    #[rstest]
    #[case::active(ContextStatus::Active)]
    #[case::archived(ContextStatus::Archived)]
    #[case::tombstoned(ContextStatus::Tombstoned)]
    fn test_a_mirrored_context_cannot_be_moved_anywhere(#[case] status: ContextStatus) {
        let root = mirrored("Root");
        let local = unbound("Local");
        let work = under(with_status(mirrored("Work"), status), &root);
        let contexts = vec![root.clone(), local.clone(), work.clone()];
        let expected = ContextWriteError::MirroredParent {
            name: "Work".to_string(),
            provider: TODOIST,
        };

        assert_eq!(
            check_context_reparent(&work, None, &contexts),
            Err(expected.clone())
        );
        assert_eq!(
            check_context_reparent(&work, Some(&local), &contexts),
            Err(expected.clone())
        );
        assert_eq!(
            expected.to_string(),
            "‘Work’ is synced from Todoist, which owns where it sits. Move it in Todoist and \
             the change will show here after the next sync."
        );
        assert_eq!(
            check_context_reparent(&work, Some(&root), &contexts),
            Ok(())
        );
    }

    #[test]
    fn test_a_local_context_cannot_be_moved_under_a_mirrored_parent() {
        let work = mirrored("Work");
        let home = unbound("Home");
        let err =
            check_context_reparent(&home, Some(&work), std::slice::from_ref(&work)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "‘Home’ exists only in Universal Inbox and can’t be moved under ‘Work’, which is \
             synced from Todoist. Create a new project under ‘Work’ instead and it will be \
             added to Todoist too."
        );
    }

    #[test]
    fn test_a_local_context_moves_under_a_local_or_tombstoned_parent_or_to_the_root() {
        let garden = unbound("Garden");
        let gone = with_status(mirrored("Gone"), ContextStatus::Tombstoned);
        let home = under(unbound("Home"), &garden);
        let contexts = vec![garden.clone(), gone.clone(), home.clone()];

        assert_eq!(check_context_reparent(&home, None, &contexts), Ok(()));
        assert_eq!(
            check_context_reparent(&home, Some(&gone), &contexts),
            Ok(())
        );
        let shed = unbound("Shed");
        assert_eq!(
            check_context_reparent(&home, Some(&shed), &contexts),
            Ok(())
        );
    }

    #[test]
    fn test_a_local_context_cannot_be_moved_under_an_archived_parent() {
        let old = with_status(unbound("Old"), ContextStatus::Archived);
        let home = unbound("Home");
        assert_eq!(
            check_context_reparent(&home, Some(&old), std::slice::from_ref(&old)),
            Err(ContextWriteError::ArchivedParent {
                parent: "Old".to_string()
            })
        );
    }

    #[test]
    fn test_a_local_context_cannot_be_moved_under_itself_or_a_descendant() {
        let home = unbound("Home");
        let kitchen = under(unbound("Kitchen"), &home);
        let sink = under(unbound("Sink"), &kitchen);
        let contexts = vec![home.clone(), kitchen.clone(), sink.clone()];

        let itself = check_context_reparent(&home, Some(&home), &contexts).unwrap_err();
        assert_eq!(
            itself.to_string(),
            "‘Home’ can’t be moved under itself. Choose another parent."
        );
        let descendant = check_context_reparent(&home, Some(&sink), &contexts).unwrap_err();
        assert_eq!(
            descendant.to_string(),
            "‘Home’ can’t be moved under ‘Sink’, because ‘Sink’ is inside it. Choose another \
             parent."
        );
        assert_eq!(check_context_reparent(&sink, None, &contexts), Ok(()));
    }

    #[test]
    fn test_itself_is_told_by_id_never_by_name() {
        let home = unbound("Home");
        let other_home = unbound("Home");
        let contexts = vec![home.clone(), other_home.clone()];

        assert_eq!(
            check_context_reparent(&home, Some(&other_home), &contexts),
            Ok(())
        );
    }

    #[test]
    fn test_the_summary_tells_who_owns_the_name_and_parent() {
        let work = mirrored("Work");
        let gone = with_status(mirrored("Gone"), ContextStatus::Tombstoned);
        let home = unbound("Home");
        let summaries = summarize_contexts(&[work.clone(), gone.clone(), home.clone()]);

        assert_eq!(summaries[&work.id].mirrored_from, Some(TODOIST));
        assert_eq!(summaries[&gone.id].mirrored_from, Some(TODOIST));
        assert_eq!(summaries[&home.id].mirrored_from, None);
    }

    #[test]
    fn test_capabilities_follow_the_mirror_line() {
        let work = mirrored("Work");
        let archive = with_status(mirrored("Archive"), ContextStatus::Archived);
        let home = unbound("Home");
        let kitchen = under(unbound("Kitchen"), &home);
        let capabilities =
            capabilities_of(&[work.clone(), archive.clone(), home.clone(), kitchen.clone()]);

        assert_eq!(
            capabilities[&work.id],
            ContextCapabilities {
                can_rename: false,
                can_move: false,
                create_goes_to: Some(CreateGoesTo::Upstream(TODOIST)),
                create_blocked_reason: None,
            }
        );
        assert_eq!(
            capabilities[&archive.id],
            ContextCapabilities {
                can_rename: false,
                can_move: false,
                create_goes_to: None,
                create_blocked_reason: Some(
                    plan_context_creation(Some(&archive), None, None)
                        .unwrap_err()
                        .to_string()
                ),
            }
        );
        assert_eq!(
            capabilities[&kitchen.id],
            ContextCapabilities {
                can_rename: true,
                can_move: true,
                create_goes_to: Some(CreateGoesTo::Local),
                create_blocked_reason: None,
            }
        );
    }

    #[test]
    fn test_a_ticktick_list_tells_its_folder_in_the_blocked_reason() {
        let folder = ticktick("Personal", "group:f1");
        let list = under(ticktick("Errands", "l1"), &folder);
        let capabilities = capabilities_of(&[folder.clone(), list.clone()]);

        assert_eq!(
            capabilities[&list.id].create_blocked_reason,
            Some(
                ContextWriteError::UnderTickTickList {
                    list: "Errands".to_string(),
                    folder: Some("Personal".to_string()),
                }
                .to_string()
            )
        );
    }

    #[test]
    fn test_a_synced_context_is_archived_upstream_only() {
        assert_eq!(
            check_context_archive(&mirrored("Work")),
            Err(ContextWriteError::SyncedArchive {
                name: "Work".to_string(),
                provider: TODOIST,
            })
        );
        assert_eq!(check_context_archive(&unbound("Home")), Ok(()));
    }

    #[test]
    fn test_a_bound_but_not_mirrored_context_is_archived_locally() {
        assert_eq!(
            check_context_archive(&context("Home", Some((TODOIST, false)))),
            Ok(())
        );
    }

    #[test]
    fn test_a_tombstoned_context_is_left_to_its_status_rules() {
        let gone = with_status(mirrored("Gone"), ContextStatus::Tombstoned);

        assert_eq!(check_context_archive(&gone), Ok(()));
    }

    #[test]
    fn test_only_a_tombstoned_context_is_kept_as_local() {
        assert_eq!(
            plan_keep_as_local(&mirrored("Work"), None),
            Err(ContextWriteError::NotTombstoned {
                name: "Work".to_string()
            })
        );
    }

    #[test]
    fn test_a_context_kept_as_local_keeps_a_parent_it_may_sit_under() {
        let home = unbound("Home");
        let gone = with_status(under(mirrored("Gone"), &home), ContextStatus::Tombstoned);
        let old = with_status(mirrored("Old"), ContextStatus::Tombstoned);
        let gone_under_old = with_status(under(mirrored("Gone"), &old), ContextStatus::Tombstoned);

        assert_eq!(plan_keep_as_local(&gone, Some(&home)), Ok(Some(home.id)));
        assert_eq!(
            plan_keep_as_local(&gone_under_old, Some(&old)),
            Ok(Some(old.id))
        );
    }

    #[test]
    fn test_a_context_kept_as_local_leaves_a_mirrored_parent_for_the_root() {
        let work = mirrored("Work");
        let gone = with_status(under(mirrored("Gone"), &work), ContextStatus::Tombstoned);

        assert_eq!(plan_keep_as_local(&gone, Some(&work)), Ok(None));
    }
}
