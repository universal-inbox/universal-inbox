use anyhow::{Result, anyhow};
use clap::ValueEnum;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use strum::{Display, EnumIter, EnumString, IntoStaticStr};

use crate::{
    IntegrationEnum,
    integration_connection::{
        config::IntegrationConnectionConfig,
        integrations::{
            github::GithubConfig,
            google_calendar::GoogleCalendarConfig,
            google_drive::{GoogleDriveConfig, GoogleDriveContext},
            google_mail::{GoogleMailConfig, GoogleMailContext},
            linear::LinearConfig,
            notion::{NotionConfig, NotionContext},
            slack::{
                SlackConfig, SlackContext, SlackReactionConfig, SlackSyncTaskConfig, SlackSyncType,
            },
            ticktick::{TickTickConfig, TickTickContext},
            todoist::{TodoistConfig, TodoistContext},
        },
    },
    task::{DueDate, TaskCreationConfig, TaskPriority},
    third_party::item::{ThirdPartyItem, ThirdPartyItemData},
};

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq)]
#[serde(tag = "type", content = "content")]
pub enum IntegrationProvider {
    Github {
        config: GithubConfig,
    },
    Linear {
        config: LinearConfig,
    },
    GoogleCalendar {
        config: GoogleCalendarConfig,
    },
    GoogleDrive {
        context: Option<GoogleDriveContext>,
        config: GoogleDriveConfig,
    },
    GoogleMail {
        context: Option<GoogleMailContext>,
        config: GoogleMailConfig,
    },
    Notion {
        context: Option<NotionContext>,
        config: NotionConfig,
    },
    Slack {
        context: Option<SlackContext>,
        config: SlackConfig,
    },
    Todoist {
        context: Option<TodoistContext>,
        config: TodoistConfig,
    },
    TickTick {
        context: Option<TickTickContext>,
        config: TickTickConfig,
    },
    API,
}

impl IntegrationEnum for IntegrationProvider {}

impl IntegrationProvider {
    pub fn new(
        config: IntegrationConnectionConfig,
        context: Option<IntegrationConnectionContext>,
    ) -> Result<Self> {
        match config {
            IntegrationConnectionConfig::Github(config) => Ok(Self::Github { config }),
            IntegrationConnectionConfig::Linear(config) => Ok(Self::Linear { config }),
            IntegrationConnectionConfig::GoogleCalendar(config) => {
                Ok(Self::GoogleCalendar { config })
            }
            IntegrationConnectionConfig::GoogleDrive(config) => Ok(Self::GoogleDrive {
                context: context
                    .map(|c| {
                        if let IntegrationConnectionContext::GoogleDrive(c) = c {
                            Ok(c)
                        } else {
                            Err(anyhow!("Unexpect context for Google Drive provider: {c:?}"))
                        }
                    })
                    .transpose()?,
                config,
            }),
            IntegrationConnectionConfig::GoogleMail(config) => Ok(Self::GoogleMail {
                context: context
                    .map(|c| {
                        if let IntegrationConnectionContext::GoogleMail(c) = c {
                            Ok(c)
                        } else {
                            Err(anyhow!("Unexpect context for Google Mail provider: {c:?}"))
                        }
                    })
                    .transpose()?,
                config,
            }),
            IntegrationConnectionConfig::Notion(config) => Ok(Self::Notion {
                context: context
                    .map(|c| {
                        if let IntegrationConnectionContext::Notion(c) = c {
                            Ok(c)
                        } else {
                            Err(anyhow!("Unexpect context for Notion provider: {c:?}"))
                        }
                    })
                    .transpose()?,
                config,
            }),
            IntegrationConnectionConfig::Slack(config) => Ok(Self::Slack {
                context: context
                    .map(|c| {
                        if let IntegrationConnectionContext::Slack(c) = c {
                            Ok(c)
                        } else {
                            Err(anyhow!("Unexpect context for Slack provider: {c:?}"))
                        }
                    })
                    .transpose()?,
                config,
            }),
            IntegrationConnectionConfig::Todoist(config) => Ok(Self::Todoist {
                context: context
                    .map(|c| {
                        if let IntegrationConnectionContext::Todoist(c) = c {
                            Ok(c)
                        } else {
                            Err(anyhow!("Unexpect context for Todoist provider: {c:?}"))
                        }
                    })
                    .transpose()?,
                config,
            }),
            IntegrationConnectionConfig::TickTick(config) => Ok(Self::TickTick {
                context: context
                    .map(|c| {
                        if let IntegrationConnectionContext::TickTick(c) = c {
                            Ok(c)
                        } else {
                            Err(anyhow!("Unexpect context for TickTick provider: {c:?}"))
                        }
                    })
                    .transpose()?,
                config,
            }),
            IntegrationConnectionConfig::API => Ok(Self::API),
        }
    }

