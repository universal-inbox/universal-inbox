use std::time::Duration;

use redis_apalis::AsyncCommands;

use crate::{common::wait::wait_for, helpers::TestedApp};

const TIMEOUT: Duration = Duration::from_secs(15);
const CALM_POLLS: u32 = 3;

#[derive(Debug, PartialEq, Eq)]
pub struct JobCounts {
    pub pushed: usize,
    pub pending: usize,
    pub scheduled: usize,
    pub done: usize,
    pub dead: usize,
}

impl JobCounts {
    fn all_finished(&self) -> bool {
        self.pending == 0 && self.scheduled == 0 && self.pushed == self.done + self.dead
    }

    fn all_ended(&self) -> bool {
        self.pending == 0 && self.pushed == self.done + self.dead + self.scheduled
    }
}

/// Counts the jobs of the queue of the app. A running job is in none of the pending, scheduled,
/// done or dead keys: it sits in the inflight set of its worker, which has no fixed key. It is
/// the difference between the jobs pushed and the jobs that ended (done or dead).
pub async fn count_the_jobs(app: &TestedApp) -> JobCounts {
    let config = app.redis_storage.get_config();
    let mut connection = app.redis_storage.get_connection().clone();
    JobCounts {
        pushed: connection
            .hlen(config.job_data_hash())
            .await
            .expect("Failed to count the pushed jobs"),
        pending: connection
            .llen(config.active_jobs_list())
            .await
            .expect("Failed to count the pending jobs"),
        scheduled: connection
            .zcard(config.scheduled_jobs_set())
            .await
            .expect("Failed to count the scheduled jobs"),
        done: connection
            .zcard(config.done_jobs_set())
            .await
            .expect("Failed to count the done jobs"),
        dead: connection
            .zcard(config.dead_jobs_set())
            .await
            .expect("Failed to count the dead jobs"),
    }
}

/// Waits until `is_calm` holds for several polls in a row, so that a job chained by another one
/// is waited for too.
async fn wait_until_calm(app: &TestedApp, is_calm: impl Fn(&JobCounts) -> bool) -> JobCounts {
    let mut calm = 0;
    wait_for(TIMEOUT, async || {
        let counts = count_the_jobs(app).await;
        calm = if is_calm(&counts) { calm + 1 } else { 0 };
        if calm == CALM_POLLS {
            Ok(counts)
        } else {
            Err(format!("the background jobs are not all over: {counts:?}"))
        }
    })
    .await
}

/// Waits until every job pushed to the queue of the app is done. A job that died fails the
/// wait: a handler that crashed must not look like a handler that did nothing.
pub async fn wait_until_the_jobs_are_done(app: &TestedApp) {
    wait_until_calm(app, |counts| {
        assert_eq!(counts.dead, 0, "a job died: {counts:?}");
        assert_eq!(
            counts.scheduled, 0,
            "a job failed and waits for its retry: {counts:?}"
        );
        counts.all_finished()
    })
    .await;
}

/// For the scenarios where a job is expected to fail: waits until every pushed job is done, dead
/// or waiting for its retry (scheduled), and returns the counts for the scenario to assert.
/// It returns while a retry is still waiting, so the scenario must assert the dead or scheduled
/// count itself; one that needs the final dead count must wait for the retries to run out.
pub async fn wait_until_the_jobs_have_ended(app: &TestedApp) -> JobCounts {
    wait_until_calm(app, JobCounts::all_ended).await
}
