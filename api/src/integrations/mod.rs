pub use universal_inbox_core::{mock, oauth2};

// tag: New notification integration
pub mod api;
pub mod github;
pub mod google_calendar;
pub mod google_drive;
pub mod google_mail;
pub mod google_oauth;
pub mod icalendar;
pub mod linear;
pub mod notion;
pub mod slack;
pub mod slack_oauth;
pub mod ticktick;
pub mod todoist;
pub mod todoist_oauth;

pub mod third_party {
    pub use universal_inbox_core::integration::source::ThirdPartyItemSourceService;
}

pub mod notification {
    pub use universal_inbox_core::integration::source::ThirdPartyNotificationSourceService;
}

pub mod task {
    pub use universal_inbox_core::integration::source::{
        ThirdPartyTaskService, ThirdPartyTaskSourceService,
    };
}

#[cfg(test)]
mod tests {
    use universal_inbox::third_party::integrations::{
        api::WebPage,
        github::GithubNotification,
        google_calendar::GoogleCalendarEvent,
        google_drive::GoogleDriveComment,
        google_mail::GoogleMailThread,
        linear::{LinearIssue, LinearNotification},
        notion::{NotionBlock, NotionComment},
        slack::{SlackReaction, SlackThread},
        ticktick::TickTickItem,
        todoist::TodoistItem,
    };
    use universal_inbox_core::integration::{
        Erased, ItemSync, NotificationItemHandler, TaskCreator, TaskItemHandler,
    };

    use super::{
        api::APIService, github::GithubService, google_calendar::GoogleCalendarService,
        google_drive::GoogleDriveService, google_mail::GoogleMailService, linear::LinearService,
        notion::NotionService, slack::SlackService, ticktick::TickTickService,
        todoist::TodoistService,
    };

    fn syncs_items<S, T>()
    where
        Erased<S, T>: ItemSync + 'static,
    {
    }

    fn handles_notifications<S, T>()
    where
        Erased<S, T>: NotificationItemHandler + 'static,
    {
    }

    fn handles_tasks<S, T>()
    where
        Erased<S, T>: TaskItemHandler + 'static,
    {
    }

    fn creates_tasks<S, T>()
    where
        Erased<S, T>: TaskCreator + 'static,
    {
    }

    #[test]
    fn every_integration_can_be_erased() {
        syncs_items::<APIService, WebPage>();
        syncs_items::<GithubService, GithubNotification>();
        syncs_items::<GoogleDriveService, GoogleDriveComment>();
        syncs_items::<GoogleMailService, GoogleMailThread>();
        syncs_items::<LinearService, LinearIssue>();
        syncs_items::<LinearService, LinearNotification>();
        syncs_items::<NotionService, NotionComment>();
        syncs_items::<SlackService, SlackThread>();
        syncs_items::<TickTickService, TickTickItem>();
        syncs_items::<TodoistService, TodoistItem>();

        handles_notifications::<APIService, WebPage>();
        handles_notifications::<GithubService, GithubNotification>();
        handles_notifications::<GoogleCalendarService, GoogleCalendarEvent>();
        handles_notifications::<GoogleDriveService, GoogleDriveComment>();
        handles_notifications::<GoogleMailService, GoogleMailThread>();
        handles_notifications::<LinearService, LinearNotification>();
        handles_notifications::<NotionService, NotionBlock>();
        handles_notifications::<NotionService, NotionComment>();
        handles_notifications::<SlackService, SlackReaction>();
        handles_notifications::<SlackService, SlackThread>();
        handles_notifications::<TickTickService, TickTickItem>();
        handles_notifications::<TodoistService, TodoistItem>();

        handles_tasks::<LinearService, LinearIssue>();
        handles_tasks::<SlackService, SlackReaction>();
        handles_tasks::<TickTickService, TickTickItem>();
        handles_tasks::<TodoistService, TodoistItem>();

        creates_tasks::<TickTickService, TickTickItem>();
        creates_tasks::<TodoistService, TodoistItem>();
    }
}
