use std::{sync::Arc, time::Instant};

use apalis::prelude::*;
use chrono::{DateTime, Utc};
use opentelemetry::trace::Status;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::{error, info};
use tracing_opentelemetry::OpenTelemetrySpanExt;

use universal_inbox::{
    audit::AuditActor,
    notification::{NotificationId, service::NotificationPatch},
    user::UserId,
};

use crate::observability::{ErrorChain, attr};
use crate::{
    integrations::slack::SlackService,
    universal_inbox::{
        UniversalInboxError,
        audit::{actor_context::with_actor, service::AuditService},
        integration_connection::service::{
            GrantRevocationRetryPolicy, IntegrationConnectionService,
        },
        notification::service::NotificationService,
        realtime::{EventPublisher, with_event_scope},
        task::service::TaskService,
        third_party::service::ThirdPartyItemService,
    },
};

pub mod cron;
pub mod dead_letter;
pub mod envelope;
pub mod metrics;
pub mod notion;
pub mod oauth;
pub mod slack;
pub mod sync;

pub use envelope::{JobEnvelope, JobMakeSpan, JobStorage, connect_job_storage, push_job};

#[expect(
    clippy::large_enum_variant,
    reason = "a job is serialized to the queue right after it is built, so the size gap only affects short-lived values"
)]
#[derive(Debug, Serialize, Deserialize)]
pub enum UniversalInboxJob {
    SyncNotifications(sync::SyncNotificationsJob),
    SyncTasks(sync::SyncTasksJob),
    SlackPushEventCallback(slack::SlackPushEventCallbackJob),
    NotionWebhookEvent(notion::NotionWebhookEventJob),
    ProcessNotificationSideEffects {
        notification_id: NotificationId,
        patch: NotificationPatch,
        user_id: UserId,
    },
    RefreshOAuthTokens {
        minutes_before_expiry: i64,
    },
    RetryOAuthGrantRevocations {
        max_revocations: usize,
        retry_policy: GrantRevocationRetryPolicy,
    },
    PauseIntegrationConnections {
        inactivity_threshold_days: i64,
        /// Defaulted for jobs queued before it existed
        #[serde(
            default = "crate::configuration::default_pause_integration_connections_inactivity_warning_days"
        )]
        inactivity_warning_days: i64,
        failing_threshold_days: i64,
    },
    PurgeAuditEvents,
}

impl UniversalInboxJob {
    pub fn name(&self) -> &'static str {
        match self {
            Self::SyncNotifications(_) => "SyncNotifications",
            Self::SyncTasks(_) => "SyncTasks",
            Self::SlackPushEventCallback(_) => "SlackPushEventCallback",
            Self::NotionWebhookEvent(_) => "NotionWebhookEvent",
            Self::ProcessNotificationSideEffects { .. } => "ProcessNotificationSideEffects",
            Self::RefreshOAuthTokens { .. } => "RefreshOAuthTokens",
            Self::RetryOAuthGrantRevocations { .. } => "RetryOAuthGrantRevocations",
            Self::PauseIntegrationConnections { .. } => "PauseIntegrationConnections",
            Self::PurgeAuditEvents => "PurgeAuditEvents",
        }
    }

    /// The user the job works for, `None` for a job working for all users or not known
    /// before it runs (Slack and Notion events are resolved to a user by the job)
    pub fn user_id(&self) -> Option<UserId> {
        match self {
            Self::SyncNotifications(job) => job.user_id,
            Self::SyncTasks(job) => job.user_id,
            Self::ProcessNotificationSideEffects { user_id, .. } => Some(*user_id),
            Self::SlackPushEventCallback(_)
            | Self::NotionWebhookEvent(_)
            | Self::RefreshOAuthTokens { .. }
            | Self::RetryOAuthGrantRevocations { .. }
            | Self::PauseIntegrationConnections { .. }
            | Self::PurgeAuditEvents => None,
        }
    }
}

/// Runs a job. Its root span is the `process` consumer span made by
/// [`JobMakeSpan`], so the job's status and `error.type` are recorded on that
/// span.
#[expect(
    clippy::too_many_arguments,
    reason = "job dispatch: receives every service a job variant may need"
)]
pub async fn handle_universal_inbox_job(
    JobEnvelope {
        job,
        audit_actor,
        enqueued_at,
        ..
    }: JobEnvelope,
    task_id: TaskId,
    attempt: Attempt,
    notification_service: Data<Arc<RwLock<NotificationService>>>,
    task_service: Data<Arc<RwLock<TaskService>>>,
    integration_connection_service: Data<Arc<RwLock<IntegrationConnectionService>>>,
    third_party_item_service: Data<Arc<RwLock<ThirdPartyItemService>>>,
    slack_service: Data<Arc<SlackService>>,
    audit_service: Data<Arc<AuditService>>,
    event_publisher: Data<Arc<dyn EventPublisher>>,
) -> Result<(), UniversalInboxError> {
    let actor = job_audit_actor(&job, audit_actor);
    with_event_scope(
        Arc::clone(&event_publisher),
        with_actor(
            actor,
            run_universal_inbox_job(
                job,
                task_id,
                attempt,
                enqueued_at,
                notification_service,
                task_service,
                integration_connection_service,
                third_party_item_service,
                slack_service,
                audit_service,
            ),
        ),
    )
    .await
}

