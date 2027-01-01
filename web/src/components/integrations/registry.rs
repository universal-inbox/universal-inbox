//! The one place that maps an integration to what the web app shows for it.
//!
//! Every match is exhaustive, so adding an integration is adding its module and the arms the
//! compiler asks for here.

use dioxus::prelude::*;

use universal_inbox::{
    integration_connection::{
        IntegrationConnectionId,
        config::IntegrationConnectionConfig,
        integrations::{ticktick::TickTickConfig, todoist::TodoistConfig},
        provider::{IntegrationProvider, IntegrationProviderKind},
    },
    notification::{NotificationSourceKind, NotificationWithTask},
    task::{Task, TaskSourceKind, integrations::todoist::TODOIST_INBOX_PROJECT},
    third_party::{
        integrations::{
            github::GithubNotificationItem, slack::SlackReactionItem,
            ticktick::TICKTICK_INBOX_PROJECT,
        },
        item::{ThirdPartyItemData, ThirdPartyItemKind},
    },
};

use crate::{
    components::{
        integrations::{
            api::web_page::{
                notification_list_item::WebPageNotificationListItem, preview::WebPagePreview,
            },
            github::{
                config::GithubProviderConfiguration,
                icons::Github,
                notification_list_item::GithubNotificationListItem,
                preview::{
                    GithubNotificationDefaultPreview, discussion::GithubDiscussionPreview,
                    pull_request::GithubPullRequestPreview,
                },
            },
            google_calendar::{
                config::GoogleCalendarProviderConfiguration, icons::GoogleCalendar,
                notification_list_item::GoogleCalendarEventListItem,
                preview::GoogleCalendarEventPreview,
            },
            google_drive::{
                config::GoogleDriveProviderConfiguration, icons::GoogleDrive,
                notification_list_item::GoogleDriveCommentListItem,
                preview::GoogleDriveCommentPreview,
            },
            google_mail::{
                config::GoogleMailProviderConfiguration, icons::GoogleMail,
                notification_list_item::GoogleMailThreadListItem, preview::GoogleMailThreadPreview,
            },
            icons::{Notion, TickTick},
            linear::{
                config::LinearProviderConfiguration,
                icons::Linear,
                notification_list_item::LinearNotificationListItem,
                preview::{LinearNotificationPreview, issue::LinearIssuePreview},
                task_list_item::LinearTaskListItem,
            },
            notion::{
                config::NotionProviderConfiguration,
                notification_list_item::{NotionBlockListItem, NotionCommentListItem},
                preview::{NotionBlockPreview, NotionCommentPreview},
            },
            slack::{
                config::SlackProviderConfiguration,
                notification_list_item::{
                    SlackReactionNotificationListItem, SlackThreadNotificationListItem,
                },
                preview::{
                    file::SlackFilePreview, message::SlackMessagePreview,
                    slack_reaction::SlackReactionTaskPreview, thread::SlackThreadPreview,
                },
                task_list_item::SlackReactionTaskListItem,
            },
            ticktick::{
                config::TickTickProviderConfiguration,
                notification_list_item::TickTickNotificationListItem, preview::TickTickTaskPreview,
                task_list_item::TickTickTaskListItem,
            },
            todoist::{
                config::TodoistProviderConfiguration, icons::Todoist,
                notification_list_item::TodoistNotificationListItem, preview::TodoistTaskPreview,
                task_list_item::TodoistTaskListItem,
            },
        },
        task_preview::task_manager_title_subtitle,
    },
    icons::UILogo,
    model::UniversalInboxUIModel,
};

