use std::time::Duration;

use tokio::time::{Instant, MissedTickBehavior, interval};

const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Runs `probe` every 100 ms until it returns `Ok`, and returns that value. Fails with the
/// last `Err`, which says what is still missing, once `timeout` has passed.
pub async fn wait_for<T>(
    timeout: Duration,
    mut probe: impl AsyncFnMut() -> Result<T, String>,
) -> T {
    let deadline = Instant::now() + timeout;
    let mut ticks = interval(POLL_INTERVAL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        match probe().await {
            Ok(value) => return value,
            Err(missing) => assert!(
                Instant::now() < deadline,
                "still waiting after {timeout:?}: {missing}"
            ),
        }
    }
}