    pub fn context_is_empty(&self) -> bool {
        match self {
            IntegrationProvider::Github { .. } => false,
            IntegrationProvider::Linear { .. } => false,
            IntegrationProvider::GoogleCalendar { .. } => false,
            IntegrationProvider::GoogleDrive { context, .. } => context.is_none(),
            IntegrationProvider::GoogleMail { context, .. } => context.is_none(),
            IntegrationProvider::Notion { context, .. } => context.is_none(),
            IntegrationProvider::Slack { context, .. } => context.is_none(),
            IntegrationProvider::Todoist { context, .. } => context.is_none(),
            IntegrationProvider::TickTick { context, .. } => context.is_none(),
            IntegrationProvider::API => false,
        }
    }

    pub fn is_task_service(&self) -> bool {
        self.kind().is_task_service()
    }

    pub fn is_notification_service(&self) -> bool {
        self.kind().is_notification_service()
    }

    pub fn kind(&self) -> IntegrationProviderKind {
        match self {
            IntegrationProvider::Github { .. } => IntegrationProviderKind::Github,
            IntegrationProvider::Linear { .. } => IntegrationProviderKind::Linear,
            IntegrationProvider::GoogleCalendar { .. } => IntegrationProviderKind::GoogleCalendar,
            IntegrationProvider::GoogleDrive { .. } => IntegrationProviderKind::GoogleDrive,
            IntegrationProvider::GoogleMail { .. } => IntegrationProviderKind::GoogleMail,
            IntegrationProvider::Notion { .. } => IntegrationProviderKind::Notion,
            IntegrationProvider::Slack { .. } => IntegrationProviderKind::Slack,
            IntegrationProvider::Todoist { .. } => IntegrationProviderKind::Todoist,
            IntegrationProvider::TickTick { .. } => IntegrationProviderKind::TickTick,
            IntegrationProvider::API => IntegrationProviderKind::API,
        }
    }

    pub fn config(&self) -> IntegrationConnectionConfig {
        match self {
            IntegrationProvider::Github { config } => {
                IntegrationConnectionConfig::Github(config.clone())
            }
            IntegrationProvider::Linear { config } => {
                IntegrationConnectionConfig::Linear(config.clone())
            }
            IntegrationProvider::GoogleCalendar { config } => {
                IntegrationConnectionConfig::GoogleCalendar(config.clone())
            }
            IntegrationProvider::GoogleDrive { config, .. } => {
                IntegrationConnectionConfig::GoogleDrive(config.clone())
            }
            IntegrationProvider::GoogleMail { config, .. } => {
                IntegrationConnectionConfig::GoogleMail(config.clone())
            }
            IntegrationProvider::Todoist { config, .. } => {
                IntegrationConnectionConfig::Todoist(config.clone())
            }
            IntegrationProvider::Notion { config, .. } => {
                IntegrationConnectionConfig::Notion(config.clone())
            }
            IntegrationProvider::Slack { config, .. } => {
                IntegrationConnectionConfig::Slack(config.clone())
            }
            IntegrationProvider::TickTick { config, .. } => {
                IntegrationConnectionConfig::TickTick(config.clone())
            }
            IntegrationProvider::API => IntegrationConnectionConfig::API,
        }
    }

