use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use anyhow::{Context, anyhow};
use apalis::prelude::Data;
use futures::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use sqlx::{Acquire, Postgres, Transaction};
use tokio::sync::RwLock;
use tracing::{debug, info, warn};
use tracing_opentelemetry::OpenTelemetrySpanExt;

use universal_inbox::{
    integration_connection::{
        IntegrationConnection, IntegrationConnectionId, IntegrationConnectionStatus,
        config::IntegrationConnectionConfig,
        integrations::notion::NotionConfig,
        provider::{IntegrationProvider, IntegrationProviderKind},
    },
    notification::{NotificationStatus, service::NotificationPatch},
    third_party::{
        integrations::notion::{
            MentionChange, MentionedBlock, NotionBlock, NotionComment, mention_change,
        },
        item::{ThirdPartyItemFromSource, ThirdPartyItemKind},
    },
};

use crate::{
    integrations::notion::{
        NotionObjectCache, NotionService, RawNotionComment, RawNotionPage, is_access_denied,
        is_unsubscribed_without_new_mention, mentioned_user_ids_in_raw_rich_text,
        webhook::{NotionWebhookEvent, NotionWebhookEventType, NotionWebhookObject},
    },
    integrations::oauth2::AccessToken,
    observability::{RecordSpanError, attr},
    universal_inbox::{
        UniversalInboxError, integration_connection::service::IntegrationConnectionService,
        notification::service::NotificationService, third_party::service::ThirdPartyItemService,
    },
};

/// How many connections of the event's workspace are tried to read the
/// comment before giving up (each may not see the page).
const MAX_TRIAGE_CONNECTIONS: usize = 3;

/// How many changed blocks of a `page.content_updated` event are read. A
/// paste into a big page must not fan out into hundreds of Notion calls.
const MAX_UPDATED_BLOCKS: usize = 50;

/// How many connections are read at the same time for one event.
const MAX_CONCURRENT_CONNECTIONS: usize = 4;

#[derive(Debug, Serialize, Deserialize)]
pub struct NotionWebhookEventJob(pub NotionWebhookEvent);

#[tracing::instrument(level = "info", skip_all, fields({ attr::ERROR_TYPE } = tracing::field::Empty))]
pub async fn handle_notion_webhook_event(
    job: NotionWebhookEventJob,
    notification_service: Data<Arc<RwLock<NotificationService>>>,
    integration_connection_service: Data<Arc<RwLock<IntegrationConnectionService>>>,
    third_party_item_service: Data<Arc<RwLock<ThirdPartyItemService>>>,
) -> Result<(), UniversalInboxError> {
    let result: Result<(), UniversalInboxError> = async move {
        let event = job.0;
        if !event.event_type.is_handled_event() {
            return Ok(());
        }

        // The connections that worked keep their notification, the job is
        // then retried for the others
        let failures = if event.event_type == NotionWebhookEventType::PageContentUpdated {
            handle_notion_page_content_event(
                &event,
                (*notification_service).clone(),
                (*integration_connection_service).clone(),
                (*third_party_item_service).clone(),
            )
            .await?
        } else {
            handle_notion_comment_event(
                &event,
                (*notification_service).clone(),
                (*integration_connection_service).clone(),
                (*third_party_item_service).clone(),
            )
            .await?
        };
        failures.into_result()
    }
    .await;
    result.record_span_error()
}

/// The connections a Notion event could not be saved for, except those
/// without access to it: they fail the job, once the others are saved, so
/// that it is retried.
#[derive(Debug, Default)]
pub struct NotionEventFailures {
    pub count: usize,
    pub first: Option<UniversalInboxError>,
}

impl NotionEventFailures {
    fn record(
        &mut self,
        connection_id: IntegrationConnectionId,
        saved_object: &str,
        error: UniversalInboxError,
    ) {
        if is_access_denied(&error) {
            info!(
                { attr::INTEGRATION_CONNECTION_ID } = connection_id.to_string(),
                "Skipping Notion {saved_object}: {error}"
            );
            return;
        }
        warn!(
            { attr::INTEGRATION_CONNECTION_ID } = connection_id.to_string(),
            "Failed to save Notion {saved_object}: {error:?}"
        );
        self.count += 1;
        self.first.get_or_insert(error);
    }

