use std::{
    fmt::{self, Display},
    str::FromStr,
};

use anyhow::anyhow;
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, ParseError, TimeDelta, TimeZone, Utc};
use chrono_tz::Tz;
use clap::ValueEnum;
use num_enum::{IntoPrimitive, TryFromPrimitive};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_repr::{Deserialize_repr, Serialize_repr};
use serde_with::serde_as;
use strum::{Display, EnumIter, EnumString, IntoStaticStr};
use url::Url;
use uuid::Uuid;
use validator::Validate;

use crate::{
    HasHtmlUrl,
    context::{ContextId, ContextSummary},
    integration_connection::integrations::task_time_config::TaskTimeConfig,
    integration_connection::provider::{IntegrationProviderKind, IntegrationProviderSource},
    notification::Notification,
    task::integrations::todoist::DEFAULT_TODOIST_HTML_URL,
    third_party::integrations::ticktick::DEFAULT_TICKTICK_HTML_URL,
    third_party::item::{
        ThirdPartyItem, ThirdPartyItemData, ThirdPartyItemSource, ThirdPartyItemSourceKind,
    },
    user::UserId,
    utils::default_value::DefaultValue,
};

pub mod destination;
pub mod integrations;
pub mod service;

pub use destination::{
    DefaultProject, DefaultProjectIssue, ProjectReference, TaskDestination, TaskProject,
};

#[serde_as]
#[derive(Debug, Serialize, Deserialize, Clone, JsonSchema)]
pub struct Task {
    pub id: TaskId,
    pub title: String,
    pub body: String,
    pub status: TaskStatus,
    pub completed_at: Option<DateTime<Utc>>,
    pub priority: TaskPriority,
    pub due_at: Option<DueDate>,
    pub tags: Vec<String>,
    pub parent_id: Option<TaskId>,
    /// The binding of the task to its context, by id
    pub context_id: ContextId,
    /// The context `context_id` points to, as readers display it. Filled when the task is read
    /// from storage, never written.
    #[serde(default)]
    pub context: Option<ContextSummary>,
    pub is_recurring: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub kind: TaskSourceKind,
    pub source_item: ThirdPartyItem,
    pub sink_item: Option<ThirdPartyItem>,
    pub user_id: UserId,
}

impl PartialEq for Task {
    fn eq(&self, other: &Self) -> bool {
        self.title == other.title
            && self.body == other.body
            && self.status == other.status
            && self.priority == other.priority
            && self.due_at == other.due_at
            && self.tags == other.tags
            && self.parent_id == other.parent_id
            && self.context_id == other.context_id
            && self.is_recurring == other.is_recurring
            && self.kind == other.kind
            && self.source_item.id == other.source_item.id
            && self.sink_item.as_ref().map(|tpi| tpi.id)
                == other.sink_item.as_ref().map(|tpi| tpi.id)
            && self.user_id == other.user_id
    }
}

#[serde_as]
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, JsonSchema)]
pub struct TaskSummary {
    pub id: TaskId,
    pub source_id: String,
    pub title: String,
    pub body: String,
    pub priority: TaskPriority,
    pub due_at: Option<DueDate>,
    pub tags: Vec<String>,
    pub context_id: ContextId,
    /// Display only
    pub context_name: Option<String>,
}

impl fmt::Display for TaskSummary {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.title)
    }
}

#[serde_as]
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, JsonSchema)]
pub struct TaskSummaryWithStatus {
    pub id: TaskId,
    pub title: String,
    pub body: String,
    pub status: TaskStatus,
    pub completed_at: Option<DateTime<Utc>>,
    pub priority: TaskPriority,
    pub due_at: Option<DueDate>,
    pub tags: Vec<String>,
    pub parent_id: Option<TaskId>,
    pub context_id: ContextId,
    /// Display only
    pub context_name: Option<String>,
    pub is_recurring: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub kind: TaskSourceKind,
    pub user_id: UserId,
}

