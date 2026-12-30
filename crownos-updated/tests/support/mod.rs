//! A fixture root with fake tools and a `file://` repository, and the daemon
//! running against it.

// Each test crate uses a part of this module.
#![allow(dead_code)]

use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::Duration,
};

use tokio::time::{Instant, sleep};
use update_client::UpdateClient;
use update_client::proto::Snapshot;
use update_manifest::Platform;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;
type FixtureResult<T> = Result<T, Box<dyn std::error::Error>>;

pub const KERNEL_IMAGE: &str = "efi/EFI/Linux/crownos.efi";
pub const ROLLBACK_KERNEL_IMAGE: &str = "efi/EFI/Linux/crownos-rollback.efi";
const ROLLBACK_ADDONS: &str = "efi/EFI/Linux/crownos-rollback.efi.extra.d";
pub const NEW_KERNEL_IMAGE: &str = "unified kernel image of 0.4.1, which is longer";
pub const INSTALLED_KERNEL_IMAGE: &str = "unified kernel image of 0.4.0";
pub const RUNNING_KERNEL: &str = "6.12.1-test";
const FINGERPRINT: &str = "AB12CD34AB12CD34AB12CD34AB12CD34AB12CD34";
const WAIT_LIMIT: Duration = Duration::from_secs(20);
const AUXILIARY_PREFIXES: [&str; 2] = ["systemd-inhibit", "crownos-replaced-roots"];
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Writing an executable while another thread forks makes the exec fail
/// with "text file busy"; fixtures are written and started one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

pub struct Release<'a> {
    pub version: &'a str,
    pub restart: &'a str,
    pub releases: &'a [&'a str],
    pub packages: &'a [&'a str],
    pub retired: &'a [&'a str],
}

pub struct Options<'a> {
    /// The installed platform. `None` is a system from before the platforms:
    /// no platform file, and a repository and manifests that name none.
    pub platform: Option<Platform>,
    pub installed_version: &'a str,
    pub installed_packages: &'a [&'a str],
    pub stable: Release<'a>,
    pub next: Option<Release<'a>>,
    /// `Some(status)` installs a post-update script that exits with it.
    pub post_update_exit_status: Option<u8>,
    pub administrator: bool,
    /// Files written under the root after the standard ones.
    pub files: &'a [(&'a str, &'a str)],
    /// Seconds until the first scheduled check; `None` keeps the default.
    pub first_check_seconds: Option<u64>,
}

pub struct Fixture {
    _directory: tempfile::TempDir,
    pub root: PathBuf,
    first_check_seconds: Option<u64>,
    daemon: Child,
}

impl Options<'_> {
    pub fn chain() -> Self {
        Options {
            platform: None,
            installed_version: "0.4.0",
            installed_packages: &["crownbar"],
            stable: Release {
                version: "0.4.2",
                restart: "reboot",
                releases: &["0.4.0", "0.4.1", "0.4.2"],
                packages: &["crownbar", "crowndock"],
                retired: &[],
            },
            next: Some(Release {
                version: "0.4.1",
                restart: "soft-reboot",
                releases: &["0.4.0", "0.4.1"],
                packages: &["crownbar", "crowndock"],
                retired: &[],
            }),
            post_update_exit_status: None,
            administrator: true,
            files: &[],
            first_check_seconds: None,
        }
    }
}

impl Fixture {
    pub fn start(options: &Options<'_>) -> FixtureResult<Self> {
        let _serial = SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let directory = tempfile::Builder::new().prefix("cu").tempdir_in("/tmp")?;
        let root = directory.path().to_owned();
        write_root(&root, options)?;
        write_repository(&root, options)?;
        write_tools(&root)?;
        let daemon = spawn_daemon(&root, options.first_check_seconds)?;
        Ok(Self {
            _directory: directory,
            root,
            first_check_seconds: options.first_check_seconds,
            daemon,
        })
    }

    /// Starts a new daemon on the same root. Stop the old one first.
    pub fn restart(&mut self) -> FixtureResult<()> {
        self.daemon = spawn_daemon(&self.root, self.first_check_seconds)?;
        Ok(())
    }