    pub fn into_result(self) -> Result<(), UniversalInboxError> {
        match self.first {
            None => Ok(()),
            Some(first) => Err(UniversalInboxError::Unexpected(anyhow!(
                "Failed to save the Notion event for {} connection(s): {first}",
                self.count
            ))),
        }
    }
}

/// What the triage read about the commented object with a workspace token.
struct CommentTriage {
    comments: Vec<RawNotionComment>,
    page: RawNotionPage,
    parent_block_created_by: Option<String>,
}

/// A connection the event concerns, with the token to read Notion with. A
/// failure to find the token is the connection's, like a failure to read.
struct ConcernedConnection {
    connection: IntegrationConnection,
    provider_user_id: String,
    access_token: Result<Option<AccessToken>, UniversalInboxError>,
}

struct FetchedDiscussion {
    connection: IntegrationConnection,
    provider_user_id: String,
    discussion: Result<Option<NotionComment>, UniversalInboxError>,
}

struct MentionConnection {
    concerned: ConcernedConnection,
    block_ids: Vec<String>,
}

struct FetchedMentions {
    connection: IntegrationConnection,
    provider_user_id: String,
    block_ids: Vec<String>,
    blocks: Result<HashMap<String, Option<NotionBlock>>, UniversalInboxError>,
}

/// Handle a `comment.*` event: find the Universal Inbox users it concerns,
/// then store the discussion and its notification for each of them.
///
/// No transaction is open while Notion is read: the database is read, then
/// Notion, then the results are written.
#[tracing::instrument(
    level = "debug",
    skip_all,
    fields({ attr::NOTION_EVENT_ID } = event.id.as_str())
)]
pub async fn handle_notion_comment_event(
    event: &NotionWebhookEvent,
    notification_service: Arc<RwLock<NotificationService>>,
    integration_connection_service: Arc<RwLock<IntegrationConnectionService>>,
    third_party_item_service: Arc<RwLock<ThirdPartyItemService>>,
) -> Result<NotionEventFailures, UniversalInboxError> {
    let (Some(page_id), Some(parent)) = (&event.data.page_id, &event.data.parent) else {
        debug!("Notion comment event without page or parent, ignoring it");
        return Ok(NotionEventFailures::default());
    };
    let notion_service = notification_service.read().await.notion_service.clone();

    let triage_access_tokens = {
        let service = notification_service.read().await;
        let mut transaction = begin_read_transaction(&service).await?;
        find_triage_access_tokens(&mut transaction, event, &integration_connection_service).await?
    };
    let triage = triage_comment(page_id, parent, &notion_service, triage_access_tokens).await?;

    let Some(discussion_id) = event.data.discussion_id.clone().or_else(|| {
        triage.as_ref().and_then(|triage| {
            triage
                .comments
                .iter()
                .find(|comment| comment.id == event.entity.id)
                .map(|comment| comment.discussion_id.clone())
        })
    }) else {
        debug!("Unable to find the discussion of Notion comment, ignoring it");
        return Ok(NotionEventFailures::default());
    };

    // Reasons to look at the discussion for a user: author of the comment
    // (replying makes them follow the thread), mentioned in it, creator of
    // the page or of the commented block...
    let mut candidate_user_ids: Vec<String> = event
        .authors
        .iter()
        .filter(|author| author.object_type == "person")
        .map(|author| author.id.clone())
        .collect();
    if let Some(triage) = &triage {
        if let Some(comment) = triage
            .comments
            .iter()
            .find(|comment| comment.id == event.entity.id)
        {
            candidate_user_ids.extend(mentioned_user_ids_in_raw_rich_text(&comment.rich_text));
        }
        candidate_user_ids.extend(triage.page.created_by.iter().map(|user| user.id.clone()));
        candidate_user_ids.extend(triage.parent_block_created_by.clone());
    }

    let concerned_connections = {
        let service = notification_service.read().await;
        let mut transaction = begin_read_transaction(&service).await?;
        find_comment_connections(
            &mut transaction,
            event,
            &discussion_id,
            candidate_user_ids,
            &integration_connection_service,
            &third_party_item_service,
        )
        .await?
    };

    let fetched_discussions: Vec<Option<FetchedDiscussion>> = stream::iter(concerned_connections)
        .map(|concerned| {
            let notion_service = &notion_service;
            let discussion_id = &discussion_id;
            async move {
                let ConcernedConnection {
                    connection,
                    provider_user_id,
                    access_token,
                } = concerned;
                let discussion = match access_token {
                    Ok(Some(access_token)) => {
                        notion_service
                            .fetch_discussion(
                                &access_token,
                                page_id,
                                &parent.id,
                                discussion_id,
                                &provider_user_id,
                                &mut NotionObjectCache::default(),
                            )
                            .await
                    }
                    Ok(None) => return None,
                    Err(error) => Err(error),
                };
                Some(FetchedDiscussion {
                    connection,
                    provider_user_id,
                    discussion,
                })
            }
        })
        .buffer_unordered(MAX_CONCURRENT_CONNECTIONS)
        .collect()
        .await;

    let service = notification_service.read().await;
    let mut transaction = service
        .begin()
        .await
        .context("Failed to create new transaction while handling a Notion event")?;
    let mut failures = NotionEventFailures::default();
    for fetched in fetched_discussions.into_iter().flatten() {
        let connection_id = fetched.connection.id;
        // A failing connection must not leave half-saved rows
        let mut savepoint = begin_savepoint(&mut transaction).await?;
        let result = save_discussion_for_connection(
            &mut savepoint,
            fetched,
            &discussion_id,
            event.event_type == NotionWebhookEventType::CommentDeleted,
            &notion_service,
            &notification_service,
            &third_party_item_service,
        )
        .await;
        end_savepoint(savepoint, result.is_ok()).await?;
        if let Err(error) = result {
            failures.record(connection_id, "discussion", error);
        }
    }
    transaction
        .commit()
        .await
        .context("Failed to commit while handling a Notion event")?;

    Ok(failures)
}