/// Audit actor of a job: the side effects of a notification change and the Slack and Notion
/// webhook events belong to whoever enqueued them, other jobs are system jobs triggered by them.
fn job_audit_actor(job: &UniversalInboxJob, enqueued_by: Option<AuditActor>) -> AuditActor {
    match (job, enqueued_by) {
        (
            UniversalInboxJob::ProcessNotificationSideEffects { .. }
            | UniversalInboxJob::SlackPushEventCallback(_)
            | UniversalInboxJob::NotionWebhookEvent(_),
            Some(actor),
        ) => actor,
        (job, enqueued_by) => AuditActor::System {
            job: job.name().to_string(),
            source: None,
            triggered_by: enqueued_by.map(Box::new),
        },
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "job dispatch: receives every service a job variant may need"
)]
async fn run_universal_inbox_job(
    job: UniversalInboxJob,
    task_id: TaskId,
    attempt: Attempt,
    enqueued_at: Option<DateTime<Utc>>,
    notification_service: Data<Arc<RwLock<NotificationService>>>,
    task_service: Data<Arc<RwLock<TaskService>>>,
    integration_connection_service: Data<Arc<RwLock<IntegrationConnectionService>>>,
    third_party_item_service: Data<Arc<RwLock<ThirdPartyItemService>>>,
    slack_service: Data<Arc<SlackService>>,
    audit_service: Data<Arc<AuditService>>,
) -> Result<(), UniversalInboxError> {
    let current_span = tracing::Span::current();
    let job_name = job.name();
    let metrics = metrics::job_metrics();
    metrics.job_started(job_name, attempt.current(), enqueued_at, Utc::now());
    let started_at = Instant::now();

    info!(
        { attr::JOB_ID } = task_id.to_string(),
        "Processing {} job",
        job.name()
    );
    let result = match job {
        UniversalInboxJob::SyncNotifications(job) => {
            sync::handle_sync_notifications(job, notification_service).await
        }
        UniversalInboxJob::SyncTasks(job) => sync::handle_sync_tasks(job, task_service).await,
        UniversalInboxJob::SlackPushEventCallback(job) => {
            slack::handle_slack_push_event(
                job,
                notification_service,
                task_service,
                integration_connection_service,
                third_party_item_service,
                slack_service,
            )
            .await
        }
        UniversalInboxJob::NotionWebhookEvent(job) => {
            notion::handle_notion_webhook_event(
                job,
                notification_service,
                integration_connection_service,
                third_party_item_service,
            )
            .await
        }
        UniversalInboxJob::ProcessNotificationSideEffects {
            notification_id,
            patch,
            user_id,
        } => {
            handle_process_notification_side_effects(
                notification_id,
                patch,
                user_id,
                notification_service,
            )
            .await
        }
        UniversalInboxJob::RefreshOAuthTokens {
            minutes_before_expiry,
        } => {
            oauth::refresh_oauth_tokens(
                (*integration_connection_service).clone(),
                None,
                minutes_before_expiry,
            )
            .await
        }
        UniversalInboxJob::RetryOAuthGrantRevocations {
            max_revocations,
            retry_policy,
        } => {
            oauth::retry_oauth_grant_revocations(
                (*integration_connection_service).clone(),
                max_revocations,
                retry_policy,
            )
            .await
        }
        UniversalInboxJob::PauseIntegrationConnections {
            inactivity_threshold_days,
            inactivity_warning_days,
            failing_threshold_days,
        } => {
            oauth::pause_integration_connections(
                (*integration_connection_service).clone(),
                inactivity_threshold_days,
                inactivity_warning_days,
                failing_threshold_days,
            )
            .await
        }
        UniversalInboxJob::PurgeAuditEvents => {
            audit_service.purge_expired_audit_events().await.map(|_| ())
        }
    };

    metrics.job_finished(
        job_name,
        started_at.elapsed(),
        result.as_ref().err().map(|err| err.error_type()),
    );

    match result {
        Ok(_) => {
            current_span.set_status(Status::Ok);
            info!(
                { attr::JOB_ID } = task_id.to_string(),
                "Successfully executed job"
            );
            Ok(())
        }
        Err(err) => {
            current_span.set_status(Status::error(err.to_string()));
            current_span.record(attr::ERROR_TYPE, err.error_type());
            error!(
                { attr::JOB_ID } = task_id.to_string(),
                { attr::ERROR } = &err as &dyn std::error::Error,
                { attr::ERROR_CHAIN } = %ErrorChain(&err),
                "Failed to execute job"
            );
            Err(err)
        }
    }
}

#[tracing::instrument(
    level = "debug",
    skip_all,
    fields(
        { attr::NOTIFICATION_ID } = notification_id.to_string(),
        { attr::USER_ID } = user_id.to_string()
    )
)]
async fn handle_process_notification_side_effects(
    notification_id: NotificationId,
    patch: NotificationPatch,
    user_id: UserId,
    notification_service: Data<Arc<RwLock<NotificationService>>>,
) -> Result<(), UniversalInboxError> {
    let service = notification_service.read().await;
    let mut transaction = service.begin().await?;

    let mut notification = service
        .get_notification(&mut transaction, notification_id, user_id)
        .await?
        .ok_or_else(|| {
            UniversalInboxError::ItemNotFound(format!(
                "Notification with ID {} not found for user {}",
                notification_id, user_id
            ))
        })?;
    // Apply side effects by calling patch_notification with side effects enabled
    service
        .apply_notification_side_effects(&mut transaction, &mut notification, &patch, true, user_id)
        .await?;

    transaction
        .commit()
        .await
        .map_err(|e| UniversalInboxError::from(anyhow::Error::from(e)))?;
    Ok(())
}