    pub async fn connect(&self) -> FixtureResult<UpdateClient> {
        let deadline = Instant::now() + WAIT_LIMIT;
        loop {
            match UpdateClient::connect_in(&self.root.join("run/crownos")).await {
                Ok(client) => return Ok(client),
                Err(error) if Instant::now() > deadline => return Err(error.into()),
                Err(_) => sleep(POLL_INTERVAL).await,
            }
        }
    }

    /// Lines the fake tools and the post-update script wrote, with the
    /// fixture root shortened to `ROOT`. The lines of the sleep lock and of
    /// the replaced-roots helper are only in `events`.
    pub fn commands(&self) -> Vec<String> {
        self.events()
            .into_iter()
            .filter(|line| {
                !AUXILIARY_PREFIXES
                    .iter()
                    .any(|prefix| line.starts_with(prefix))
            })
            .collect()
    }

    /// Every line of the log, in the order the tools wrote it.
    pub fn events(&self) -> Vec<String> {
        let root = self.root.display().to_string();
        fs::read_to_string(self.root.join("commands.log"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.replace(&root, "ROOT"))
            .collect()
    }

    pub fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap_or_default()
    }

    pub fn link_target(&self, path: &str) -> Option<PathBuf> {
        fs::read_link(self.root.join(path)).ok()
    }

    pub fn exists(&self, path: &str) -> bool {
        self.root.join(path).exists()
    }

    /// Makes the fake tool behind `knob` fail, or misbehave, from now on.
    pub fn fail(&self, knob: &str) -> std::io::Result<()> {
        fs::write(self.root.join("fail").join(knob), "")
    }

    pub fn repair(&self, knob: &str) -> std::io::Result<()> {
        fs::remove_file(self.root.join("fail").join(knob))
    }

    pub fn remove(&self, path: &str) -> std::io::Result<()> {
        fs::remove_file(self.root.join(path))
    }

    /// Sends SIGTERM to the daemon and waits until it exits.
    pub async fn terminate(&mut self) -> FixtureResult<std::process::ExitStatus> {
        let status = Command::new("kill")
            .args(["-TERM", &self.daemon.id().to_string()])
            .status()?;
        if !status.success() {
            return Err("kill failed".into());
        }
        let deadline = Instant::now() + WAIT_LIMIT;
        loop {
            if let Some(status) = self.daemon.try_wait()? {
                return Ok(status);
            }
            if Instant::now() > deadline {
                return Err("the daemon did not stop".into());
            }
            sleep(POLL_INTERVAL).await;
        }
    }

    /// Replaces a fake tool, or adds one, before the daemon runs it.
    pub fn write_tool(&self, name: &str, body: &str) -> std::io::Result<()> {
        let _serial = SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        write_script(&self.root.join("tools").join(name), body)
    }

    /// Runs `crownos-esp-kernel`, as the boot units do.
    pub fn esp_kernel(&self, verb: &str) -> std::io::Result<std::process::ExitStatus> {
        let _serial = SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Command::new(self.root.join("tools/crownos-esp-kernel"))
            .arg(verb)
            .status()
    }