impl From<Task> for TaskSummaryWithStatus {
    fn from(t: Task) -> Self {
        Self {
            id: t.id,
            title: t.title,
            body: t.body,
            status: t.status,
            completed_at: t.completed_at,
            priority: t.priority,
            due_at: t.due_at,
            tags: t.tags,
            parent_id: t.parent_id,
            context_id: t.context_id,
            context_name: t.context.map(|context| context.name),
            is_recurring: t.is_recurring,
            created_at: t.created_at,
            updated_at: t.updated_at,
            kind: t.kind,
            user_id: t.user_id,
        }
    }
}

#[serde_as]
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, Hash, JsonSchema)]
pub struct ProjectSummary {
    pub source_id: ProjectId,
    pub name: String,
}

impl fmt::Display for ProjectSummary {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.name)
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, Hash, JsonSchema)]
#[serde(transparent)]
pub struct ProjectId(pub String);

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<&str> for ProjectId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for ProjectId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<ProjectId> for String {
    fn from(project_id: ProjectId) -> Self {
        project_id.0
    }
}

impl Task {
    /// The task manager the task lives in: its own for a Todoist or TickTick task, its sink's for
    /// a task synced to one (a Linear issue synced to TickTick). `None` for any other task.
    pub fn task_manager(&self) -> Option<IntegrationProviderKind> {
        match self.kind {
            TaskSourceKind::Todoist => Some(IntegrationProviderKind::Todoist),
            TaskSourceKind::TickTick => Some(IntegrationProviderKind::TickTick),
            _ => match self.sink_item.as_ref()?.get_third_party_item_source_kind() {
                ThirdPartyItemSourceKind::Todoist => Some(IntegrationProviderKind::Todoist),
                ThirdPartyItemSourceKind::TickTick => Some(IntegrationProviderKind::TickTick),
                _ => None,
            },
        }
    }

    /// Whether the task sits in its task manager's inbox, by identity, never by the project
    /// name: the inbox context flag for Todoist, the TickTick inbox project id for TickTick.
    ///
    /// `todoist_inbox`: the user's Todoist inbox context, if mirrored
    pub fn is_in_inbox(&self, todoist_inbox: Option<ContextId>) -> bool {
        let in_todoist_inbox = || Some(self.context_id) == todoist_inbox;
        match self.kind {
            TaskSourceKind::Todoist => in_todoist_inbox(),
            TaskSourceKind::TickTick => is_in_ticktick_inbox(&self.source_item),
            _ => match &self.sink_item {
                Some(sink_item) => match sink_item.get_third_party_item_source_kind() {
                    ThirdPartyItemSourceKind::Todoist => in_todoist_inbox(),
                    ThirdPartyItemSourceKind::TickTick => is_in_ticktick_inbox(sink_item),
                    _ => false,
                },
                _ => false,
            },
        }
    }

    pub fn get_html_project_url(&self) -> Url {
        let Some(sink_item) = &self.sink_item else {
            return DEFAULT_TODOIST_HTML_URL.parse::<Url>().unwrap();
        };
        match &sink_item.data {
            ThirdPartyItemData::TodoistItem(todoist_task) => format!(
                "{DEFAULT_TODOIST_HTML_URL}project/{}",
                todoist_task.project_id
            )
            .parse::<Url>()
            .unwrap(),
            ThirdPartyItemData::TickTickItem(ticktick_task) => format!(
                "{}#p/{}",
                DEFAULT_TICKTICK_HTML_URL, ticktick_task.project_id
            )
            .parse::<Url>()
            .unwrap(),
            _ => DEFAULT_TODOIST_HTML_URL.parse::<Url>().unwrap(),
        }
    }
}

/// TickTick inbox tasks carry the project id `inbox{userTickTickId}`
fn is_in_ticktick_inbox(item: &ThirdPartyItem) -> bool {
    match &item.data {
        ThirdPartyItemData::TickTickItem(ticktick_item) => {
            is_ticktick_inbox_project_id(&ticktick_item.project_id)
        }
        _ => false,
    }
}

/// Whether a TickTick project id is the user's inbox: `inbox{userTickTickId}`
pub fn is_ticktick_inbox_project_id(project_id: &str) -> bool {
    project_id.starts_with("inbox")
}

impl HasHtmlUrl for Task {
    fn get_html_url(&self) -> Url {
        self.source_item.get_html_url()
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Copy, Clone, Eq, Hash, JsonSchema)]
#[serde(transparent)]
pub struct TaskId(pub Uuid);

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<Uuid> for TaskId {
    fn from(uuid: Uuid) -> Self {
        Self(uuid)
    }
}