#[component]
pub fn IntegrationProviderIcon(class: String, provider_kind: IntegrationProviderKind) -> Element {
    // tag: New notification integration
    match provider_kind {
        IntegrationProviderKind::Github => rsx! { Github { class } },
        IntegrationProviderKind::Linear => rsx! { Linear { class } },
        IntegrationProviderKind::GoogleCalendar => rsx! { GoogleCalendar { class } },
        IntegrationProviderKind::GoogleMail => rsx! { GoogleMail { class } },
        IntegrationProviderKind::GoogleDrive => rsx! { GoogleDrive { class } },
        IntegrationProviderKind::Notion => rsx! { Notion { class } },
        IntegrationProviderKind::Slack => {
            rsx! { span { class: "icon-[logos--slack-icon] {class}" } }
        }
        IntegrationProviderKind::Todoist => rsx! { Todoist { class } },
        IntegrationProviderKind::TickTick => rsx! { TickTick { class } },
        IntegrationProviderKind::API => rsx! { UILogo { class } },
    }
}

#[component]
pub fn NotificationIcon(kind: NotificationSourceKind) -> Element {
    // tag: New notification integration
    match kind {
        NotificationSourceKind::Github => rsx! { Github { class: "h-5 w-5" } },
        NotificationSourceKind::Linear => rsx! { Linear { class: "h-5 w-5" } },
        NotificationSourceKind::GoogleCalendar => rsx! { GoogleCalendar { class: "h-8 w-8" } },
        NotificationSourceKind::GoogleDrive => rsx! { GoogleDrive { class: "h-5 w-5" } },
        NotificationSourceKind::GoogleMail => rsx! { GoogleMail { class: "h-5 w-5" } },
        NotificationSourceKind::Notion => rsx! { Notion { class: "h-5 w-5" } },
        NotificationSourceKind::Todoist => rsx! { Todoist { class: "h-5 w-5" } },
        NotificationSourceKind::TickTick => rsx! { TickTick { class: "h-5 w-5" } },
        NotificationSourceKind::Slack => rsx! { span { class: "icon-[logos--slack-icon] size-5" } },
        NotificationSourceKind::API => rsx! { UILogo { class: "h-5 w-5".to_string() } },
    }
}

#[component]
pub fn TaskIcon(class: String, kind: TaskSourceKind) -> Element {
    // tag: New notification integration
    match kind {
        TaskSourceKind::Todoist => rsx! { Todoist { class } },
        TaskSourceKind::TickTick => rsx! { TickTick { class } },
        TaskSourceKind::Linear => rsx! { Linear { class } },
        TaskSourceKind::Slack => rsx! { span { class: "icon-[logos--slack-icon]" } },
    }
}

#[component]
pub fn ProviderIcon(kind: Option<IntegrationProviderKind>) -> Element {
    match kind {
        Some(IntegrationProviderKind::Todoist) => rsx! { Todoist {} },
        Some(IntegrationProviderKind::TickTick) => rsx! { TickTick {} },
        Some(
            IntegrationProviderKind::Github
            | IntegrationProviderKind::Linear
            | IntegrationProviderKind::GoogleCalendar
            | IntegrationProviderKind::GoogleDrive
            | IntegrationProviderKind::GoogleMail
            | IntegrationProviderKind::Notion
            | IntegrationProviderKind::Slack
            | IntegrationProviderKind::API,
        )
        | None => rsx! {},
    }
}

/// Maps a provider kind to the Tailwind `text-brand-*` class that drives the
/// glyph's `currentColor`. Multi-color `logos:*` glyphs ignore this and keep
/// their native palette — only monochrome glyphs (`TickTick`, the in-house
/// `UILogo` for `API`) actually use the resolved color.
pub fn provider_brand_text_class(kind: IntegrationProviderKind) -> &'static str {
    // tag: New notification integration
    match kind {
        IntegrationProviderKind::Github => "text-brand-github",
        IntegrationProviderKind::Linear => "text-brand-linear",
        IntegrationProviderKind::Slack => "text-brand-slack",
        IntegrationProviderKind::GoogleMail => "text-brand-google",
        IntegrationProviderKind::GoogleCalendar => "text-brand-gcal",
        IntegrationProviderKind::GoogleDrive => "text-brand-google",
        IntegrationProviderKind::Todoist => "text-brand-todoist",
        IntegrationProviderKind::TickTick => "text-brand-ticktick",
        IntegrationProviderKind::Notion => "text-brand-notion",
        // No brand color exists for the in-house API source; fall back to
        // the neutral foreground token so the UILogo stays legible on the
        // white tile in both light and dark themes.
        IntegrationProviderKind::API => "text-ui-base-content",
    }
}