/// Handle a `page.content_updated` event: find the users mentioned in the
/// changed blocks, or who were, then store each mentioning block and its
/// notification for them.
///
/// No transaction is open while Notion is read: the database is read, then
/// Notion, then the results are written.
#[tracing::instrument(
    level = "debug",
    skip_all,
    fields(
        { attr::NOTION_EVENT_ID } = event.id.as_str(),
        { attr::NOTION_UPDATED_BLOCKS_COUNT } = tracing::field::Empty,
        { attr::NOTION_MENTION_CANDIDATES_COUNT } = tracing::field::Empty
    )
)]
pub async fn handle_notion_page_content_event(
    event: &NotionWebhookEvent,
    notification_service: Arc<RwLock<NotificationService>>,
    integration_connection_service: Arc<RwLock<IntegrationConnectionService>>,
    third_party_item_service: Arc<RwLock<ThirdPartyItemService>>,
) -> Result<NotionEventFailures, UniversalInboxError> {
    let current_span = tracing::Span::current();
    // The same block can be listed several times
    let mut seen_block_ids = HashSet::new();
    let mut block_ids: Vec<String> = event
        .data
        .updated_blocks
        .iter()
        .map(|block| block.id.clone())
        .filter(|block_id| seen_block_ids.insert(block_id.clone()))
        .collect();
    if block_ids.len() > MAX_UPDATED_BLOCKS {
        info!(
            "Notion event {} updated {} blocks, only the first {MAX_UPDATED_BLOCKS} are read",
            event.id,
            block_ids.len()
        );
        block_ids.truncate(MAX_UPDATED_BLOCKS);
    }
    current_span.set_attribute(attr::NOTION_UPDATED_BLOCKS_COUNT, block_ids.len() as i64);
    if block_ids.is_empty() {
        return Ok(NotionEventFailures::default());
    }
    let notion_service = notification_service.read().await.notion_service.clone();

    let triage_access_tokens = {
        let service = notification_service.read().await;
        let mut transaction = begin_read_transaction(&service).await?;
        find_triage_access_tokens(&mut transaction, event, &integration_connection_service).await?
    };
    let mentioned_user_ids_per_block =
        triage_blocks(&block_ids, &notion_service, triage_access_tokens).await?;

    let (mention_candidates_count, mention_connections) = {
        let service = notification_service.read().await;
        let mut transaction = begin_read_transaction(&service).await?;
        find_mention_connections(
            &mut transaction,
            event,
            &block_ids,
            &mentioned_user_ids_per_block,
            &integration_connection_service,
            &third_party_item_service,
        )
        .await?
    };
    current_span.set_attribute(
        attr::NOTION_MENTION_CANDIDATES_COUNT,
        mention_candidates_count as i64,
    );

    let fetched_mentions: Vec<Option<FetchedMentions>> = stream::iter(mention_connections)
        .map(|mention_connection| {
            let notion_service = &notion_service;
            async move {
                let MentionConnection {
                    concerned:
                        ConcernedConnection {
                            connection,
                            provider_user_id,
                            access_token,
                        },
                    block_ids,
                } = mention_connection;
                let blocks = match access_token {
                    Ok(Some(access_token)) => {
                        notion_service
                            .fetch_mention_blocks(&access_token, &block_ids, &provider_user_id)
                            .await
                    }
                    Ok(None) => return None,
                    Err(error) => Err(error),
                };
                Some(FetchedMentions {
                    connection,
                    provider_user_id,
                    block_ids,
                    blocks,
                })
            }
        })
        .buffer_unordered(MAX_CONCURRENT_CONNECTIONS)
        .collect()
        .await;

    let service = notification_service.read().await;
    let mut transaction = service
        .begin()
        .await
        .context("Failed to create new transaction while handling a Notion event")?;
    let mut failures = NotionEventFailures::default();
    for fetched in fetched_mentions.into_iter().flatten() {
        let connection_id = fetched.connection.id;
        let mut savepoint = begin_savepoint(&mut transaction).await?;
        let result = save_mentions_for_connection(
            &mut savepoint,
            fetched,
            &notion_service,
            &notification_service,
            &third_party_item_service,
        )
        .await;
        end_savepoint(savepoint, result.is_ok()).await?;
        if let Err(error) = result {
            failures.record(connection_id, "mentions", error);
        }
    }
    transaction
        .commit()
        .await
        .context("Failed to commit while handling a Notion event")?;

    Ok(failures)
}