    /// Rebuild this provider's `IntegrationConnectionContext` (the variant-typed
    /// context that `IntegrationProvider::new` consumes). Used by the billing
    /// auto-pause restore path: a snapshot only captures the config, so to
    /// rebuild the provider from a snapshot config we must preserve the
    /// connection's existing context. Returns `None` for context-less providers.
    pub fn context(&self) -> Option<IntegrationConnectionContext> {
        match self {
            IntegrationProvider::GoogleDrive { context, .. } => context
                .clone()
                .map(IntegrationConnectionContext::GoogleDrive),
            IntegrationProvider::GoogleMail { context, .. } => context
                .clone()
                .map(IntegrationConnectionContext::GoogleMail),
            IntegrationProvider::Slack { context, .. } => {
                context.clone().map(IntegrationConnectionContext::Slack)
            }
            IntegrationProvider::Todoist { context, .. } => {
                context.clone().map(IntegrationConnectionContext::Todoist)
            }
            IntegrationProvider::TickTick { context, .. } => {
                context.clone().map(IntegrationConnectionContext::TickTick)
            }
            IntegrationProvider::Notion { context, .. } => {
                context.clone().map(IntegrationConnectionContext::Notion)
            }
            IntegrationProvider::Github { .. }
            | IntegrationProvider::Linear { .. }
            | IntegrationProvider::GoogleCalendar { .. }
            | IntegrationProvider::API => None,
        }
    }

    pub fn is_sync_notifications_enabled(&self) -> bool {
        match self {
            IntegrationProvider::Github { config } => config.sync_notifications_enabled,
            IntegrationProvider::Linear { config } => config.sync_notifications_enabled,
            IntegrationProvider::GoogleDrive { config, .. } => config.sync_notifications_enabled,
            IntegrationProvider::GoogleMail { config, .. } => config.sync_notifications_enabled,
            IntegrationProvider::Slack { config, .. } => config.message_config.sync_enabled,
            IntegrationProvider::Notion { config, .. } => {
                config.sync_comments_enabled || config.sync_mentions_enabled
            }
            IntegrationProvider::GoogleCalendar { .. }
            | IntegrationProvider::Todoist { .. }
            | IntegrationProvider::TickTick { .. }
            | IntegrationProvider::API => false,
        }
    }

    /// Whether the user has switched this integration's notifications off.
    ///
    /// Scoped to the providers whose configuration actually carries a
    /// notification sync flag. `is_sync_notifications_enabled()` answers `false`
    /// for every other provider, so reusing it here would set aside Todoist,
    /// TickTick, Google Calendar and API notifications on any
    /// configuration save, with no notifications sync of their own to ever
    /// restore them.
    pub fn are_notifications_muted(&self) -> bool {
        match self {
            IntegrationProvider::Github { .. }
            | IntegrationProvider::Linear { .. }
            | IntegrationProvider::GoogleDrive { .. }
            | IntegrationProvider::GoogleMail { .. }
            | IntegrationProvider::Notion { .. }
            | IntegrationProvider::Slack { .. } => !self.is_sync_notifications_enabled(),
            // Todoist and TickTick notifications are a byproduct of their task
            // sync, and the already collected ones stay in the inbox. Google
            // Calendar and API have no notification mute toggle.
            IntegrationProvider::Todoist { .. }
            | IntegrationProvider::TickTick { .. }
            | IntegrationProvider::GoogleCalendar { .. }
            | IntegrationProvider::API => false,
        }
    }

    /// Whether a synchronization exists that could ever bring this
    /// integration's notifications back into the inbox.
    ///
    /// Notifications are only ever set aside when something can restore them.
    /// `API` notifications are pushed in by an external client rather than
    /// collected by a synchronization — `NotificationSyncSourceKind` has no
    /// `API` variant — so setting them aside would hide them for good.
    pub fn can_restore_set_aside_notifications(&self) -> bool {
        match self {
            IntegrationProvider::API => false,
            IntegrationProvider::Github { .. }
            | IntegrationProvider::Linear { .. }
            | IntegrationProvider::GoogleCalendar { .. }
            | IntegrationProvider::GoogleDrive { .. }
            | IntegrationProvider::GoogleMail { .. }
            | IntegrationProvider::Notion { .. }
            | IntegrationProvider::Slack { .. }
            | IntegrationProvider::Todoist { .. }
            | IntegrationProvider::TickTick { .. } => true,
        }
    }