pub fn provider_name(provider: IntegrationProviderKind) -> &'static str {
    match provider {
        IntegrationProviderKind::Github => "GitHub",
        IntegrationProviderKind::Linear => "Linear",
        IntegrationProviderKind::GoogleCalendar => "Google Calendar",
        IntegrationProviderKind::GoogleDrive => "Google Drive",
        IntegrationProviderKind::GoogleMail => "Gmail",
        IntegrationProviderKind::Notion => "Notion",
        IntegrationProviderKind::Slack => "Slack",
        IntegrationProviderKind::Todoist => "Todoist",
        IntegrationProviderKind::TickTick => "TickTick",
        IntegrationProviderKind::API => "API",
    }
}

pub fn source_display_name(kind: NotificationSourceKind) -> &'static str {
    // tag: New notification integration
    match kind {
        NotificationSourceKind::Github => "GitHub",
        NotificationSourceKind::Linear => "Linear",
        NotificationSourceKind::GoogleMail => "Gmail",
        NotificationSourceKind::GoogleCalendar => "Google Calendar",
        NotificationSourceKind::GoogleDrive => "Google Drive",
        NotificationSourceKind::Notion => "Notion",
        NotificationSourceKind::Slack => "Slack",
        NotificationSourceKind::Todoist => "Todoist",
        NotificationSourceKind::TickTick => "TickTick",
        NotificationSourceKind::API => "Universal Inbox",
    }
}

pub fn task_source_display_name(kind: TaskSourceKind) -> &'static str {
    match kind {
        TaskSourceKind::Todoist => "Todoist",
        TaskSourceKind::TickTick => "TickTick",
        TaskSourceKind::Slack => "Slack",
        TaskSourceKind::Linear => "Linear",
    }
}

pub fn notification_sub_type(data: &ThirdPartyItemData) -> Option<&'static str> {
    match data {
        ThirdPartyItemData::GithubNotification(n) => match &n.item {
            Some(GithubNotificationItem::GithubPullRequest(_)) => Some("Pull request"),
            Some(GithubNotificationItem::GithubDiscussion(_)) => Some("Discussion"),
            None => Some("Notification"),
        },
        ThirdPartyItemData::LinearNotification(_) => Some("Notification"),
        ThirdPartyItemData::GoogleMailThread(_) => Some("Email"),
        ThirdPartyItemData::GoogleCalendarEvent(_) => Some("Event"),
        ThirdPartyItemData::GoogleDriveComment(_) => Some("Comment"),
        ThirdPartyItemData::NotionComment(_) => Some("Comment"),
        ThirdPartyItemData::NotionBlock(_) => Some("Mention"),
        ThirdPartyItemData::SlackReaction(_) => Some("Reaction"),
        ThirdPartyItemData::SlackThread(_) => Some("Thread"),
        ThirdPartyItemData::TodoistItem(_) | ThirdPartyItemData::TickTickItem(_) => Some("Task"),
        ThirdPartyItemData::WebPage(_) => Some("Web page"),
        ThirdPartyItemData::LinearIssue(_) => None,
    }
}

pub fn task_sub_type(task: &Task) -> &'static str {
    match task.source_item.kind() {
        ThirdPartyItemKind::SlackReaction => "Reaction",
        ThirdPartyItemKind::LinearIssue => "Issue",
        ThirdPartyItemKind::TickTickItem
        | ThirdPartyItemKind::TodoistItem
        | ThirdPartyItemKind::SlackThread
        | ThirdPartyItemKind::LinearNotification
        | ThirdPartyItemKind::GithubNotification
        | ThirdPartyItemKind::GoogleMailThread
        | ThirdPartyItemKind::GoogleCalendarEvent
        | ThirdPartyItemKind::GoogleDriveComment
        | ThirdPartyItemKind::NotionComment
        | ThirdPartyItemKind::NotionBlock
        | ThirdPartyItemKind::WebPage => "Task",
    }
}