impl From<TaskId> for Uuid {
    fn from(task_id: TaskId) -> Self {
        task_id.0
    }
}

impl FromStr for TaskId {
    type Err = uuid::Error;

    fn from_str(uuid: &str) -> Result<Self, Self::Err> {
        Ok(Self(Uuid::parse_str(uuid)?))
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, JsonSchema)]
#[serde(tag = "type", content = "content")]
pub enum DueDate {
    Date(NaiveDate),
    DateTime(NaiveDateTime),
    DateTimeWithTz(DateTime<Utc>),
}

impl DueDate {
    pub fn display_date(&self) -> String {
        match self {
            DueDate::Date(date) => date.format("%Y-%m-%d").to_string(),
            DueDate::DateTime(datetime) => datetime.format("%Y-%m-%d").to_string(),
            DueDate::DateTimeWithTz(datetime) => datetime.format("%Y-%m-%d").to_string(),
        }
    }
}

impl FromStr for DueDate {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Ok(date) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
            return Ok(DueDate::Date(date));
        }

        if let Ok(datetime) = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S") {
            return Ok(DueDate::DateTime(datetime));
        }

        if let Ok(datetime) = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M") {
            return Ok(DueDate::DateTime(datetime));
        }

        DateTime::parse_from_rfc3339(s)
            .map(|datetime| DueDate::DateTimeWithTz(datetime.with_timezone(&Utc)))
    }
}

impl Display for DueDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            DueDate::Date(date) => date.format("%Y-%m-%d"),
            DueDate::DateTime(datetime) => datetime.format("%Y-%m-%dT%H:%M:%S"),
            DueDate::DateTimeWithTz(datetime) => datetime.format("%Y-%m-%dT%H:%M:%SZ"),
        };
        write!(f, "{s}")
    }
}

#[derive(
    Debug,
    Serialize,
    Deserialize,
    PartialEq,
    Clone,
    Eq,
    EnumString,
    Display,
    EnumIter,
    IntoStaticStr,
)]
#[serde(tag = "type", content = "content")]
pub enum PresetDueDate {
    Today,
    Tomorrow,
    ThisWeekend,
    NextWeek,
}

impl DueDate {
    pub fn from_preset(current_date: NaiveDate, preset: PresetDueDate) -> Self {
        match preset {
            PresetDueDate::Today => DueDate::Date(current_date),
            PresetDueDate::Tomorrow => {
                DueDate::Date(current_date + TimeDelta::try_days(1).unwrap())
            }
            PresetDueDate::ThisWeekend => {
                let today = current_date;
                let days_until_saturday = if today.weekday().num_days_from_monday() == 5 {
                    7
                } else {
                    5 - today.weekday().num_days_from_monday()
                };
                let next_saturday =
                    today + TimeDelta::try_days(days_until_saturday as i64).unwrap();
                DueDate::Date(next_saturday)
            }
            PresetDueDate::NextWeek => {
                let today = current_date;
                let days_until_next_monday = 7 - today.weekday().num_days_from_monday();
                let next_monday =
                    today + TimeDelta::try_days(days_until_next_monday as i64).unwrap();
                DueDate::Date(next_monday)
            }
        }
    }
}

impl From<PresetDueDate> for DueDate {
    fn from(preset: PresetDueDate) -> Self {
        DueDate::from_preset(Utc::now().naive_utc().date(), preset)
    }
}

impl DueDate {
    /// Upgrade this due date to a timezone-aware datetime by applying a
    /// [`TaskTimeConfig`]: keep the date part, attach the configured
    /// time-of-day interpreted in the configured IANA timezone, and store the
    /// result as UTC ([`DueDate::DateTimeWithTz`]).
    ///
    /// Unknown timezone strings fall back to UTC. A nonexistent local time
    /// (spring-forward DST gap) falls back to interpreting the wall-clock time
    /// as UTC rather than dropping the time entirely.
    pub fn with_time_config(self, time_config: &TaskTimeConfig) -> Self {
        let date = match self {
            DueDate::Date(date) => date,
            DueDate::DateTime(datetime) => datetime.date(),
            DueDate::DateTimeWithTz(datetime) => datetime.date_naive(),
        };
        let naive = date.and_time(time_config.time);
        let tz: Tz = time_config.timezone.parse().unwrap_or(chrono_tz::UTC);
        let utc = tz
            .from_local_datetime(&naive)
            .earliest()
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|| DateTime::from_naive_utc_and_offset(naive, Utc));
        DueDate::DateTimeWithTz(utc)
    }
}