    /// Whether this integration's notifications are reconciled by its *task*
    /// synchronization rather than by a notifications synchronization of its
    /// own.
    ///
    /// Todoist and TickTick notifications are a byproduct of their task sync,
    /// which never reaches `complete_notifications_sync_status`, so that
    /// completion is the only one that could bring back whatever disconnecting
    /// them set aside. Linear also synchronizes tasks, but its notifications are
    /// reconciled by its own notifications sync — revealing them on a task sync
    /// would show an inbox no stale pass had checked.
    pub fn are_notifications_reconciled_by_tasks_sync(&self) -> bool {
        match self {
            IntegrationProvider::Todoist { .. } | IntegrationProvider::TickTick { .. } => true,
            IntegrationProvider::Github { .. }
            | IntegrationProvider::Linear { .. }
            | IntegrationProvider::GoogleCalendar { .. }
            | IntegrationProvider::GoogleDrive { .. }
            | IntegrationProvider::GoogleMail { .. }
            | IntegrationProvider::Notion { .. }
            | IntegrationProvider::Slack { .. }
            | IntegrationProvider::API => false,
        }
    }

    pub fn is_sync_tasks_enabled(&self) -> bool {
        match self {
            IntegrationProvider::Todoist { config, .. } => config.sync_tasks_enabled,
            IntegrationProvider::TickTick { config, .. } => config.sync_tasks_enabled,
            IntegrationProvider::Linear { config } => config.sync_task_config.enabled,
            IntegrationProvider::Slack { .. } => false, // Slack tasks are not synced but received via the webhook
            IntegrationProvider::Github { .. }
            | IntegrationProvider::GoogleCalendar { .. }
            | IntegrationProvider::GoogleDrive { .. }
            | IntegrationProvider::GoogleMail { .. }
            | IntegrationProvider::Notion { .. }
            | IntegrationProvider::API => false,
        }
    }

    /// Whether this provider kind carries any sync toggle at all, and so
    /// whether [`Self::disable_all_syncs`] can restrict it. Google Calendar
    /// and `API` carry none.
    ///
    /// Asks about the kind, unlike `disable_all_syncs() == false`, which is
    /// also what an already-disabled config answers. A connection a pause
    /// cannot restrict must keep counting against the Free-plan cap.
    pub fn has_sync_toggles(&self) -> bool {
        match self {
            IntegrationProvider::GoogleCalendar { .. } | IntegrationProvider::API => false,
            IntegrationProvider::Github { .. }
            | IntegrationProvider::Linear { .. }
            | IntegrationProvider::GoogleDrive { .. }
            | IntegrationProvider::GoogleMail { .. }
            | IntegrationProvider::Notion { .. }
            | IntegrationProvider::Slack { .. }
            | IntegrationProvider::Todoist { .. }
            | IntegrationProvider::TickTick { .. } => true,
        }
    }

    /// Flip every sync toggle on this provider's config to `false`. Returns
    /// `true` if any toggle was actually changed. Used by the billing
    /// subsystem's auto-pause path: when a Paid user is downgraded to Free
    /// over the integration cap, excess connections are paused (config
    /// preserved, credentials preserved) rather than deleted, so reactivating
    /// is a single click.
    pub fn disable_all_syncs(&mut self) -> bool {
        let mut changed = false;
        match self {
            IntegrationProvider::Github { config } => {
                if config.sync_notifications_enabled {
                    config.sync_notifications_enabled = false;
                    changed = true;
                }
            }
            IntegrationProvider::Linear { config } => {
                if config.sync_notifications_enabled {
                    config.sync_notifications_enabled = false;
                    changed = true;
                }
                if config.sync_task_config.enabled {
                    config.sync_task_config.enabled = false;
                    changed = true;
                }
            }
            IntegrationProvider::GoogleDrive { config, .. } => {
                if config.sync_notifications_enabled {
                    config.sync_notifications_enabled = false;
                    changed = true;
                }
            }
            IntegrationProvider::GoogleMail { config, .. } => {
                if config.sync_notifications_enabled {
                    config.sync_notifications_enabled = false;
                    changed = true;
                }
            }
            IntegrationProvider::Slack { config, .. } => {
                if config.message_config.sync_enabled {
                    config.message_config.sync_enabled = false;
                    changed = true;
                }
                if config.reaction_config.sync_enabled {
                    config.reaction_config.sync_enabled = false;
                    changed = true;
                }
            }
            IntegrationProvider::Todoist { config, .. } => {
                if config.sync_tasks_enabled {
                    config.sync_tasks_enabled = false;
                    changed = true;
                }
            }
            IntegrationProvider::TickTick { config, .. } => {
                if config.sync_tasks_enabled {
                    config.sync_tasks_enabled = false;
                    changed = true;
                }
            }
            IntegrationProvider::Notion { config, .. } => {
                if config.sync_comments_enabled {
                    config.sync_comments_enabled = false;
                    changed = true;
                }
                if config.sync_mentions_enabled {
                    config.sync_mentions_enabled = false;
                    changed = true;
                }
            }
            IntegrationProvider::GoogleCalendar { .. } | IntegrationProvider::API => {
                // No sync toggle to flip.
            }
        }
        changed
    }