pub fn is_event_driven(provider_kind: IntegrationProviderKind) -> bool {
    match provider_kind {
        IntegrationProviderKind::Slack => true,
        IntegrationProviderKind::Github
        | IntegrationProviderKind::Linear
        | IntegrationProviderKind::GoogleCalendar
        | IntegrationProviderKind::GoogleDrive
        | IntegrationProviderKind::GoogleMail
        | IntegrationProviderKind::Notion
        | IntegrationProviderKind::Todoist
        | IntegrationProviderKind::TickTick
        | IntegrationProviderKind::API => false,
    }
}

pub fn has_framed_notification_icon(provider_kind: IntegrationProviderKind) -> bool {
    match provider_kind {
        IntegrationProviderKind::Github
        | IntegrationProviderKind::Linear
        | IntegrationProviderKind::Slack
        | IntegrationProviderKind::GoogleCalendar => true,
        IntegrationProviderKind::GoogleDrive
        | IntegrationProviderKind::GoogleMail
        | IntegrationProviderKind::Notion
        | IntegrationProviderKind::Todoist
        | IntegrationProviderKind::TickTick
        | IntegrationProviderKind::API => false,
    }
}

pub fn default_planning_project(provider: &IntegrationProvider) -> Option<&'static str> {
    match provider {
        IntegrationProvider::Todoist {
            config:
                TodoistConfig {
                    create_notification_from_inbox_task,
                    ..
                },
            ..
        } => (!create_notification_from_inbox_task).then_some(TODOIST_INBOX_PROJECT),
        IntegrationProvider::TickTick {
            config:
                TickTickConfig {
                    create_notification_from_inbox_task,
                    ..
                },
            ..
        } => (!create_notification_from_inbox_task).then_some(TICKTICK_INBOX_PROJECT),
        IntegrationProvider::Github { .. }
        | IntegrationProvider::Linear { .. }
        | IntegrationProvider::GoogleCalendar { .. }
        | IntegrationProvider::GoogleDrive { .. }
        | IntegrationProvider::GoogleMail { .. }
        | IntegrationProvider::Notion { .. }
        | IntegrationProvider::Slack { .. }
        | IntegrationProvider::API => None,
    }
}

#[component]
pub fn IntegrationConnectionProviderConfiguration(
    provider: IntegrationProvider,
    provider_user_id: ReadSignal<Option<Option<String>>>,
    connection_id: ReadSignal<IntegrationConnectionId>,
    ui_model: Signal<UniversalInboxUIModel>,
    on_config_change: EventHandler<IntegrationConnectionConfig>,
) -> Element {
    match provider {
        IntegrationProvider::GoogleCalendar { config } => rsx! {
            GoogleCalendarProviderConfiguration {
                on_config_change: move |c| on_config_change.call(c),
                config: config.clone(),
            }
        },
        IntegrationProvider::GoogleMail { config, context } => rsx! {
            GoogleMailProviderConfiguration {
                on_config_change: move |c| on_config_change.call(c),
                config: config.clone(),
                context: context.clone(),
            }
        },
        IntegrationProvider::GoogleDrive { config, .. } => rsx! {
            GoogleDriveProviderConfiguration {
                on_config_change: move |c| on_config_change.call(c),
                config: config.clone(),
            }
        },
        IntegrationProvider::Notion { config, .. } => rsx! {
            NotionProviderConfiguration {
                on_config_change: move |c| on_config_change.call(c),
                config: config.clone(),
            }
        },
        IntegrationProvider::Github { config } => rsx! {
            GithubProviderConfiguration {
                on_config_change: move |c| on_config_change.call(c),
                config: config.clone()
            }
        },
        IntegrationProvider::TickTick { config, .. } => rsx! {
            TickTickProviderConfiguration {
                on_config_change: move |c| on_config_change.call(c),
                config: config.clone()
            }
        },
        IntegrationProvider::Todoist { config, .. } => rsx! {
            TodoistProviderConfiguration {
                on_config_change: move |c| on_config_change.call(c),
                config: config.clone()
            }
        },
        IntegrationProvider::Linear { config } => rsx! {
            LinearProviderConfiguration {
                ui_model: ui_model,
                on_config_change: move |c| on_config_change.call(c),
                config: config.clone()
            }
        },
        IntegrationProvider::Slack { config, context } => rsx! {
            SlackProviderConfiguration {
                ui_model: ui_model,
                on_config_change: move |c| on_config_change.call(c),
                config: config.clone(),
                context: context.clone(),
                provider_user_id,
                connection_id,
            }
        },
        IntegrationProvider::API => rsx! {},
    }
}