/// A transaction for reading only: it is dropped, so rolled back, once the
/// reads are done, and holds no database connection while Notion is read.
async fn begin_read_transaction(
    service: &NotificationService,
) -> Result<Transaction<'_, Postgres>, UniversalInboxError> {
    Ok(service
        .begin()
        .await
        .context("Failed to create new transaction while handling a Notion event")?)
}

async fn begin_savepoint<'a>(
    executor: &'a mut Transaction<'_, Postgres>,
) -> Result<Transaction<'a, Postgres>, UniversalInboxError> {
    Ok((&mut **executor)
        .begin()
        .await
        .context("Failed to create a savepoint while handling a Notion event")?)
}

/// Keep the savepoint's writes when `keep`, roll them back otherwise.
async fn end_savepoint(
    savepoint: Transaction<'_, Postgres>,
    keep: bool,
) -> Result<(), UniversalInboxError> {
    if keep {
        savepoint.commit().await
    } else {
        savepoint.rollback().await
    }
    .context("Failed to end a savepoint while handling a Notion event")?;
    Ok(())
}

/// The raw user mentions of each changed block, read with the tokens of a few
/// connections of the event's workspace: a block one cannot see is tried
/// with the next one. A block no token can see has no mention.
async fn triage_blocks(
    block_ids: &[String],
    notion_service: &NotionService,
    triage_access_tokens: Vec<(IntegrationConnectionId, AccessToken)>,
) -> Result<HashMap<String, Vec<String>>, UniversalInboxError> {
    let mut mentioned_user_ids_per_block = HashMap::new();
    let mut remaining_block_ids = block_ids.to_vec();
    for (connection_id, access_token) in triage_access_tokens {
        let mut unreadable_block_ids = vec![];
        for (block_id, block) in notion_service
            .get_blocks(&access_token, &remaining_block_ids)
            .await
        {
            match block {
                Ok(block) => {
                    mentioned_user_ids_per_block.insert(
                        block_id,
                        mentioned_user_ids_in_raw_rich_text(&block.rich_text()),
                    );
                }
                Err(error) if is_access_denied(&error) => {
                    debug!(
                        { attr::INTEGRATION_CONNECTION_ID } = connection_id.to_string(),
                        "Notion block triage cannot read block {block_id}: {error}"
                    );
                    unreadable_block_ids.push(block_id);
                }
                Err(error) => return Err(error),
            }
        }
        remaining_block_ids = unreadable_block_ids;
        if remaining_block_ids.is_empty() {
            break;
        }
    }
    Ok(mentioned_user_ids_per_block)
}