impl From<NaiveDate> for DueDate {
    fn from(date: NaiveDate) -> Self {
        DueDate::Date(date)
    }
}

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
    JsonSchema,
)]
pub enum TaskStatus {
    Active,
    Done,
    Deleted,
}

/// Maximum length, in characters, of a task title set by a user.
pub const TASK_TITLE_MAX_LENGTH: u64 = 1024;
/// Maximum length, in characters, of a task body set by a user.
pub const TASK_BODY_MAX_LENGTH: u64 = 65_536;
/// A user's request to create a task. Callers validate it (`Validate`) at the
/// request boundary (HTTP, MCP).
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, JsonSchema, Validate)]
#[serde(deny_unknown_fields)]
pub struct TaskCreation {
    #[validate(length(min = 1, max = TASK_TITLE_MAX_LENGTH))]
    pub title: String,
    #[validate(length(max = TASK_BODY_MAX_LENGTH))]
    pub body: Option<String>,
    /// The project to create the task in, by id: a context id (see `search_contexts`), or a
    /// TickTick project id for TickTick. Omitted: the task manager's inbox, or the parent's
    /// project.
    pub destination: Option<TaskDestination>,
    pub due_at: Option<DueDate>,
    pub priority: TaskPriority,
    pub task_provider_kind: Option<IntegrationProviderKind>,
    #[serde(default)]
    pub time_config: Option<TaskTimeConfig>,
    /// The task to create this one under, in the parent's project. TickTick only.
    #[serde(default)]
    pub parent_id: Option<TaskId>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct TaskCreationConfig {
    /// The integration's stored default project, `None`: the task manager's inbox
    pub target_project: Option<ProjectReference>,
    /// The project a new task starts in, resolved from `target_project` by the task service
    /// (once per sync) before the task is built
    #[serde(default)]
    pub project: Option<TaskProject>,
    pub due_at: Option<DueDate>,
    pub priority: TaskPriority,
    pub task_manager_provider_kind: Option<IntegrationProviderKind>,
    #[serde(default)]
    pub time_config: Option<TaskTimeConfig>,
}

#[serde_as]
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
pub struct CreateOrUpdateTaskRequest {
    pub id: TaskId,
    /// The title an integration wants the task to carry.
    ///
    /// The `default_value` seeds the title when the task is created. The
    /// `value` is only set by integrations that *own* the title — the user's own
    /// task managers (Todoist, TickTick). Source-only integrations (Linear,
    /// Slack) leave it `None` so a sync never overwrites a rename.
    pub title: DefaultValue<String>,
    pub body: String,
    pub status: TaskStatus,
    pub completed_at: Option<DateTime<Utc>>,
    pub priority: TaskPriority,
    pub due_at: DefaultValue<Option<DueDate>>,
    pub tags: Vec<String>,
    /// The binding to the task's context, same ownership as `title`: the `default_value` seeds
    /// it at creation, the `value` is only set by the integration that owns the project (Todoist,
    /// once its context exists). Linear and Slack only seed it, so a sync never undoes a move.
    pub context_id: DefaultValue<ContextId>,
    pub is_recurring: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub kind: TaskSourceKind,
    pub source_item: ThirdPartyItem,
    pub sink_item: Option<ThirdPartyItem>,
    pub user_id: UserId,
}

impl From<CreateOrUpdateTaskRequest> for Task {
    fn from(request: CreateOrUpdateTaskRequest) -> Self {
        Task {
            id: request.id,
            title: request.title.into_value(),
            body: request.body,
            status: request.status,
            completed_at: request.completed_at,
            priority: request.priority,
            due_at: request.due_at.into_value(),
            tags: request.tags,
            parent_id: None,
            context_id: request.context_id.into_value(),
            context: None,
            is_recurring: request.is_recurring,
            created_at: request.created_at,
            updated_at: request.updated_at,
            kind: request.kind,
            source_item: request.source_item,
            sink_item: request.sink_item,
            user_id: request.user_id,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TaskPlanning {
    /// `None`: the task manager's inbox
    pub destination: Option<TaskDestination>,
    pub due_at: Option<DueDate>,
    pub priority: TaskPriority,
    #[serde(default)]
    pub time_config: Option<TaskTimeConfig>,
}

#[derive(
    Serialize_repr,
    Deserialize_repr,
    PartialEq,
    Debug,
    Clone,
    Eq,
    Copy,
    TryFromPrimitive,
    IntoPrimitive,
    Default,
    Ord,
    PartialOrd,
)]
#[repr(u8)]
pub enum TaskPriority {
    P1 = 1,
    P2 = 2,
    P3 = 3,
    #[default]
    P4 = 4,
}

// `Serialize_repr` makes `TaskPriority` serialize as a 1-4 integer. The
// matching JSON Schema is hand-written because schemars otherwise emits a
// string-tagged enum based on the variant names.
impl JsonSchema for TaskPriority {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("TaskPriority")
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "integer",
            "enum": [1, 2, 3, 4],
            "description": "Task priority: 1 = highest, 4 = lowest."
        })
    }

    fn inline_schema() -> bool {
        true
    }
}

