use std::{env, time::Duration};

const OVERRIDE: &str = "CROWNOS_UPDATE_FIRST_CHECK_SECONDS";
const AFTER_START: Duration = Duration::from_secs(15 * 60);

/// The time from the start of the daemon to the first scheduled check.
/// `CROWNOS_UPDATE_FIRST_CHECK_SECONDS` replaces it, so a test does not wait.
pub fn first_check_delay() -> Duration {
    env::var(OVERRIDE)
        .ok()
        .and_then(|text| text.parse().ok())
        .map_or(AFTER_START, Duration::from_secs)
}