/// The connections concerned by a comment: users that could have been
/// notified of it, or that already follow its discussion.
async fn find_comment_connections(
    executor: &mut Transaction<'_, Postgres>,
    event: &NotionWebhookEvent,
    discussion_id: &str,
    candidate_user_ids: Vec<String>,
    integration_connection_service: &Arc<RwLock<IntegrationConnectionService>>,
    third_party_item_service: &Arc<RwLock<ThirdPartyItemService>>,
) -> Result<Vec<ConcernedConnection>, UniversalInboxError> {
    let mut kept_user_ids = vec![];
    for user_id in candidate_user_ids.into_iter().collect::<HashSet<_>>() {
        let config = integration_connection_service
            .read()
            .await
            .get_integration_connection_config_for_provider_user_id(
                executor,
                IntegrationProviderKind::Notion,
                user_id.clone(),
            )
            .await?;
        if let Some(IntegrationConnectionConfig::Notion(config)) = config
            && config.sync_comments_enabled
        {
            kept_user_ids.push(user_id);
        }
    }

    let mut connections = if kept_user_ids.is_empty() {
        vec![]
    } else {
        integration_connection_service
            .read()
            .await
            .find_integration_connection_per_provider_user_ids(
                executor,
                IntegrationProviderKind::Notion,
                kept_user_ids,
            )
            .await?
    };

    // ...or already following the discussion.
    let followed_items = third_party_item_service
        .read()
        .await
        .find_third_party_items_for_source_id(
            executor,
            ThirdPartyItemKind::NotionComment,
            discussion_id,
            None,
        )
        .await?;
    for item in followed_items {
        if connections
            .iter()
            .any(|connection| connection.id == item.integration_connection_id)
        {
            continue;
        }
        if let Some(connection) = integration_connection_service
            .read()
            .await
            .get_integration_connection(executor, item.integration_connection_id)
            .await?
        {
            connections.push(connection);
        }
    }

    let accessible_person_ids = event.accessible_person_ids();
    let mut concerned_connections = vec![];
    for connection in connections {
        if !is_concerned_connection(
            &connection,
            event,
            accessible_person_ids.as_deref(),
            |config| config.sync_comments_enabled,
        ) {
            continue;
        }
        let Some(provider_user_id) = connection.provider_user_id.clone() else {
            continue;
        };
        let access_token =
            find_access_token(executor, &connection, integration_connection_service).await;
        concerned_connections.push(ConcernedConnection {
            connection,
            provider_user_id,
            access_token,
        });
    }
    Ok(concerned_connections)
}

/// The connections concerned by the changed blocks: users mentioned in a
/// block, or already notified about one in case the mention was removed, with
/// the blocks that concern each of them, and the number of mentioned users
/// syncing their mentions.
async fn find_mention_connections(
    executor: &mut Transaction<'_, Postgres>,
    event: &NotionWebhookEvent,
    block_ids: &[String],
    mentioned_user_ids_per_block: &HashMap<String, Vec<String>>,
    integration_connection_service: &Arc<RwLock<IntegrationConnectionService>>,
    third_party_item_service: &Arc<RwLock<ThirdPartyItemService>>,
) -> Result<(usize, Vec<MentionConnection>), UniversalInboxError> {
    // Users mentioned in a changed block...
    let mut kept_user_ids = vec![];
    for user_id in mentioned_user_ids_per_block
        .values()
        .flatten()
        .cloned()
        .collect::<HashSet<_>>()
    {
        let config = integration_connection_service
            .read()
            .await
            .get_integration_connection_config_for_provider_user_id(
                executor,
                IntegrationProviderKind::Notion,
                user_id.clone(),
            )
            .await?;
        if let Some(IntegrationConnectionConfig::Notion(config)) = config
            && config.sync_mentions_enabled
        {
            kept_user_ids.push(user_id);
        }
    }
    let candidates_count = kept_user_ids.len();

    let mut connections = if kept_user_ids.is_empty() {
        vec![]
    } else {
        integration_connection_service
            .read()
            .await
            .find_integration_connection_per_provider_user_ids(
                executor,
                IntegrationProviderKind::Notion,
                kept_user_ids,
            )
            .await?
    };

    // ...or already notified about one, in case the mention was removed.
    let mut followed_block_ids: HashMap<IntegrationConnectionId, Vec<String>> = HashMap::new();
    for block_id in block_ids {
        let items = third_party_item_service
            .read()
            .await
            .find_third_party_items_for_source_id(
                executor,
                ThirdPartyItemKind::NotionBlock,
                block_id,
                None,
            )
            .await?;
        for item in items {
            followed_block_ids
                .entry(item.integration_connection_id)
                .or_default()
                .push(block_id.clone());
            if connections
                .iter()
                .any(|connection| connection.id == item.integration_connection_id)
            {
                continue;
            }
            if let Some(connection) = integration_connection_service
                .read()
                .await
                .get_integration_connection(executor, item.integration_connection_id)
                .await?
            {
                connections.push(connection);
            }
        }
    }

    let accessible_person_ids = event.accessible_person_ids();
    let mut mention_connections = vec![];
    for connection in connections {
        if !is_concerned_connection(
            &connection,
            event,
            accessible_person_ids.as_deref(),
            |config| config.sync_mentions_enabled,
        ) {
            continue;
        }
        let Some(provider_user_id) = connection.provider_user_id.clone() else {
            continue;
        };
        let followed = followed_block_ids
            .get(&connection.id)
            .cloned()
            .unwrap_or_default();
        let connection_block_ids: Vec<String> = block_ids
            .iter()
            .filter(|block_id| {
                followed.contains(block_id)
                    || mentioned_user_ids_per_block
                        .get(*block_id)
                        .is_some_and(|user_ids| user_ids.contains(&provider_user_id))
            })
            .cloned()
            .collect();
        if connection_block_ids.is_empty() {
            continue;
        }
        let access_token =
            find_access_token(executor, &connection, integration_connection_service).await;
        mention_connections.push(MentionConnection {
            concerned: ConcernedConnection {
                connection,
                provider_user_id,
                access_token,
            },
            block_ids: connection_block_ids,
        });
    }
    Ok((candidates_count, mention_connections))
}

