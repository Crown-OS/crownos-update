//! Runs an ARM update with the real `crownos-esp-kernel` of the platform
//! package, from the crownos-iso repository beside this one. Stubs stand for
//! the tools it calls, ukify included.

mod support;

use std::path::{Path, PathBuf};

use support::{Fixture, KERNEL_IMAGE, Options, ROLLBACK_KERNEL_IMAGE, TestResult, wait_for};
use update_client::{
    UpdateClient,
    proto::{ApplyStep, DownloadStatus, FailedStep, Snapshot},
};
use update_manifest::Platform;

const HELPER: &str = "../../crownos-iso/packaging/boot/systemd-boot/bin/crownos-esp-kernel";
const ROLLBACK_ADDON: &str = "efi/EFI/Linux/crownos-rollback.efi.extra.d/recover.addon.efi";
const KNOWN_DEVICE_TREE: &str = "boot/dtbs/qcom/x1e80100-known.dtb";
const RECOVER: &str = "crownos.recover=";
/// The initramfs changes with the command log, which grows in each update.
const STUBS: [(&str, &str); 6] = [
    ("mountpoint", "exit 0\n"),
    ("fdtget", "echo 'lenovo,known qcom,soc'\n"),
    ("df", "printf 'Avail\\n1000000000\\n'\n"),
    ("pacman", "echo /usr/lib/modules/7.4.0-test/\n"),
    (
        "mkinitcpio",
        "echo \"initramfs $2 $(wc -l < \"$CROWNOS_SYSROOT/commands.log\")\" > \"$4\"\n",
    ),
    // The image is the list of arguments, with the content of the initramfs.
    (
        "ukify",
        "for argument; do case $argument in\n\
         --output=*) output=${argument#*=} ;;\n\
         --initrd=*) image+=$(cat \"${argument#*=}\")$'\\n' ;;\n\
         *) image+=$argument$'\\n' ;;\n\
         esac; done\n\
         printf '%s' \"$image\" > \"$output\"\n",
    ),
];

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

fn helper() -> Option<PathBuf> {
    let helper = Path::new(env!("CARGO_MANIFEST_DIR")).join(HELPER);
    if helper.exists() {
        return Some(helper);
    }
    eprintln!("crownos-iso is not beside this repository; skipping");
    None
}

/// A system whose first kernel image the real helper built.
fn installed_system(platform: Platform, helper: &Path) -> Outcome<Fixture> {
    let mut files = vec![
        ("boot/Image", "kernel"),
        (KNOWN_DEVICE_TREE, "\u{1}lenovo,known\0qcom,soc\0"),
        (
            "usr/lib/systemd/boot/hwids/aa64/known.json",
            "{\n    \"compatible\": \"lenovo,known\"\n}\n",
        ),
        ("commands.log", ""),
    ];
    if platform == Platform::Snapdragon {
        files.extend([
            ("usr/lib/crownos/uki-devicetrees", "lenovo,known\n"),
            ("usr/lib/crownos/uki-cmdline", "clk_ignore_unused\n"),
        ]);
    }
    let fixture = Fixture::start(&Options {
        platform: Some(platform),
        files: &files,
        ..Options::chain()
    })?;
    for (name, body) in STUBS {
        fixture.write_tool(&format!("stubs/{name}"), body)?;
    }
    let root = fixture.root.display();
    fixture.write_tool(
        "crownos-esp-kernel",
        &format!(
            "echo \"crownos-esp-kernel $*\" >> '{root}/commands.log'\n\
             export PATH='{root}/tools/stubs':\"$PATH\" TMPDIR='{root}' \
             CROWNOS_ESP='{root}/efi' CROWNOS_SYSROOT='{root}'\n\
             exec bash '{}' \"$@\"\n",
            helper.display()
        ),
    )?;
    if !fixture.esp_kernel("install")?.success() {
        return Err("the helper could not build the first kernel image".into());
    }
    Ok(fixture)
}

async fn update(client: &mut UpdateClient) -> Outcome<Snapshot> {
    client.check().await?;
    wait_for(client, |snapshot| {
        snapshot.is_idle()
            && snapshot
                .next
                .as_ref()
                .is_some_and(|next| next.download == DownloadStatus::Complete)
    })
    .await?;
    client.apply().await?;
    wait_for(client, |snapshot| {
        snapshot.is_idle() && (snapshot.pending_restart.is_some() || snapshot.failure.is_some())
    })
    .await
}

#[tokio::test]
async fn the_packaged_helper_keeps_arguments_and_device_trees_for_the_rollback() -> TestResult {
    let Some(helper) = helper() else {
        return Ok(());
    };
    for platform in [Platform::Arm64, Platform::Snapdragon] {
        let fixture = installed_system(platform, &helper)?;
        let first = fixture.read(KERNEL_IMAGE);
        let is_snapdragon = platform == Platform::Snapdragon;
        assert!(first.contains("--cmdline=root=PARTUUID=abc rw quiet"));
        assert_eq!(first.contains("quiet clk_ignore_unused\n"), is_snapdragon);
        assert_eq!(first.contains(KNOWN_DEVICE_TREE), is_snapdragon);

        let mut client = fixture.connect().await?;
        let snapshot = update(&mut client).await?;
        assert!(snapshot.failure.is_none(), "{:?}", snapshot.failure);
        assert_eq!(fixture.read(ROLLBACK_KERNEL_IMAGE), first);
        assert!(
            fixture
                .read(ROLLBACK_ADDON)
                .contains("--cmdline=crownos.recover=7\n")
        );
        let second = fixture.read(KERNEL_IMAGE);
        assert_ne!(second, first);
        assert!(!first.contains(RECOVER) && !second.contains(RECOVER));
        assert_eq!(
            fixture.read("efi/loader/loader.conf"),
            "default crownos.efi\n"
        );

        assert!(fixture.esp_kernel("restore")?.success());
        assert_eq!(fixture.read(KERNEL_IMAGE), first);
    }
    Ok(())
}

#[tokio::test]
async fn a_release_without_a_known_device_tree_fails_with_a_way_back() -> TestResult {
    let Some(helper) = helper() else {
        return Ok(());
    };
    let fixture = installed_system(Platform::Snapdragon, &helper)?;
    let first = fixture.read(KERNEL_IMAGE);
    fixture.remove(KNOWN_DEVICE_TREE)?;

    let mut client = fixture.connect().await?;
    let failure = update(&mut client).await?.failure.ok_or("no failure")?;
    assert_eq!(failure.step, FailedStep::Apply(ApplyStep::Install));
    assert!(
        failure.message.contains("no device tree"),
        "{}",
        failure.message
    );
    assert!(failure.rollback.is_some());
    assert_eq!(fixture.read(ROLLBACK_KERNEL_IMAGE), first);
    assert!(fixture.read(ROLLBACK_ADDON).contains(RECOVER));
    Ok(())
}
