use std::time::Duration;

use tokio::time::{MissedTickBehavior, interval, timeout};

const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Runs `probe` every 100 ms until it returns `Ok`, and returns that value. Fails with the
/// last `Err`, which says what is still missing, once `limit` has passed, even during a probe.
pub async fn wait_for<T>(limit: Duration, mut probe: impl AsyncFnMut() -> Result<T, String>) -> T {
    let mut missing = "the first check has not ended".to_string();
    let polling = timeout(limit, async {
        let mut ticks = interval(POLL_INTERVAL);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            match probe().await {
                Ok(value) => return value,
                Err(reason) => missing = reason,
            }
        }
    })
    .await;
    polling.unwrap_or_else(|_| panic!("still waiting after {limit:?}: {missing}"))
}