    pub fn is_auto_delete_notifications_on_task_sync_enabled(&self) -> bool {
        match self {
            IntegrationProvider::Linear { config } => {
                config.sync_task_config.enabled && config.sync_task_config.auto_delete_notifications
            }
            IntegrationProvider::Github { .. }
            | IntegrationProvider::GoogleCalendar { .. }
            | IntegrationProvider::GoogleDrive { .. }
            | IntegrationProvider::GoogleMail { .. }
            | IntegrationProvider::Notion { .. }
            | IntegrationProvider::Slack { .. }
            | IntegrationProvider::Todoist { .. }
            | IntegrationProvider::TickTick { .. }
            | IntegrationProvider::API => false,
        }
    }

    pub fn should_create_notification_from_inbox_task(&self) -> bool {
        match self {
            IntegrationProvider::Todoist { config, .. } => {
                config.create_notification_from_inbox_task
            }
            IntegrationProvider::TickTick { config, .. } => {
                config.create_notification_from_inbox_task
            }
            IntegrationProvider::Github { .. }
            | IntegrationProvider::Linear { .. }
            | IntegrationProvider::GoogleCalendar { .. }
            | IntegrationProvider::GoogleDrive { .. }
            | IntegrationProvider::GoogleMail { .. }
            | IntegrationProvider::Notion { .. }
            | IntegrationProvider::Slack { .. }
            | IntegrationProvider::API => false,
        }
    }

    pub fn get_task_creation_default_values(
        &self,
        third_party_item: &ThirdPartyItem,
    ) -> Option<TaskCreationConfig> {
        let (
            target_project,
            default_due_at,
            default_priority,
            task_manager_provider_kind,
            default_time_config,
        ) = match self {
            IntegrationProvider::Slack { config, .. } => {
                let ThirdPartyItemData::SlackReaction(_) = &third_party_item.data else {
                    return None;
                };
                let SlackConfig {
                    reaction_config:
                        SlackReactionConfig {
                            sync_type:
                                SlackSyncType::AsTasks(SlackSyncTaskConfig {
                                    target_project,
                                    default_due_at,
                                    default_priority,
                                    task_manager_provider_kind,
                                    default_time_config,
                                }),
                            ..
                        },
                    ..
                } = config
                else {
                    return None;
                };

                (
                    target_project.as_ref(),
                    default_due_at.as_ref(),
                    default_priority,
                    task_manager_provider_kind.as_ref(),
                    default_time_config.as_ref(),
                )
            }
            IntegrationProvider::Linear { config } => (
                config.sync_task_config.target_project.as_ref(),
                config.sync_task_config.default_due_at.as_ref(),
                &TaskPriority::default(),
                config.sync_task_config.task_manager_provider_kind.as_ref(),
                config.sync_task_config.default_time_config.as_ref(),
            ),
            IntegrationProvider::Github { .. }
            | IntegrationProvider::GoogleCalendar { .. }
            | IntegrationProvider::GoogleDrive { .. }
            | IntegrationProvider::GoogleMail { .. }
            | IntegrationProvider::Notion { .. }
            | IntegrationProvider::Todoist { .. }
            | IntegrationProvider::TickTick { .. }
            | IntegrationProvider::API => return None,
        };

        let due_at = default_due_at
            .map(|due_at| due_at.clone().into())
            .map(|due: DueDate| match default_time_config {
                Some(time_config) => due.with_time_config(time_config),
                None => due,
            });

        Some(TaskCreationConfig {
            project_name: target_project.map(|project| project.name.clone()),
            due_at,
            priority: *default_priority,
            task_manager_provider_kind: task_manager_provider_kind.copied(),
            time_config: default_time_config.cloned(),
        })
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq)]
#[serde(tag = "type", content = "content")]
pub enum IntegrationConnectionContext {
    Todoist(TodoistContext),
    TickTick(TickTickContext),
    GoogleDrive(GoogleDriveContext),
    GoogleMail(GoogleMailContext),
    Slack(SlackContext),
    Notion(NotionContext),
}