#[component]
pub fn NotificationListItem(
    notification: ReadSignal<NotificationWithTask>,
    is_selected: ReadSignal<bool>,
    on_select: EventHandler<()>,
) -> Element {
    match notification().source_item.data {
        ThirdPartyItemData::GithubNotification(github_notification) => rsx! {
            GithubNotificationListItem {
                notification,
                github_notification: *github_notification,
                is_selected,
                on_select
            }
        },
        ThirdPartyItemData::LinearNotification(linear_notification) => rsx! {
            LinearNotificationListItem {
                notification,
                linear_notification: *linear_notification,
                is_selected,
                on_select,
            }
        },
        ThirdPartyItemData::GoogleCalendarEvent(google_calendar_event) => rsx! {
            GoogleCalendarEventListItem {
                notification,
                google_calendar_event: *google_calendar_event,
                is_selected,
                on_select,
            }
        },
        ThirdPartyItemData::GoogleDriveComment(google_drive_comment) => rsx! {
            GoogleDriveCommentListItem {
                notification,
                google_drive_comment: *google_drive_comment,
                is_selected,
                on_select,
            }
        },
        ThirdPartyItemData::GoogleMailThread(google_mail_thread) => rsx! {
            GoogleMailThreadListItem {
                notification,
                google_mail_thread: *google_mail_thread,
                is_selected,
                on_select,
            }
        },
        ThirdPartyItemData::SlackReaction(slack_reaction) => rsx! {
            SlackReactionNotificationListItem {
                notification,
                slack_reaction: *slack_reaction,
                is_selected,
                on_select,
            },
        },
        ThirdPartyItemData::SlackThread(_) => rsx! {
            SlackThreadNotificationListItem { notification, is_selected, on_select },
        },
        ThirdPartyItemData::TodoistItem(todoist_item) => rsx! {
            TodoistNotificationListItem {
                notification,
                todoist_item: *todoist_item,
                is_selected,
                on_select,
            }
        },
        ThirdPartyItemData::TickTickItem(ticktick_item) => rsx! {
            TickTickNotificationListItem {
                notification,
                ticktick_item: *ticktick_item,
                is_selected,
                on_select,
            }
        },
        ThirdPartyItemData::NotionComment(notion_comment) => rsx! {
            NotionCommentListItem {
                notification,
                page_title: notion_comment.page.title,
                is_selected,
                on_select,
            }
        },
        ThirdPartyItemData::NotionBlock(notion_block) => rsx! {
            NotionBlockListItem {
                notification,
                page_title: notion_block.page.title,
                is_selected,
                on_select,
            }
        },
        ThirdPartyItemData::LinearIssue(_) => rsx! {},
        ThirdPartyItemData::WebPage(web_page) => rsx! {
            WebPageNotificationListItem {
                notification,
                web_page: *web_page,
                is_selected,
                on_select
            }
        },
    }
}