impl FromStr for TaskPriority {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "1" => Ok(TaskPriority::P1),
            "2" => Ok(TaskPriority::P2),
            "3" => Ok(TaskPriority::P3),
            "4" => Ok(TaskPriority::P4),
            _ => Err(format!("Invalid task priority: {s}")),
        }
    }
}

impl Display for TaskPriority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", (*self as i32))
    }
}

// Synchronization sources for tasks
#[derive(
    Serialize,
    Deserialize,
    Copy,
    Clone,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    ValueEnum,
    Debug,
    EnumString,
    Display,
    EnumIter,
    IntoStaticStr,
    JsonSchema,
)]
pub enum TaskSyncSourceKind {
    Todoist,
    TickTick,
    Linear,
}

#[derive(
    Serialize,
    Deserialize,
    Copy,
    Clone,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    ValueEnum,
    Debug,
    EnumString,
    Display,
    EnumIter,
    IntoStaticStr,
    JsonSchema,
)]
pub enum TaskSourceKind {
    Todoist,
    TickTick,
    Slack,
    Linear,
}

impl TryFrom<ThirdPartyItemSourceKind> for TaskSourceKind {
    type Error = anyhow::Error;

    fn try_from(source_kind: ThirdPartyItemSourceKind) -> Result<Self, Self::Error> {
        match source_kind {
            ThirdPartyItemSourceKind::Todoist => Ok(Self::Todoist),
            ThirdPartyItemSourceKind::TickTick => Ok(Self::TickTick),
            ThirdPartyItemSourceKind::LinearIssue => Ok(Self::Linear),
            ThirdPartyItemSourceKind::SlackReaction => Ok(Self::Slack),
            _ => Err(anyhow!(
                "ThirdPartyItemSourceKind {source_kind} is not a valid TaskSourceKind"
            )),
        }
    }
}

impl TryFrom<IntegrationProviderKind> for TaskSyncSourceKind {
    type Error = anyhow::Error;

    fn try_from(provider_kind: IntegrationProviderKind) -> Result<Self, Self::Error> {
        match provider_kind {
            IntegrationProviderKind::Todoist => Ok(Self::Todoist),
            IntegrationProviderKind::TickTick => Ok(Self::TickTick),
            IntegrationProviderKind::Linear => Ok(Self::Linear),
            _ => Err(anyhow!(
                "IntegrationProviderKind {provider_kind} is not a valid TaskSyncSourceKind"
            )),
        }
    }
}