/// The token of the connection. Whatever the lookup writes is rolled back: it
/// must not persist if the connection then fails.
async fn find_access_token(
    executor: &mut Transaction<'_, Postgres>,
    connection: &IntegrationConnection,
    integration_connection_service: &Arc<RwLock<IntegrationConnectionService>>,
) -> Result<Option<AccessToken>, UniversalInboxError> {
    let mut savepoint = begin_savepoint(executor).await?;
    let access_token = integration_connection_service
        .read()
        .await
        .find_access_token_for_connection(&mut savepoint, connection.id, connection.user_id)
        .await
        .map(|found| found.map(|(access_token, _)| access_token));
    end_savepoint(savepoint, false).await?;
    access_token
}

/// Save the blocks read with the user's token. A block mentioning the user is
/// saved, and notified when the mention is new. A block that no longer
/// mentions them (or is gone) deletes its notification.
async fn save_mentions_for_connection(
    executor: &mut Transaction<'_, Postgres>,
    fetched: FetchedMentions,
    notion_service: &Arc<NotionService>,
    notification_service: &Arc<RwLock<NotificationService>>,
    third_party_item_service: &Arc<RwLock<ThirdPartyItemService>>,
) -> Result<(), UniversalInboxError> {
    let FetchedMentions {
        connection,
        provider_user_id,
        block_ids,
        blocks,
    } = fetched;
    let mut blocks = blocks?;
    for block_id in &block_ids {
        let existing_block = third_party_item_service
            .read()
            .await
            .find_third_party_items_for_source_id(
                executor,
                ThirdPartyItemKind::NotionBlock,
                block_id,
                Some(connection.user_id),
            )
            .await?
            .into_iter()
            .find(|item| item.integration_connection_id == connection.id)
            .map(NotionBlock::try_from)
            .transpose()?;

        let block = blocks.remove(block_id).flatten();
        if let (Some(block), Some(existing_block)) = (&block, &existing_block)
            && block.last_edited_time < existing_block.last_edited_time
        {
            debug!("Notion block {block_id} was saved with a newer edit meanwhile, ignoring it");
            continue;
        }
        let mentioned_block = match &block {
            // Deleted, archived or no longer shared
            None => MentionedBlock::Removed,
            Some(block) => MentionedBlock::Present {
                is_mentioned: block.mentions_user(&provider_user_id),
                is_edited_by_user: block
                    .last_edited_by
                    .as_ref()
                    .is_some_and(|user| user.id == provider_user_id),
            },
        };
        let was_mentioned = existing_block
            .as_ref()
            .map(|existing_block| existing_block.mentions_user(&provider_user_id));

        // A removed block is only ever ignored or deleted
        match mention_change(mentioned_block, was_mentioned) {
            MentionChange::Ignore => {
                debug!("Notion block {block_id} does not change the mention, ignoring it");
            }
            MentionChange::Notify => {
                if let Some(block) = block {
                    save_block_and_notify(
                        executor,
                        block,
                        &connection,
                        notion_service,
                        notification_service,
                        third_party_item_service,
                    )
                    .await?;
                }
            }
            MentionChange::Refresh => {
                // An edit keeps the notification as the user left it
                if let Some(block) = block {
                    save_block(executor, block, &connection, third_party_item_service).await?;
                }
            }
            MentionChange::Delete => {
                if let Some(block) = block {
                    save_block(executor, block, &connection, third_party_item_service).await?;
                }
                mark_notification_as_deleted(executor, block_id, &connection, notification_service)
                    .await?;
            }
        }
    }
    Ok(())
}

