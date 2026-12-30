//! Updates of each platform against its own repository and boot files.

mod support;

use support::{
    Fixture, INSTALLED_KERNEL_IMAGE, KERNEL_IMAGE, NEW_KERNEL_IMAGE, Options,
    ROLLBACK_KERNEL_IMAGE, TestResult, wait_for,
};
use update_client::{
    UpdateClient,
    proto::{ApplyStep, DownloadStatus, FailedStep, Failure, SnapperNumber, Snapshot},
};
use update_manifest::Platform;

const ROLLBACK_ADDON: &str = "efi/EFI/Linux/crownos-rollback.efi.extra.d/recover.addon.efi";
const REFIND_ENTRY: &str = "efi/EFI/refind/crownos-rollback.conf";
const APPLIED_MARKER: &str = "var/lib/crownos/update/applied.toml";
const SECURE_BOOT: &str =
    "sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

fn system<'a>(platform: Platform, files: &'a [(&'a str, &'a str)]) -> Options<'a> {
    Options {
        platform: Some(platform),
        files,
        ..Options::chain()
    }
}

async fn download(client: &mut UpdateClient) -> TestResult {
    client.check().await?;
    let snapshot = wait_for(client, |snapshot| {
        snapshot.is_idle()
            && (snapshot.failure.is_some()
                || snapshot
                    .next
                    .as_ref()
                    .is_some_and(|next| next.download == DownloadStatus::Complete))
    })
    .await?;
    match snapshot.failure {
        Some(failure) => Err(failure.message.into()),
        None => Ok(()),
    }
}

async fn apply(client: &mut UpdateClient, earlier: Option<&Failure>) -> Outcome<Snapshot> {
    client.apply().await?;
    wait_for(client, |snapshot| {
        snapshot.is_idle()
            && (snapshot.pending_restart.is_some()
                || snapshot.failure.is_some() && snapshot.failure.as_ref() != earlier)
    })
    .await
}

async fn failed_check(fixture: &Fixture) -> Outcome<Failure> {
    let mut client = fixture.connect().await?;
    client.check().await?;
    let snapshot = wait_for(&mut client, |snapshot| {
        snapshot.is_idle() && snapshot.failure.is_some()
    })
    .await?;
    assert!(snapshot.next.is_none());
    Ok(snapshot.failure.ok_or("no failure")?)
}