impl From<TaskSyncSourceKind> for IntegrationProviderKind {
    fn from(source_kind: TaskSyncSourceKind) -> Self {
        match source_kind {
            TaskSyncSourceKind::Todoist => IntegrationProviderKind::Todoist,
            TaskSyncSourceKind::TickTick => IntegrationProviderKind::TickTick,
            TaskSyncSourceKind::Linear => IntegrationProviderKind::Linear,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
pub struct TaskCreationResult {
    pub task: Task,
    pub notifications: Vec<Notification>,
}

pub trait TaskSource: IntegrationProviderSource {
    fn get_task_source_kind(&self) -> TaskSourceKind;
}

#[cfg(test)]
mod tests {

    mod request_validation {
        use super::super::{service::TaskPatch, *};
        use rstest::*;

        fn task_creation(title: &str) -> TaskCreation {
            TaskCreation {
                title: title.to_string(),
                body: None,
                destination: None,
                due_at: None,
                priority: TaskPriority::P4,
                task_provider_kind: None,
                time_config: None,
                parent_id: None,
            }
        }

        fn chars(count: u64) -> String {
            "é".repeat(count as usize)
        }

        #[rstest]
        #[case::title_at_limit(task_creation(&chars(TASK_TITLE_MAX_LENGTH)), true)]
        #[case::empty_title(task_creation(""), false)]
        #[case::title_too_long(task_creation(&chars(TASK_TITLE_MAX_LENGTH + 1)), false)]
        #[case::body_at_limit(
            TaskCreation { body: Some(chars(TASK_BODY_MAX_LENGTH)), ..task_creation("t") },
            true
        )]
        #[case::body_too_long(
            TaskCreation { body: Some(chars(TASK_BODY_MAX_LENGTH + 1)), ..task_creation("t") },
            false
        )]
        fn test_validate_task_creation(#[case] creation: TaskCreation, #[case] is_valid: bool) {
            assert_eq!(creation.validate().is_ok(), is_valid);
        }