async fn save_block(
    executor: &mut Transaction<'_, Postgres>,
    block: NotionBlock,
    connection: &IntegrationConnection,
    third_party_item_service: &Arc<RwLock<ThirdPartyItemService>>,
) -> Result<(), UniversalInboxError> {
    third_party_item_service
        .read()
        .await
        .create_or_update_third_party_item(
            executor,
            Box::new(block.into_third_party_item(connection.user_id, connection.id)),
        )
        .await?;
    Ok(())
}

async fn save_block_and_notify(
    executor: &mut Transaction<'_, Postgres>,
    block: NotionBlock,
    connection: &IntegrationConnection,
    notion_service: &Arc<NotionService>,
    notification_service: &Arc<RwLock<NotificationService>>,
    third_party_item_service: &Arc<RwLock<ThirdPartyItemService>>,
) -> Result<(), UniversalInboxError> {
    let third_party_item = third_party_item_service
        .read()
        .await
        .create_or_update_third_party_item(
            executor,
            Box::new(block.into_third_party_item(connection.user_id, connection.id)),
        )
        .await?
        .value();
    notification_service
        .read()
        .await
        .create_notification_from_third_party_item::<NotionBlock, NotionService>(
            executor,
            *third_party_item,
            notion_service.clone(),
            connection.user_id,
            false,
        )
        .await?;
    Ok(())
}

/// Read the comment, its page and its block with the token of a connection of
/// the event's workspace. `None` when no connection can see them.
async fn triage_comment(
    page_id: &str,
    parent: &NotionWebhookObject,
    notion_service: &NotionService,
    triage_access_tokens: Vec<(IntegrationConnectionId, AccessToken)>,
) -> Result<Option<CommentTriage>, UniversalInboxError> {
    for (connection_id, access_token) in triage_access_tokens {
        let triage: Result<CommentTriage, UniversalInboxError> = async {
            let comments = notion_service
                .list_comments(&access_token, &parent.id)
                .await?;
            let page = notion_service.get_page(&access_token, page_id).await?;
            let parent_block_created_by = if parent.object_type == "block" {
                notion_service
                    .get_block(&access_token, &parent.id)
                    .await?
                    .created_by
                    .map(|user| user.id)
            } else {
                None
            };
            Ok(CommentTriage {
                comments,
                page,
                parent_block_created_by,
            })
        }
        .await;

        match triage {
            Ok(triage) => return Ok(Some(triage)),
            Err(error) if is_access_denied(&error) => {
                info!(
                    { attr::INTEGRATION_CONNECTION_ID } = connection_id.to_string(),
                    "Notion comment triage skipped a connection: {error}"
                );
                continue;
            }
            Err(error) => return Err(error),
        }
    }

    Ok(None)
}

/// The tokens of a few validated connections of the event's workspace, used
/// to read what the event is about before knowing whom it concerns.
async fn find_triage_access_tokens(
    executor: &mut Transaction<'_, Postgres>,
    event: &NotionWebhookEvent,
    integration_connection_service: &Arc<RwLock<IntegrationConnectionService>>,
) -> Result<Vec<(IntegrationConnectionId, AccessToken)>, UniversalInboxError> {
    let workspace_connections = integration_connection_service
        .read()
        .await
        .find_validated_integration_connections_per_provider_workspace(
            executor,
            IntegrationProviderKind::Notion,
            &event.workspace_id,
        )
        .await?;

    let mut access_tokens = vec![];
    for connection in workspace_connections.iter().take(MAX_TRIAGE_CONNECTIONS) {
        if let Some((access_token, _)) = integration_connection_service
            .read()
            .await
            .find_access_token_for_connection(executor, connection.id, connection.user_id)
            .await?
        {
            access_tokens.push((connection.id, access_token));
        }
    }
    Ok(access_tokens)
}