/// Downloads the update, then expects that `apply` refuses it with `reason`
/// and changes nothing.
async fn assert_apply_is_refused(options: &Options<'_>, reason: &str) -> TestResult {
    let fixture = Fixture::start(options)?;
    let mut client = fixture.connect().await?;
    download(&mut client).await?;
    let commands = fixture.commands();
    let conf = fixture.read("etc/pacman.conf");
    let snapshot = apply(&mut client, None).await?;
    let failure = snapshot.failure.ok_or("no failure")?;
    assert_eq!(failure.step, FailedStep::Apply(ApplyStep::Snapshot));
    assert!(failure.message.contains(reason), "{}", failure.message);
    assert!(failure.rollback.is_none());
    assert!(snapshot.in_progress.is_none());
    assert_eq!(fixture.commands(), commands);
    assert_eq!(fixture.read("etc/pacman.conf"), conf);
    for path in [
        ROLLBACK_ADDON,
        REFIND_ENTRY,
        ROLLBACK_KERNEL_IMAGE,
        APPLIED_MARKER,
    ] {
        assert!(!fixture.exists(path), "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn an_arm_update_keeps_a_kernel_image_that_restore_brings_back() -> TestResult {
    for platform in [Platform::Arm64, Platform::Snapdragon] {
        let fixture = Fixture::start(&system(platform, &[]))?;
        let mut client = fixture.connect().await?;
        download(&mut client).await?;
        assert!(
            fixture
                .read("run/crownos/update/pacman.conf")
                .contains(&format!("repo.crownos.org/{platform}/v0.4.1/$arch\n"))
        );
        let snapshot = apply(&mut client, None).await?;
        assert!(snapshot.failure.is_none(), "{:?}", snapshot.failure);

        assert_eq!(fixture.read(ROLLBACK_ADDON), "crownos.recover=7\n");
        assert_eq!(fixture.read(ROLLBACK_KERNEL_IMAGE), INSTALLED_KERNEL_IMAGE);
        assert_eq!(fixture.read(KERNEL_IMAGE), NEW_KERNEL_IMAGE);
        assert!(!fixture.exists("efi/EFI/refind"));
        assert!(
            fixture
                .read("etc/pacman.conf")
                .contains(&format!("repo.crownos.org/{platform}/v0.4.1/$arch\n"))
        );
        let commands = fixture.commands();
        let position = |prefix: &str| commands.iter().position(|line| line.starts_with(prefix));
        let snapshot_taken = position("snapper --no-dbus -c root create");
        let kept = position("crownos-esp-kernel keep");
        let entry = position("crownos-esp-kernel rollback-entry 7");
        assert!(snapshot_taken.is_some() && snapshot_taken < kept);
        assert!(
            kept < entry && entry < position("pacman -Syu "),
            "{commands:?}"
        );
        let builds = commands
            .iter()
            .filter(|line| *line == "crownos-esp-kernel install");
        assert_eq!(builds.count(), 1, "only the pacman hook builds the image");

        assert!(fixture.esp_kernel("restore")?.success());
        assert_eq!(fixture.read(KERNEL_IMAGE), INSTALLED_KERNEL_IMAGE);
    }
    Ok(())
}

#[tokio::test]
async fn an_arm_retry_keeps_the_first_kernel_image() -> TestResult {
    let fixture = Fixture::start(&system(Platform::Arm64, &[]))?;
    fixture.fail("install")?;
    let mut client = fixture.connect().await?;
    download(&mut client).await?;
    let failure = apply(&mut client, None)
        .await?
        .failure
        .ok_or("no failure")?;
    assert_eq!(failure.step, FailedStep::Apply(ApplyStep::Install));
    assert_eq!(
        failure.rollback.as_ref().map(|rollback| rollback.snapshot),
        Some(SnapperNumber(7))
    );
    std::fs::write(fixture.root.join(KERNEL_IMAGE), NEW_KERNEL_IMAGE)?;

    fixture.repair("install")?;
    let snapshot = apply(&mut client, Some(&failure)).await?;
    assert!(snapshot.failure.is_none(), "{:?}", snapshot.failure);
    assert_eq!(fixture.read(ROLLBACK_KERNEL_IMAGE), INSTALLED_KERNEL_IMAGE);
    let keeps = fixture
        .commands()
        .iter()
        .filter(|line| *line == "crownos-esp-kernel keep")
        .count();
    assert_eq!(keeps, 1);
    Ok(())
}

#[tokio::test]
async fn an_arm_update_without_a_rollback_entry_stops_before_pacman() -> TestResult {
    for knob in ["esp-kernel", "rollback-entry"] {
        let fixture = Fixture::start(&system(
            Platform::Snapdragon,
            &[
                (ROLLBACK_KERNEL_IMAGE, "unified kernel image of 0.3.9"),
                (ROLLBACK_ADDON, "crownos.recover=3\n"),
            ],
        ))?;
        fixture.fail(knob)?;
        let mut client = fixture.connect().await?;
        download(&mut client).await?;
        let failure = apply(&mut client, None)
            .await?
            .failure
            .ok_or("no failure")?;
        assert_eq!(failure.step, FailedStep::Apply(ApplyStep::KeepKernel));
        assert!(failure.rollback.is_none());
        let commands = fixture.commands();
        assert_eq!(
            commands[commands.len() - 2..],
            [
                "crownos-esp-kernel remove-rollback-entry",
                "snapper --no-dbus -c root delete 7"
            ]
        );
        assert_eq!(fixture.read(KERNEL_IMAGE), INSTALLED_KERNEL_IMAGE);
        assert_eq!(fixture.exists(ROLLBACK_ADDON), knob == "esp-kernel");
    }
    Ok(())
}

/// pacman reports success when its hook could not build the kernel image.
#[tokio::test]
async fn an_arm_update_does_not_finish_with_the_old_kernel_image() -> TestResult {
    let fixture = Fixture::start(&system(Platform::Snapdragon, &[]))?;
    fixture.fail("kernel-build")?;
    let mut client = fixture.connect().await?;
    download(&mut client).await?;
    let snapshot = apply(&mut client, None).await?;
    let failure = snapshot.failure.ok_or("no failure")?;
    assert_eq!(failure.step, FailedStep::Apply(ApplyStep::Install));
    assert!(
        failure.message.contains("no device tree"),
        "{}",
        failure.message
    );
    assert!(failure.rollback.is_some());
    assert!(snapshot.pending_restart.is_none());
    assert!(fixture.read("etc/pacman.conf").contains("/v0.4.0/$arch"));
    assert_eq!(fixture.read(ROLLBACK_ADDON), "crownos.recover=7\n");

    fixture.repair("kernel-build")?;
    fixture.fail("kernel-build-once")?;
    let snapshot = apply(&mut client, Some(&failure)).await?;
    assert!(snapshot.failure.is_none(), "{:?}", snapshot.failure);
    assert_eq!(fixture.read(KERNEL_IMAGE), NEW_KERNEL_IMAGE);
    assert_eq!(fixture.read(ROLLBACK_KERNEL_IMAGE), INSTALLED_KERNEL_IMAGE);
    Ok(())
}

#[tokio::test]
async fn an_arm_update_without_a_way_back_is_refused() -> TestResult {
    let on = [(SECURE_BOOT, "\u{6}\0\0\0\u{1}")];
    assert_apply_is_refused(&system(Platform::Arm64, &on), "Secure Boot is on").await?;

    let off = [(SECURE_BOOT, "\u{6}\0\0\0\0")];
    let fixture = Fixture::start(&system(Platform::Arm64, &off))?;
    let mut client = fixture.connect().await?;
    download(&mut client).await?;
    fixture.remove(KERNEL_IMAGE)?;
    let failure = apply(&mut client, None)
        .await?
        .failure
        .ok_or("no failure")?;
    assert!(
        failure.message.contains("crownos.efi is missing"),
        "{}",
        failure.message
    );
    Ok(())
}

#[tokio::test]
async fn apple_silicon_downloads_but_leaves_the_boot_chain_of_aurora_alone() -> TestResult {
    assert_apply_is_refused(
        &system(Platform::AppleSilicon, &[]),
        "Aurora starts this Mac",
    )
    .await
}

#[tokio::test]
async fn an_intel_mac_uses_its_own_repository_and_an_installed_refind() -> TestResult {
    let fixture = Fixture::start(&system(Platform::MacIntel, &[]))?;
    let mut client = fixture.connect().await?;
    download(&mut client).await?;
    let snapshot = apply(&mut client, None).await?;
    assert!(snapshot.failure.is_none(), "{:?}", snapshot.failure);
    assert!(fixture.read(REFIND_ENTRY).contains("crownos.recover=7"));
    assert!(!fixture.exists("efi/EFI/Linux"));
    assert!(
        fixture
            .read("etc/pacman.conf")
            .contains("repo.crownos.org/mac-intel/v0.4.1/$arch\n")
    );

    let fixture = Fixture::start(&system(Platform::MacIntel, &[]))?;
    std::fs::remove_dir(fixture.root.join("efi/EFI/refind"))?;
    let mut client = fixture.connect().await?;
    download(&mut client).await?;
    let failure = apply(&mut client, None)
        .await?
        .failure
        .ok_or("no failure")?;
    assert_eq!(failure.step, FailedStep::Apply(ApplyStep::Snapshot));
    assert!(
        !fixture
            .commands()
            .iter()
            .any(|line| line.starts_with("snapper"))
    );
    assert!(!fixture.exists("efi/EFI/refind"));
    Ok(())
}

#[tokio::test]
async fn an_x86_64_system_updates_from_the_platform_layout_too() -> TestResult {
    let fixture = Fixture::start(&system(Platform::X86_64, &[]))?;
    let mut client = fixture.connect().await?;
    download(&mut client).await?;
    let snapshot = apply(&mut client, None).await?;
    assert!(snapshot.failure.is_none(), "{:?}", snapshot.failure);
    assert!(fixture.read(REFIND_ENTRY).contains("crownos.recover=7"));
    assert!(
        fixture
            .read("etc/pacman.conf")
            .contains("repo.crownos.org/x86_64/v0.4.1/$arch\n")
    );
    Ok(())
}

#[tokio::test]
async fn a_manifest_of_another_platform_is_a_check_failure() -> TestResult {
    let fixture = Fixture::start(&system(Platform::Snapdragon, &[]))?;
    let manifest = "repo/snapdragon/v0.4.1/manifest.toml";
    let foreign = fixture
        .read(manifest)
        .replace("\"snapdragon\"", "\"arm64\"");
    std::fs::write(fixture.root.join(manifest), foreign)?;
    let failure = failed_check(&fixture).await?;
    assert_eq!(failure.step, FailedStep::Check);
    assert!(
        failure
            .message
            .contains("the release is for arm64, but this system is CrownOS for snapdragon"),
        "{}",
        failure.message
    );
    assert!(fixture.commands().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_system_that_does_not_know_its_platform_is_not_updated() -> TestResult {
    let foreign_server = "[crownos]\nServer = https://repo.crownos.org/arm64/v0.4.0/$arch\n\
        Server = https://mirror.example/snapdragon/v0.4.0/$arch\n";
    let legacy_server = "[crownos]\nServer = https://repo.crownos.org/v0.4.0/$arch\n";
    let cases = [
        (
            Platform::Arm64,
            ("etc/pacman.conf", foreign_server),
            "at the repository for snapdragon",
        ),
        (
            Platform::Arm64,
            ("etc/pacman.conf", legacy_server),
            "at the repository for x86_64",
        ),
        (
            Platform::Arm64,
            ("usr/lib/crownos/platform", "riscv64\n"),
            "does not name the platform",
        ),
        (
            Platform::X86_64,
            ("proc/sys/kernel/arch", "aarch64\n"),
            "the computer runs aarch64",
        ),
    ];
    for (platform, file, reason) in cases {
        let fixture = Fixture::start(&system(platform, &[file]))?;
        let failure = failed_check(&fixture).await?;
        assert_eq!(failure.step, FailedStep::DetectRelease);
        assert!(failure.message.contains(reason), "{}", failure.message);
        assert!(fixture.commands().is_empty());
    }

    let fixture = Fixture::start(&Options {
        files: &[("proc/sys/kernel/arch", "aarch64\n")],
        ..Options::chain()
    })?;
    let failure = failed_check(&fixture).await?;
    assert!(
        failure
            .message
            .contains("usr/lib/crownos/platform is missing"),
        "{}",
        failure.message
    );
    Ok(())
}

#[tokio::test]
async fn a_release_that_was_saved_for_another_platform_is_not_applied() -> TestResult {
    let fixture = Fixture::start(&system(Platform::Arm64, &[]))?;
    let mut client = fixture.connect().await?;
    download(&mut client).await?;
    let saved = "var/lib/crownos/update/next-manifest.toml";
    let foreign = fixture.read(saved).replace("\"arm64\"", "\"snapdragon\"");
    std::fs::write(fixture.root.join(saved), foreign)?;
    let commands = fixture.commands();
    let failure = apply(&mut client, None)
        .await?
        .failure
        .ok_or("no failure")?;
    assert!(
        failure.message.contains("the release is for snapdragon"),
        "{}",
        failure.message
    );
    assert_eq!(fixture.commands(), commands);
    Ok(())
}