        #[rstest]
        #[case::empty_patch(TaskPatch::default(), true)]
        #[case::title_at_limit(
            TaskPatch { title: Some(chars(TASK_TITLE_MAX_LENGTH)), ..Default::default() },
            true
        )]
        #[case::empty_title(TaskPatch { title: Some(String::new()), ..Default::default() }, false)]
        #[case::title_too_long(
            TaskPatch { title: Some(chars(TASK_TITLE_MAX_LENGTH + 1)), ..Default::default() },
            false
        )]
        #[case::body_too_long(
            TaskPatch { body: Some(chars(TASK_BODY_MAX_LENGTH + 1)), ..Default::default() },
            false
        )]
        fn test_validate_task_patch(#[case] patch: TaskPatch, #[case] is_valid: bool) {
            assert_eq!(patch.validate().is_ok(), is_valid);
        }

        #[rstest]
        fn test_task_requests_reject_unknown_fields() {
            assert!(
                serde_json::from_str::<TaskPatch>(r#"{"title": "t", "user_id": "x"}"#).is_err()
            );
            assert!(
                serde_json::from_str::<TaskCreation>(
                    r#"{"title": "t", "priority": 4, "user_id": "x"}"#
                )
                .is_err()
            );
            assert!(
                serde_json::from_str::<TaskCreation>(r#"{"title": "t", "priority": 4}"#).is_ok()
            );
        }
    }

    mod due_date_parsing {
        use super::super::*;
        use pretty_assertions::assert_eq;
        use rstest::*;

        #[rstest]
        fn test_parse_due_date_for_naive_date() {
            assert_eq!(
                "2022-01-02".parse::<DueDate>().unwrap(),
                DueDate::Date(NaiveDate::from_ymd_opt(2022, 1, 2).unwrap())
            );
        }

        #[rstest]
        fn test_parse_due_date_for_naive_datetime() {
            assert_eq!(
                "2022-01-02T11:43:02".parse::<DueDate>().unwrap(),
                DueDate::DateTime(
                    NaiveDate::from_ymd_opt(2022, 1, 2)
                        .unwrap()
                        .and_hms_opt(11, 43, 2)
                        .unwrap()
                )
            );
        }

        #[rstest]
        fn test_parse_due_date_for_naive_datetime_without_seconds() {
            assert_eq!(
                "2022-01-02T11:43".parse::<DueDate>().unwrap(),
                DueDate::DateTime(
                    NaiveDate::from_ymd_opt(2022, 1, 2)
                        .unwrap()
                        .and_hms_opt(11, 43, 0)
                        .unwrap()
                )
            );
        }

        #[rstest]
        fn test_parse_due_date_for_datetime_with_timezone() {
            assert_eq!(
                "2022-01-02T11:43:02.000000Z".parse::<DueDate>().unwrap(),
                DueDate::DateTimeWithTz(DateTime::from_naive_utc_and_offset(
                    NaiveDate::from_ymd_opt(2022, 1, 2)
                        .unwrap()
                        .and_hms_opt(11, 43, 2)
                        .unwrap(),
                    Utc
                ))
            );
        }

        #[rstest]
        fn test_parse_due_date_for_wrong_date_format() {
            assert_eq!("2022-01-02T".parse::<DueDate>().is_err(), true);
        }
    }

    mod task_priority_parsing {
        use super::super::*;
        use pretty_assertions::assert_eq;
        use rstest::*;

        #[rstest]
        #[case("1", TaskPriority::P1)]
        #[case("2", TaskPriority::P2)]
        #[case("3", TaskPriority::P3)]
        #[case("4", TaskPriority::P4)]
        fn test_parse_task_priority(#[case] string_prio: &str, #[case] priority: TaskPriority) {
            assert_eq!(string_prio.parse::<TaskPriority>().unwrap(), priority);
        }

        #[rstest]
        fn test_parse_due_date_for_wrong_date_format() {
            assert_eq!("5".parse::<TaskPriority>().is_err(), true);
        }
    }

    mod with_time_config {
        use super::super::*;
        use chrono::NaiveTime;
        use pretty_assertions::assert_eq;
        use rstest::*;

        fn cfg(time: NaiveTime, timezone: &str) -> TaskTimeConfig {
            TaskTimeConfig {
                time,
                duration_minutes: None,
                timezone: timezone.to_string(),
            }
        }

        #[rstest]
        fn test_applies_time_in_timezone_as_utc() {
            // 09:00 in Europe/Paris (UTC+1 in January) -> 08:00 UTC
            let due =
                DueDate::Date(NaiveDate::from_ymd_opt(2024, 1, 10).unwrap()).with_time_config(
                    &cfg(NaiveTime::from_hms_opt(9, 0, 0).unwrap(), "Europe/Paris"),
                );
            assert_eq!(
                due,
                DueDate::DateTimeWithTz(DateTime::from_naive_utc_and_offset(
                    NaiveDate::from_ymd_opt(2024, 1, 10)
                        .unwrap()
                        .and_hms_opt(8, 0, 0)
                        .unwrap(),
                    Utc
                ))
            );
        }

        #[rstest]
        fn test_utc_timezone_keeps_wall_clock() {
            let due = DueDate::Date(NaiveDate::from_ymd_opt(2024, 6, 1).unwrap())
                .with_time_config(&cfg(NaiveTime::from_hms_opt(14, 30, 0).unwrap(), "UTC"));
            assert_eq!(
                due,
                DueDate::DateTimeWithTz(DateTime::from_naive_utc_and_offset(
                    NaiveDate::from_ymd_opt(2024, 6, 1)
                        .unwrap()
                        .and_hms_opt(14, 30, 0)
                        .unwrap(),
                    Utc
                ))
            );
        }

        #[rstest]
        fn test_unknown_timezone_falls_back_to_utc() {
            let due = DueDate::Date(NaiveDate::from_ymd_opt(2024, 6, 1).unwrap()).with_time_config(
                &cfg(NaiveTime::from_hms_opt(10, 0, 0).unwrap(), "Not/AZone"),
            );
            assert_eq!(
                due,
                DueDate::DateTimeWithTz(DateTime::from_naive_utc_and_offset(
                    NaiveDate::from_ymd_opt(2024, 6, 1)
                        .unwrap()
                        .and_hms_opt(10, 0, 0)
                        .unwrap(),
                    Utc
                ))
            );
        }

        #[rstest]
        fn test_replaces_existing_time_part() {
            // Starting from a DateTime, only the date is kept; the new time wins.
            let due = DueDate::DateTime(
                NaiveDate::from_ymd_opt(2024, 6, 1)
                    .unwrap()
                    .and_hms_opt(23, 59, 0)
                    .unwrap(),
            )
            .with_time_config(&cfg(NaiveTime::from_hms_opt(8, 0, 0).unwrap(), "UTC"));
            assert_eq!(
                due,
                DueDate::DateTimeWithTz(DateTime::from_naive_utc_and_offset(
                    NaiveDate::from_ymd_opt(2024, 6, 1)
                        .unwrap()
                        .and_hms_opt(8, 0, 0)
                        .unwrap(),
                    Utc
                ))
            );
        }
    }

    mod from_preset_due_date {
        use super::super::*;
        use pretty_assertions::assert_eq;
        use rstest::*;

        #[rstest]
        fn test_from_today_preset_to_due_date() {
            assert_eq!(
                DueDate::from_preset(
                    NaiveDate::from_ymd_opt(2024, 1, 10).unwrap(),
                    PresetDueDate::Today
                ),
                DueDate::Date(NaiveDate::from_ymd_opt(2024, 1, 10).unwrap())
            );
        }

        #[rstest]
        fn test_from_tomorrow_preset_to_due_date() {
            assert_eq!(
                DueDate::from_preset(
                    NaiveDate::from_ymd_opt(2024, 1, 10).unwrap(),
                    PresetDueDate::Tomorrow
                ),
                DueDate::Date(NaiveDate::from_ymd_opt(2024, 1, 11).unwrap())
            );
        }

        #[rstest]
        fn test_from_tomorrow_preset_to_due_date_end_of_year() {
            assert_eq!(
                DueDate::from_preset(
                    NaiveDate::from_ymd_opt(2023, 12, 31).unwrap(),
                    PresetDueDate::Tomorrow
                ),
                DueDate::Date(NaiveDate::from_ymd_opt(2024, 1, 1).unwrap())
            );
        }

        #[rstest]
        fn test_from_this_weekend_preset_to_due_date() {
            assert_eq!(
                DueDate::from_preset(
                    NaiveDate::from_ymd_opt(2024, 1, 10).unwrap(), // Wednesday
                    PresetDueDate::ThisWeekend
                ),
                DueDate::Date(NaiveDate::from_ymd_opt(2024, 1, 13).unwrap())
            );
        }

        #[rstest]
        fn test_from_this_weekend_preset_to_due_date_on_saturday() {
            assert_eq!(
                DueDate::from_preset(
                    NaiveDate::from_ymd_opt(2024, 1, 6).unwrap(), // Saturday
                    PresetDueDate::ThisWeekend
                ),
                DueDate::Date(NaiveDate::from_ymd_opt(2024, 1, 13).unwrap())
            );
        }

        #[rstest]
        fn test_from_next_week_preset_to_due_date() {
            assert_eq!(
                DueDate::from_preset(
                    NaiveDate::from_ymd_opt(2024, 1, 10).unwrap(), // Wednesday
                    PresetDueDate::NextWeek
                ),
                DueDate::Date(NaiveDate::from_ymd_opt(2024, 1, 15).unwrap())
            );
        }

        #[rstest]
        fn test_from_next_week_preset_to_due_date_on_monday() {
            assert_eq!(
                DueDate::from_preset(
                    NaiveDate::from_ymd_opt(2024, 1, 8).unwrap(), // Monday
                    PresetDueDate::NextWeek
                ),
                DueDate::Date(NaiveDate::from_ymd_opt(2024, 1, 15).unwrap())
            );
        }
    }
}

#[cfg(test)]
mod enum_string_forms_tests {
    use super::*;
    use crate::utils::enum_string_forms::assert_enum_string_forms;

    #[test]
    fn preset_due_date_keeps_its_string_forms() {
        assert_enum_string_forms::<PresetDueDate>(&[
            "Today",
            "Tomorrow",
            "ThisWeekend",
            "NextWeek",
        ]);
    }

    #[test]
    fn task_status_keeps_its_string_forms() {
        assert_enum_string_forms::<TaskStatus>(&["Active", "Done", "Deleted"]);
    }

    #[test]
    fn task_sync_source_kind_keeps_its_string_forms() {
        assert_enum_string_forms::<TaskSyncSourceKind>(&["Todoist", "TickTick", "Linear"]);
    }

    #[test]
    fn task_source_kind_keeps_its_string_forms() {
        assert_enum_string_forms::<TaskSourceKind>(&["Todoist", "TickTick", "Slack", "Linear"]);
    }
}