impl IntegrationEnum for IntegrationConnectionContext {}

impl IntegrationConnectionContext {
    /// The provider's workspace (Slack team, Notion workspace) the connection
    /// belongs to. Stored in clear next to the encrypted context so webhook
    /// events can be routed by workspace.
    pub fn provider_workspace_id(&self) -> Option<String> {
        match self {
            Self::Slack(context) => Some(context.team_id.to_string()),
            Self::Notion(context) => Some(context.workspace_id.clone()),
            Self::Todoist(_) | Self::TickTick(_) | Self::GoogleDrive(_) | Self::GoogleMail(_) => {
                None
            }
        }
    }
}

pub trait IntegrationProviderSource {
    fn get_integration_provider_kind(&self) -> IntegrationProviderKind;
}

// tag: New notification integration
#[derive(
    Debug,
    Serialize,
    Deserialize,
    PartialEq,
    Clone,
    Copy,
    Eq,
    EnumString,
    Display,
    EnumIter,
    IntoStaticStr,
    Hash,
    ValueEnum,
    JsonSchema,
)]
pub enum IntegrationProviderKind {
    Github,
    Linear,
    GoogleCalendar,
    GoogleDrive,
    GoogleMail,
    Notion,
    Slack,
    Todoist,
    TickTick,
    API,
}

impl IntegrationEnum for IntegrationProviderKind {}

impl IntegrationProviderKind {
    pub fn is_task_service(&self) -> bool {
        match self {
            IntegrationProviderKind::Todoist | IntegrationProviderKind::TickTick => true,
            IntegrationProviderKind::Github
            | IntegrationProviderKind::Linear
            | IntegrationProviderKind::GoogleCalendar
            | IntegrationProviderKind::GoogleDrive
            | IntegrationProviderKind::GoogleMail
            | IntegrationProviderKind::Notion
            | IntegrationProviderKind::Slack
            | IntegrationProviderKind::API => false,
        }
    }

    // tag: New notification integration
    pub fn is_notification_service(&self) -> bool {
        match self {
            IntegrationProviderKind::Github
            | IntegrationProviderKind::Linear
            | IntegrationProviderKind::GoogleDrive
            | IntegrationProviderKind::GoogleMail
            | IntegrationProviderKind::Notion
            | IntegrationProviderKind::Slack
            | IntegrationProviderKind::API => true,
            IntegrationProviderKind::GoogleCalendar
            | IntegrationProviderKind::Todoist
            | IntegrationProviderKind::TickTick => false,
        }
    }

    pub fn default_integration_connection_config(&self) -> IntegrationConnectionConfig {
        match self {
            IntegrationProviderKind::Github => {
                IntegrationConnectionConfig::Github(GithubConfig::default())
            }
            IntegrationProviderKind::Linear => {
                IntegrationConnectionConfig::Linear(Default::default())
            }
            IntegrationProviderKind::GoogleCalendar => {
                IntegrationConnectionConfig::GoogleCalendar(Default::default())
            }
            IntegrationProviderKind::GoogleDrive => {
                IntegrationConnectionConfig::GoogleDrive(Default::default())
            }
            IntegrationProviderKind::GoogleMail => {
                IntegrationConnectionConfig::GoogleMail(Default::default())
            }
            IntegrationProviderKind::Notion => {
                IntegrationConnectionConfig::Notion(Default::default())
            }
            IntegrationProviderKind::Slack => {
                IntegrationConnectionConfig::Slack(Default::default())
            }
            IntegrationProviderKind::Todoist => {
                IntegrationConnectionConfig::Todoist(Default::default())
            }
            IntegrationProviderKind::TickTick => {
                IntegrationConnectionConfig::TickTick(Default::default())
            }
            IntegrationProviderKind::API => IntegrationConnectionConfig::API,
        }
    }
}

#[cfg(test)]
mod enum_string_forms_tests {
    use super::*;
    use crate::utils::enum_string_forms::assert_enum_string_forms;

    #[test]
    fn integration_provider_kind_keeps_its_string_forms() {
        assert_enum_string_forms::<IntegrationProviderKind>(&[
            "Github",
            "Linear",
            "GoogleCalendar",
            "GoogleDrive",
            "GoogleMail",
            "Notion",
            "Slack",
            "Todoist",
            "TickTick",
            "API",
        ]);
    }
}