    pub fn daemon_log(&self) -> String {
        self.read("daemon.log")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn spawn_daemon(root: &Path, first_check_seconds: Option<u64>) -> FixtureResult<Child> {
    let mut daemon = Command::new(env!("CARGO_BIN_EXE_crownos-updated"));
    match first_check_seconds {
        Some(seconds) => daemon.env("CROWNOS_UPDATE_FIRST_CHECK_SECONDS", seconds.to_string()),
        None => daemon.env_remove("CROWNOS_UPDATE_FIRST_CHECK_SECONDS"),
    };
    Ok(daemon
        .env("CROWNOS_UPDATE_ROOT", root)
        .env("CROWNOS_UPDATE_TOOLS", root.join("tools"))
        .env(
            "CROWNOS_REPOSITORY_URL",
            format!("file://{}", root.join("repo").display()),
        )
        .env("RUST_LOG", "debug")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(root.join("daemon.log"))?,
        )
        .spawn()?)
}

/// Polls the state until `done` holds.
pub async fn wait_for(
    client: &mut UpdateClient,
    done: impl Fn(&Snapshot) -> bool,
) -> FixtureResult<Snapshot> {
    let deadline = Instant::now() + WAIT_LIMIT;
    loop {
        let snapshot = client.state().await?;
        if done(&snapshot) {
            return Ok(snapshot);
        }
        if Instant::now() > deadline {
            return Err(format!("timed out in {snapshot:#?}").into());
        }
        sleep(POLL_INTERVAL).await;
    }
}

fn write_file(root: &Path, path: &str, contents: &str) -> std::io::Result<()> {
    let path = root.join(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, contents)
}

fn write_script(path: &Path, body: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, format!("#!/bin/sh\n{body}"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

fn write_root(root: &Path, options: &Options<'_>) -> FixtureResult<()> {
    let metadata = fs::metadata(root)?;
    let wheel_members = if options.administrator { "tester" } else { "" };
    write_file(
        root,
        "etc/os-release",
        &format!("NAME=CrownOS\nVERSION_ID={}\n", options.installed_version),
    )?;
    write_file(
        root,
        "etc/pacman.conf",
        &format!(
            "[options]\nArchitecture = auto\n\n[crownos]\nSigLevel = Required\nServer = https://repo.crownos.org/{}v{}/$arch\n\n[core]\nInclude = /etc/pacman.d/mirrorlist\n",
            platform_directory(options.platform),
            options.installed_version
        ),
    )?;
    write_file(
        root,
        "etc/passwd",
        &format!(
            "tester:x:{}:{}::/home/tester:/bin/sh\n",
            metadata.uid(),
            metadata.gid()
        ),
    )?;
    write_file(
        root,
        "etc/group",
        &format!("wheel:x:4242:{wheel_members}\n"),
    )?;
    write_file(root, "etc/kernel/cmdline", "root=PARTUUID=abc rw quiet\n")?;
    write_file(root, "proc/sys/kernel/random/boot_id", "boot-1\n")?;
    write_file(
        root,
        "usr/share/pacman/keyrings/crownos-trusted",
        &format!("{FINGERPRINT}:4:\n"),
    )?;
    write_file(root, "installed", &options.installed_packages.join("\n"))?;
    write_file(root, "versions", "")?;
    write_file(root, "preview", "")?;
    write_file(
        root,
        "proc/sys/kernel/osrelease",
        &format!("{RUNNING_KERNEL}\n"),
    )?;
    fs::create_dir_all(root.join("usr/lib/modules").join(RUNNING_KERNEL))?;
    write_file(
        root,
        "snapper-list.json",
        r#"{"root": [{"number": 0, "userdata": null}, {"number": 3, "userdata": {"crownos-rollback": "0.4.0"}}, {"number": 5, "userdata": {"important": "yes"}}, {"number": 7, "userdata": {"crownos-rollback": "0.4.1"}}]}"#,
    )?;
    fs::create_dir_all(root.join("var/lib/pacman/local"))?;
    write_platform(root, options.platform)?;
    fs::create_dir_all(root.join("fail"))?;
    for (path, contents) in options.files {
        write_file(root, path, contents)?;
    }
    let Some(exit_status) = options.post_update_exit_status else {
        return Ok(());
    };
    write_script(
        &root.join("usr/lib/crownos/post-update"),
        &format!(
            "echo \"post-update $CROWNOS_FROM_VERSION $CROWNOS_TO_VERSION\" >> '{}'\nexit {exit_status}\n",
            root.join("commands.log").display()
        ),
    )?;
    Ok(())
}

fn platform_directory(platform: Option<Platform>) -> String {
    platform.map_or_else(String::new, |platform| format!("{platform}/"))
}

/// The platform file and the boot files that its installer leaves on the ESP.
fn write_platform(root: &Path, platform: Option<Platform>) -> std::io::Result<()> {
    if let Some(platform) = platform {
        write_file(root, "usr/lib/crownos/platform", &format!("{platform}\n"))?;
    }
    let platform = platform.unwrap_or_default();
    write_file(
        root,
        "proc/sys/kernel/arch",
        &format!("{}\n", platform.architecture()),
    )?;
    match platform {
        Platform::X86_64 | Platform::MacIntel => fs::create_dir_all(root.join("efi/EFI/refind")),
        Platform::Arm64 | Platform::Snapdragon => {
            write_file(root, "kernel-after", NEW_KERNEL_IMAGE)?;
            write_file(root, KERNEL_IMAGE, INSTALLED_KERNEL_IMAGE)
        }
        Platform::AppleSilicon => write_file(root, "efi/m1n1/boot.bin", "aurora"),
    }
}

fn manifest(release: &Release<'_>, platform: Option<Platform>) -> String {
    let quoted = |items: &[&str]| {
        items
            .iter()
            .map(|item| format!("\"{item}\""))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let target = platform.map_or_else(String::new, |platform| {
        format!(
            "platform = \"{platform}\"\narchitecture = \"{}\"\n",
            platform.architecture()
        )
    });
    let package = platform.map(|platform| format!("crownos-platform-{platform}"));
    let mut packages = release.packages.to_vec();
    packages.extend(package.as_deref());
    format!(
        "{target}version = \"{}\"\nbuild_id = \"fixture\"\nchannel = \"stable\"\nrestart = \"{}\"\nnotes = \"notes.md\"\nreleases = [{}]\npackages = [{}]\nretired = [{}]\n",
        release.version,
        release.restart,
        quoted(release.releases),
        quoted(&packages),
        quoted(release.retired)
    )
}

fn write_repository(root: &Path, options: &Options<'_>) -> std::io::Result<()> {
    let channels = std::iter::once(("stable".to_owned(), &options.stable)).chain(
        options
            .next
            .iter()
            .map(|next| (format!("v{}", next.version), next)),
    );
    let platform = platform_directory(options.platform);
    for (channel, release) in channels {
        for (file, contents) in [
            ("manifest.toml", manifest(release, options.platform)),
            (
                "notes.md",
                format!("## CrownOS {}\n\nFaster updates.\n", release.version),
            ),
        ] {
            write_file(root, &format!("repo/{platform}{channel}/{file}"), &contents)?;
            write_file(
                root,
                &format!("repo/{platform}{channel}/{file}.sig"),
                "signature",
            )?;
        }
    }
    Ok(())
}

fn write_tools(root: &Path) -> std::io::Result<()> {
    let log = root.join("commands.log");
    let log = log.display();
    let root_text = root.display();
    let status = format!(
        "[GNUPG:] GOODSIG 1 CrownOS\n[GNUPG:] VALIDSIG {FINGERPRINT} 2026 1 0 4 0 22 10 00 {FINGERPRINT}\n"
    );
    let tools = root.join("tools");
    write_script(
        &tools.join("gpg"),
        &format!(
            "cat >/dev/null\n\
             if [ -e '{root_text}/fail/gpg' ]; then echo '[GNUPG:] BADSIG 1 CrownOS'; exit 1; fi\n\
             printf '%s' '{status}'\n"
        ),
    )?;
    write_script(
        &tools.join("pacman"),
        &format!(
            "echo \"pacman $*\" >> '{log}'\n\
             case \"$1\" in\n\
             -Qq) cat '{root_text}/installed' ;;\n\
             -Q)\n\
               if [ $# -gt 1 ]; then exit 1; fi\n\
               cat '{root_text}/versions' ;;\n\
             -Sup)\n\
               if [ -e '{root_text}/fail/preview' ]; then echo 'error: cannot read databases' >&2; exit 1; fi\n\
               cat '{root_text}/preview' ;;\n\
             -Syuw)\n\
               if [ -e '{root_text}/fail/download' ]; then echo 'error: failed retrieving file' >&2; exit 1; fi\n\
               if [ -e '{root_text}/fail/slow-download' ]; then sleep 1; fi\n\
               echo 'downloading crowndock 100%' ;;\n\
             -Syu)\n\
               grep '^Server' '{root_text}/etc/pacman.conf' | sed 's/^/pacman sees /' >> '{log}'\n\
               if [ -e '{root_text}/fail/install' ]; then echo 'error: failed to commit transaction' >&2; exit 1; fi\n\
               if [ -e '{root_text}/fail/slow-install' ]; then sleep 1; fi\n\
               if [ -e '{root_text}/fail/install-late' ]; then cp '{root_text}/versions-after' '{root_text}/versions'; echo 'error: failed to commit transaction' >&2; exit 1; fi\n\
               if [ -e '{root_text}/{KERNEL_IMAGE}' ]; then\n\
                 '{root_text}/tools/crownos-esp-kernel' install || echo 'error: command failed to execute correctly' >&2\n\
               fi\n\
               if [ -e '{root_text}/versions-after' ]; then cp '{root_text}/versions-after' '{root_text}/versions'; fi\n\
               echo '(1/2) upgrading crownbar'; echo '(2/2) installing crowndock' ;;\n\
             esac\n"
        ),
    )?;
    write_script(
        &tools.join("snapper"),
        &format!(
            "echo \"snapper $*\" >> '{log}'\n\
             case \"$*\" in\n\
             *' create '*) echo 7 ;;\n\
             *'--jsonout list'*) cat '{root_text}/snapper-list.json' ;;\n\
             esac\n"
        ),
    )?;
    write_script(
        &tools.join("crownos-esp-kernel"),
        &format!(
            "echo \"crownos-esp-kernel $*\" >> '{log}'\n\
             if [ -e '{root_text}/fail/esp-kernel' ]; then echo 'no kernel on the ESP' >&2; exit 1; fi\n\
             [ -e '{root_text}/{KERNEL_IMAGE}' ] || exit 0\n\
             case \"$1\" in\n\
             install)\n\
               if [ -e '{root_text}/fail/kernel-build' ]; then echo 'no device tree belongs to a known board' >&2; exit 1; fi\n\
               if rm '{root_text}/fail/kernel-build-once' 2>/dev/null; then exit 1; fi\n\
               cp '{root_text}/kernel-after' '{root_text}/{KERNEL_IMAGE}' ;;\n\
             keep) rm -rf '{root_text}/{ROLLBACK_ADDONS}'; cp '{root_text}/{KERNEL_IMAGE}' '{root_text}/{ROLLBACK_KERNEL_IMAGE}' ;;\n\
             rollback-entry)\n\
               if [ -e '{root_text}/fail/rollback-entry' ]; then echo 'ukify could not build the rollback entry' >&2; exit 1; fi\n\
               [ -s '{root_text}/{ROLLBACK_KERNEL_IMAGE}' ] || exit 1\n\
               mkdir -p '{root_text}/{ROLLBACK_ADDONS}'\n\
               echo \"crownos.recover=$2\" > '{root_text}/{ROLLBACK_ADDONS}/recover.addon.efi' ;;\n\
             remove-rollback-entry) rm -rf '{root_text}/{ROLLBACK_ADDONS}' '{root_text}/{ROLLBACK_KERNEL_IMAGE}' ;;\n\
             restore) cp '{root_text}/{ROLLBACK_KERNEL_IMAGE}' '{root_text}/{KERNEL_IMAGE}' ;;\n\
             esac\n"
        ),
    )?;
    write_script(
        &tools.join("systemctl"),
        &format!(
            "echo \"systemctl $*\" >> '{log}'\n\
             if [ \"$1\" = show ]; then echo 0; fi\n\
             if [ \"$1\" = preset ] && [ -e '{root_text}/fail/preset' ]; then echo 'Failed to preset unit' >&2; exit 1; fi\n"
        ),
    )?;
    write_script(
        &tools.join("systemd-inhibit"),
        &format!(
            "if [ -e '{root_text}/fail/inhibit' ]; then echo 'no bus' >&2; exit 1; fi\n\
             echo \"systemd-inhibit hold $*\" >> '{log}'\n\
             for argument; do case \"$argument\" in --*) shift ;; *) break ;; esac; done\n\
             exec 3<&0\n\
             ( \"$@\" <&3; echo 'systemd-inhibit release' >> '{log}' ) &\n\
             wait\n"
        ),
    )?;
    write_script(
        &tools.join("crownos-replaced-roots"),
        &format!(
            "echo \"crownos-replaced-roots $*\" >> '{log}'\n\
             if [ -e '{root_text}/fail/replaced-roots' ]; then echo 'cannot mount' >&2; exit 1; fi\n"
        ),
    )
}
