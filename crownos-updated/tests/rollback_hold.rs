mod support;

use std::time::Duration;

use support::{Fixture, Options, TestResult, wait_for};
use tokio::time::{Instant, sleep};
use update_client::{
    UpdateClient,
    proto::{DownloadStatus, RolledBack, SnapperNumber, Snapshot},
};

const MOUNTINFO: &str = "24 1 0:22 /@snapshots/9/snapshot / rw,relatime - btrfs /dev/nvme0n1p2 rw,subvol=/@snapshots/9/snapshot\n";
const INFO_WITH_USERDATA: &str = "<?xml version=\"1.0\"?>\n<snapshot><type>single</type><num>9</num>\
    <description>CrownOS</description><userdata><key>crownos-recovered-from</key><value>7</value></userdata></snapshot>\n";
const INFO_WITH_DESCRIPTION: &str = "<snapshot><type>single</type><num>9</num>\
    <description>Recovered from snapshot 7</description></snapshot>\n";
const RECOVERY_RECORD: &str = "var/lib/crownos/update/recovery.toml";

const WITH_USERDATA: &[(&str, &str)] = &[
    ("proc/self/mountinfo", MOUNTINFO),
    (".snapshots/9/info.xml", INFO_WITH_USERDATA),
];
const WITH_DESCRIPTION: &[(&str, &str)] = &[
    ("proc/self/mountinfo", MOUNTINFO),
    (".snapshots/9/info.xml", INFO_WITH_DESCRIPTION),
];

fn recovered_layout<'a>(files: &'a [(&'a str, &'a str)]) -> Options<'a> {
    Options {
        files,
        ..Options::chain()
    }
}

fn expected_hold() -> Result<RolledBack, update_manifest::VersionError> {
    Ok(RolledBack {
        failed: "0.4.1".parse()?,
        restored: "0.4.0".parse()?,
        snapshot: SnapperNumber(7),
    })
}

async fn downloaded(client: &mut UpdateClient) -> Result<Snapshot, Box<dyn std::error::Error>> {
    client.check().await?;
    wait_for(client, |snapshot| {
        snapshot.is_idle()
            && snapshot
                .next
                .as_ref()
                .is_some_and(|next| next.download == DownloadStatus::Complete)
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

#[tokio::test]
async fn a_recovered_root_holds_the_failed_release() -> TestResult {
    for files in [WITH_USERDATA, WITH_DESCRIPTION] {
        let fixture = Fixture::start(&recovered_layout(files))?;
        let mut client = fixture.connect().await?;
        assert_eq!(client.state().await?.rolled_back, None);
        let snapshot = downloaded(&mut client).await?;
        assert_eq!(snapshot.rolled_back, Some(expected_hold()?));
        assert_eq!(
            snapshot.next.map(|next| next.download),
            Some(DownloadStatus::Complete)
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_ordinary_root_holds_nothing() -> TestResult {
    let fixture = Fixture::start(&Options::chain())?;
    let mut client = fixture.connect().await?;
    assert_eq!(downloaded(&mut client).await?.rolled_back, None);
    Ok(())
}

#[tokio::test]
async fn an_apply_ends_the_hold_for_good() -> TestResult {
    let mut fixture = Fixture::start(&recovered_layout(WITH_USERDATA))?;
    fixture.fail("install")?;
    let mut client = fixture.connect().await?;
    assert_eq!(
        downloaded(&mut client).await?.rolled_back,
        Some(expected_hold()?)
    );

    client.apply().await?;
    let snapshot = wait_for(&mut client, |snapshot| {
        snapshot.is_idle() && snapshot.failure.is_some()
    })
    .await?;
    assert_eq!(snapshot.rolled_back, None);
    assert!(
        fixture
            .read(RECOVERY_RECORD)
            .contains("released_recovery = 7")
    );

    drop(client);
    fixture.terminate().await?;
    fixture.restart()?;
    let mut client = fixture.connect().await?;
    let snapshot = client.state().await?;
    assert_eq!(snapshot.rolled_back, None);
    assert!(snapshot.next.is_some());

    Ok(())
}

#[tokio::test]
async fn an_unrecorded_release_keeps_the_hold_and_makes_no_snapshot() -> TestResult {
    let fixture = Fixture::start(&recovered_layout(WITH_USERDATA))?;
    let record = fixture.root.join(RECOVERY_RECORD);
    std::fs::create_dir_all(&record)?;
    std::fs::write(record.join("blocker"), "")?;
    let mut client = fixture.connect().await?;
    assert_eq!(
        downloaded(&mut client).await?.rolled_back,
        Some(expected_hold()?)
    );

    client.apply().await?;
    let snapshot = wait_for(&mut client, |snapshot| {
        snapshot.is_idle() && snapshot.failure.is_some()
    })
    .await?;
    assert_eq!(snapshot.rolled_back, Some(expected_hold()?));
    assert!(
        !fixture
            .commands()
            .iter()
            .any(|line| line.starts_with("snapper") && line.contains(" create")),
        "{:?}",
        fixture.commands()
    );
    Ok(())
}

#[tokio::test]
async fn the_replaced_roots_are_pruned_after_the_snapshots() -> TestResult {
    let fixture = Fixture::start(&Options::chain())?;
    let mut client = fixture.connect().await?;
    downloaded(&mut client).await?;
    client.apply().await?;
    wait_for(&mut client, |snapshot| snapshot.pending_restart.is_some()).await?;

    let events = fixture.events();
    let position = |line: &str| events.iter().position(|event| event == line);
    let pruned_snapshots = position("snapper --no-dbus -c root delete 3");
    let pruned_roots = position("crownos-replaced-roots prune --keep 0");
    assert!(
        pruned_snapshots.is_some() && pruned_roots > pruned_snapshots,
        "{events:#?}"
    );
    wait_for_event(&fixture, "systemd-inhibit release").await
}

#[tokio::test]
async fn a_failing_replaced_roots_helper_does_not_fail_the_update() -> TestResult {
    let fixture = Fixture::start(&Options::chain())?;
    fixture.fail("replaced-roots")?;
    let mut client = fixture.connect().await?;
    downloaded(&mut client).await?;
    client.apply().await?;
    let snapshot = wait_for(&mut client, |snapshot| {
        snapshot.is_idle() && (snapshot.pending_restart.is_some() || snapshot.failure.is_some())
    })
    .await?;
    assert!(snapshot.failure.is_none(), "{:?}", snapshot.failure);
    assert!(
        fixture
            .events()
            .contains(&"crownos-replaced-roots prune --keep 0".to_owned())
    );
    assert!(
        fixture
            .daemon_log()
            .contains("cannot delete the roots that earlier rollbacks replaced")
    );
    Ok(())
}