#[component]
pub fn TaskListItem(
    task: ReadSignal<Task>,
    is_selected: ReadSignal<bool>,
    on_select: EventHandler<()>,
) -> Element {
    match task().source_item.data {
        ThirdPartyItemData::TodoistItem(todoist_item) => rsx! {
            TodoistTaskListItem {
                task,
                todoist_item: *todoist_item,
                is_selected,
                on_select,
            }
        },
        ThirdPartyItemData::LinearIssue(linear_issue) => rsx! {
            LinearTaskListItem {
                task,
                linear_issue: *linear_issue,
                is_selected,
                on_select,
            }
        },
        ThirdPartyItemData::SlackReaction(slack_reaction) => rsx! {
            SlackReactionTaskListItem {
                task,
                slack_reaction: *slack_reaction,
                is_selected,
                on_select,
            }
        },
        ThirdPartyItemData::TickTickItem(ticktick_item) => rsx! {
            TickTickTaskListItem {
                task,
                ticktick_item: *ticktick_item,
                is_selected,
                on_select,
            }
        },
        ThirdPartyItemData::SlackThread(_)
        | ThirdPartyItemData::LinearNotification(_)
        | ThirdPartyItemData::GithubNotification(_)
        | ThirdPartyItemData::GoogleMailThread(_)
        | ThirdPartyItemData::GoogleCalendarEvent(_)
        | ThirdPartyItemData::GoogleDriveComment(_)
        | ThirdPartyItemData::NotionComment(_)
        | ThirdPartyItemData::NotionBlock(_)
        | ThirdPartyItemData::WebPage(_) => rsx! {},
    }
}

#[component]
pub fn NotificationDetailsPreview(
    notification: ReadSignal<NotificationWithTask>,
    expand_details: ReadSignal<bool>,
) -> Element {
    match notification().source_item.data {
        ThirdPartyItemData::GithubNotification(github_notification) => {
            match github_notification.item {
                Some(GithubNotificationItem::GithubPullRequest(github_pull_request)) => rsx! {
                    GithubPullRequestPreview {
                        github_pull_request,
                        title: notification().title,
                        // Github's own marker ignores what was read in Universal Inbox
                        last_read_at: github_notification
                            .last_read_at
                            .max(notification().last_read_at),
                        expand_details
                    }
                },
                Some(GithubNotificationItem::GithubDiscussion(github_discussion)) => rsx! {
                    GithubDiscussionPreview {
                        github_discussion,
                        title: notification().title,
                        // Github's own marker ignores what was read in Universal Inbox
                        last_read_at: github_notification
                            .last_read_at
                            .max(notification().last_read_at),
                        expand_details
                    }
                },
                None => rsx! {
                    GithubNotificationDefaultPreview {
                        notification,
                        github_notification: *github_notification
                    }
                },
            }
        }
        ThirdPartyItemData::SlackReaction(slack_reaction) => match slack_reaction.item {
            SlackReactionItem::SlackMessage(slack_message) => rsx! {
                SlackMessagePreview { slack_message, title: notification().title }
            },
            SlackReactionItem::SlackFile(slack_file) => rsx! {
                SlackFilePreview { slack_file, title: notification().title }
            },
        },
        ThirdPartyItemData::SlackThread(slack_thread) => rsx! {
            SlackThreadPreview {
                slack_thread: *slack_thread,
                title: notification().title,
                expand_details
            }
        },
        ThirdPartyItemData::LinearNotification(linear_notification) => rsx! {
            LinearNotificationPreview {
                linear_notification: *linear_notification,
                expand_details
            }
        },
        ThirdPartyItemData::GoogleMailThread(google_mail_thread) => rsx! {
            GoogleMailThreadPreview {
                notification,
                google_mail_thread: *google_mail_thread,
                expand_details,
            }
        },
        ThirdPartyItemData::GoogleCalendarEvent(google_calendar_event) => rsx! {
            GoogleCalendarEventPreview {
                notification,
                google_calendar_event: *google_calendar_event,
                expand_details
            }
        },
        ThirdPartyItemData::GoogleDriveComment(google_drive_comment) => rsx! {
            GoogleDriveCommentPreview {
                notification,
                google_drive_comment: *google_drive_comment,
                expand_details
            }
        },
        ThirdPartyItemData::WebPage(web_page) => rsx! {
            WebPagePreview { notification, web_page: *web_page }
        },
        ThirdPartyItemData::NotionComment(notion_comment) => rsx! {
            NotionCommentPreview {
                notification,
                notion_comment: *notion_comment,
                expand_details
            }
        },
        ThirdPartyItemData::NotionBlock(notion_block) => rsx! {
            NotionBlockPreview { notion_block: *notion_block }
        },
        ThirdPartyItemData::LinearIssue(_)
        | ThirdPartyItemData::TodoistItem(_)
        | ThirdPartyItemData::TickTickItem(_) => rsx! {},
    }
}

