mod support;

use std::time::Duration;

use support::{Fixture, Options, TestResult, wait_for};
use tokio::time::{Instant, sleep};
use update_client::{
    ClientError, UpdateClient,
    proto::{DownloadStatus, Snapshot},
};

const BATTERY_AT_15: &[(&str, &str)] = &[
    ("sys/class/power_supply/BAT0/type", "Battery\n"),
    ("sys/class/power_supply/BAT0/status", "Discharging\n"),
    ("sys/class/power_supply/BAT0/capacity", "15\n"),
];
const BATTERY_AT_15_ON_USB_C: &[(&str, &str)] = &[
    ("sys/class/power_supply/BAT0/type", "Battery\n"),
    ("sys/class/power_supply/BAT0/status", "Discharging\n"),
    ("sys/class/power_supply/BAT0/capacity", "15\n"),
    ("sys/class/power_supply/ucsi-source-psy-1/type", "USB\n"),
    ("sys/class/power_supply/ucsi-source-psy-1/online", "2\n"),
];
const CHARGING_BATTERY_AT_15: &[(&str, &str)] = &[
    ("sys/class/power_supply/BAT0/type", "Battery\n"),
    ("sys/class/power_supply/BAT0/status", "Charging\n"),
    ("sys/class/power_supply/BAT0/capacity", "15\n"),
];

async fn downloaded(fixture: &Fixture) -> Result<UpdateClient, Box<dyn std::error::Error>> {
    let mut client = fixture.connect().await?;
    client.check().await?;
    wait_for(&mut client, |snapshot| {
        snapshot.is_idle()
            && snapshot
                .next
                .as_ref()
                .is_some_and(|next| next.download == DownloadStatus::Complete)
    })
    .await?;
    Ok(client)
}

async fn applied(client: &mut UpdateClient) -> Result<Snapshot, Box<dyn std::error::Error>> {
    client.apply().await?;
    wait_for(client, |snapshot| {
        snapshot.is_idle() && (snapshot.pending_restart.is_some() || snapshot.failure.is_some())
    })
    .await
}

async fn wait_for_event(fixture: &Fixture, event: &str) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fixture.events().iter().any(|line| line == event) {
        assert!(Instant::now() < deadline, "{:?}", fixture.events());
        sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

fn position(events: &[String], prefix: &str) -> Result<usize, String> {
    events
        .iter()
        .position(|line| line.starts_with(prefix))
        .ok_or_else(|| format!("no {prefix:?} in {events:#?}"))
}

#[tokio::test]
async fn a_low_battery_refuses_the_apply_before_any_snapper_command() -> TestResult {
    let fixture = Fixture::start(&Options {
        files: BATTERY_AT_15,
        ..Options::chain()
    })?;
    let mut client = downloaded(&fixture).await?;
    let commands_before = fixture.events();

    let refusal = client.apply().await;
    assert!(
        matches!(&refusal, Err(ClientError::PowerRequired(message))
            if message == "The battery is at 15 %. Connect the charger, then update."),
        "{refusal:?}"
    );
    let snapshot = client.state().await?;
    assert!(snapshot.is_idle() && snapshot.failure.is_none());
    assert_eq!(fixture.events(), commands_before);
    assert!(
        !fixture
            .events()
            .iter()
            .any(|line| line.starts_with("snapper") && line.contains("create"))
    );
    Ok(())
}

#[tokio::test]
async fn a_charger_with_online_two_allows_the_apply() -> TestResult {
    let fixture = Fixture::start(&Options {
        files: BATTERY_AT_15_ON_USB_C,
        ..Options::chain()
    })?;
    let mut client = downloaded(&fixture).await?;
    let snapshot = applied(&mut client).await?;
    assert!(snapshot.failure.is_none(), "{:?}", snapshot.failure);
    Ok(())
}

#[tokio::test]
async fn a_charging_battery_allows_the_apply() -> TestResult {
    let fixture = Fixture::start(&Options {
        files: CHARGING_BATTERY_AT_15,
        ..Options::chain()
    })?;
    let mut client = downloaded(&fixture).await?;
    let snapshot = applied(&mut client).await?;
    assert!(snapshot.failure.is_none(), "{:?}", snapshot.failure);
    Ok(())
}

#[tokio::test]
async fn the_sleep_lock_spans_the_update() -> TestResult {
    let fixture = Fixture::start(&Options {
        post_update_exit_status: Some(0),
        ..Options::chain()
    })?;
    let mut client = downloaded(&fixture).await?;
    let snapshot = applied(&mut client).await?;
    assert!(snapshot.failure.is_none(), "{:?}", snapshot.failure);
    wait_for_event(&fixture, "systemd-inhibit release").await?;

    let events = fixture.events();
    let hold = position(&events, "systemd-inhibit hold")?;
    assert!(hold < position(&events, "snapper --no-dbus -c root create")?);
    assert!(position(&events, "post-update")? < position(&events, "systemd-inhibit release")?);
    for expected in [
        "--what=sleep:shutdown:idle:handle-lid-switch:handle-power-key:handle-suspend-key:handle-hibernate-key:handle-reboot-key",
        "--mode=block",
        "--who=CrownOS update",
        "--why=Installing CrownOS 0.4.1",
    ] {
        assert!(events[hold].contains(expected), "{}", events[hold]);
    }
    assert_eq!(
        events
            .iter()
            .filter(|line| line.starts_with("systemd-inhibit hold"))
            .count(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_sleep_lock_does_not_stop_the_update() -> TestResult {
    let fixture = Fixture::start(&Options::chain())?;
    fixture.fail("inhibit")?;
    let mut client = downloaded(&fixture).await?;
    let snapshot = applied(&mut client).await?;
    assert!(snapshot.failure.is_none(), "{:?}", snapshot.failure);
    assert!(
        snapshot
            .log_tail
            .iter()
            .any(|line| line.starts_with("Cannot keep the computer awake")),
        "{:?}",
        snapshot.log_tail
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_update_releases_the_sleep_lock() -> TestResult {
    let fixture = Fixture::start(&Options::chain())?;
    fixture.fail("install")?;
    let mut client = downloaded(&fixture).await?;
    let snapshot = applied(&mut client).await?;
    assert!(snapshot.failure.is_some());
    wait_for_event(&fixture, "systemd-inhibit release").await
}