/// The connection is a validated Notion connection of the event's workspace,
/// syncing the event's feature (`is_syncing`), whose user can see the page.
fn is_concerned_connection(
    connection: &IntegrationConnection,
    event: &NotionWebhookEvent,
    accessible_person_ids: Option<&[&str]>,
    is_syncing: impl Fn(&NotionConfig) -> bool,
) -> bool {
    if connection.status != IntegrationConnectionStatus::Validated {
        return false;
    }
    let IntegrationProvider::Notion {
        context: Some(context),
        config,
    } = &connection.provider
    else {
        return false;
    };
    if !is_syncing(config) || context.workspace_id != event.workspace_id {
        return false;
    }
    match (accessible_person_ids, &connection.provider_user_id) {
        (Some(ids), Some(provider_user_id)) => ids.contains(&provider_user_id.as_str()),
        (None, Some(_)) => true,
        (_, None) => false,
    }
}

async fn save_discussion_for_connection(
    executor: &mut Transaction<'_, Postgres>,
    fetched: FetchedDiscussion,
    discussion_id: &str,
    is_deletion: bool,
    notion_service: &Arc<NotionService>,
    notification_service: &Arc<RwLock<NotificationService>>,
    third_party_item_service: &Arc<RwLock<ThirdPartyItemService>>,
) -> Result<(), UniversalInboxError> {
    let FetchedDiscussion {
        connection,
        provider_user_id,
        discussion,
    } = fetched;
    let discussion = discussion?;

    let existing_item = third_party_item_service
        .read()
        .await
        .find_third_party_items_for_source_id(
            executor,
            ThirdPartyItemKind::NotionComment,
            discussion_id,
            Some(connection.user_id),
        )
        .await?
        .into_iter()
        .find(|item| item.integration_connection_id == connection.id);

    let Some(discussion) = discussion else {
        // Every comment was deleted: the notification has nothing left to show
        if existing_item.is_some() {
            mark_notification_as_deleted(
                executor,
                discussion_id,
                &connection,
                notification_service,
            )
            .await?;
        }
        return Ok(());
    };

    if existing_item.is_none() && !discussion.is_user_involved(&provider_user_id) {
        return Ok(());
    }
    if let Some(existing_item) = existing_item {
        let existing_notification = notification_service
            .read()
            .await
            .get_notification_for_source_id(executor, discussion_id, connection.user_id)
            .await?;
        let tracked = NotionComment::try_from(existing_item)?;
        // A deletion event is expected to read an older latest comment
        if !is_deletion
            && discussion.latest_comment().last_edited_time
                < tracked.latest_comment().last_edited_time
        {
            debug!("Notion discussion was saved with a newer reply meanwhile, ignoring it");
            return Ok(());
        }
        if is_unsubscribed_without_new_mention(
            existing_notification.as_ref(),
            &tracked,
            &discussion,
            &provider_user_id,
        ) {
            debug!("Ignoring a reply in an unsubscribed Notion discussion");
            return Ok(());
        }
    }

    let third_party_item = discussion.into_third_party_item(connection.user_id, connection.id);
    let upsert_item = third_party_item_service
        .read()
        .await
        .create_or_update_third_party_item(executor, Box::new(third_party_item))
        .await?;
    let Some(third_party_item) = upsert_item.modified_value() else {
        debug!("Notion discussion is already up to date");
        return Ok(());
    };

    notification_service
        .read()
        .await
        .create_notification_from_third_party_item::<NotionComment, NotionService>(
            executor,
            *third_party_item,
            notion_service.clone(),
            connection.user_id,
            false,
        )
        .await?;
    Ok(())
}

async fn mark_notification_as_deleted(
    executor: &mut Transaction<'_, Postgres>,
    source_id: &str,
    connection: &IntegrationConnection,
    notification_service: &Arc<RwLock<NotificationService>>,
) -> Result<(), UniversalInboxError> {
    let service = notification_service.read().await;
    let Some(notification) = service
        .get_notification_for_source_id(executor, source_id, connection.user_id)
        .await?
    else {
        return Ok(());
    };
    service
        .patch_notification(
            executor,
            notification.id,
            &NotificationPatch {
                status: Some(NotificationStatus::Deleted),
                ..Default::default()
            },
            false,
            false,
            connection.user_id,
        )
        .await?;
    Ok(())
}