#[component]
pub fn TaskDetailsPreview(task: ReadSignal<Task>, expand_details: ReadSignal<bool>) -> Element {
    match task().source_item.data {
        ThirdPartyItemData::TickTickItem(ticktick_item) => rsx! {
            TickTickTaskPreview { ticktick_item: *ticktick_item, task }
        },
        ThirdPartyItemData::TodoistItem(todoist_item) => rsx! {
            TodoistTaskPreview { todoist_item: *todoist_item, task }
        },
        ThirdPartyItemData::SlackReaction(slack_reaction) => rsx! {
            SlackReactionTaskPreview { slack_reaction: *slack_reaction, task }
        },
        ThirdPartyItemData::LinearIssue(linear_issue) => {
            // Show the issue's own title, so the name reads the same as it does
            // in Linear, and hand any renamed task-manager title to the
            // subtitle so both names stay visible.
            let source_title = linear_issue.render_task_title();
            let subtitle = task_manager_title_subtitle(&task(), &source_title);
            rsx! {
                LinearIssuePreview {
                    title: source_title,
                    subtitle,
                    linear_issue: *linear_issue,
                    linear_notification: None,
                    expand_details
                }
            }
        }
        ThirdPartyItemData::SlackThread(_)
        | ThirdPartyItemData::LinearNotification(_)
        | ThirdPartyItemData::GithubNotification(_)
        | ThirdPartyItemData::GoogleMailThread(_)
        | ThirdPartyItemData::GoogleCalendarEvent(_)
        | ThirdPartyItemData::GoogleDriveComment(_)
        | ThirdPartyItemData::NotionComment(_)
        | ThirdPartyItemData::NotionBlock(_)
        | ThirdPartyItemData::WebPage(_) => rsx! {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use wasm_bindgen_test::*;

    fn todoist(config: TodoistConfig) -> IntegrationProvider {
        IntegrationProvider::Todoist {
            context: None,
            config,
        }
    }

    fn ticktick(config: TickTickConfig) -> IntegrationProvider {
        IntegrationProvider::TickTick {
            context: None,
            config,
        }
    }

    #[wasm_bindgen_test]
    fn test_default_planning_project_is_the_task_manager_inbox() {
        assert_eq!(
            default_planning_project(&todoist(TodoistConfig {
                create_notification_from_inbox_task: false,
                ..Default::default()
            })),
            Some(TODOIST_INBOX_PROJECT)
        );
        assert_eq!(
            default_planning_project(&ticktick(TickTickConfig {
                create_notification_from_inbox_task: false,
                ..Default::default()
            })),
            Some(TICKTICK_INBOX_PROJECT)
        );
    }

    #[wasm_bindgen_test]
    fn test_no_default_planning_project_when_inbox_tasks_create_notifications() {
        assert_eq!(
            default_planning_project(&todoist(TodoistConfig {
                create_notification_from_inbox_task: true,
                ..Default::default()
            })),
            None
        );
        assert_eq!(
            default_planning_project(&ticktick(TickTickConfig {
                create_notification_from_inbox_task: true,
                ..Default::default()
            })),
            None
        );
    }

    #[wasm_bindgen_test]
    fn test_no_default_planning_project_without_a_task_manager() {
        assert_eq!(default_planning_project(&IntegrationProvider::API), None);
    }
}
