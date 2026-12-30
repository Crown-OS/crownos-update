# crownos-update

crownos-update moves an installed CrownOS system from one release to the next
release. It does one release at a time. Before each update it makes a snapper
snapshot and keeps the current kernel, so you can go back from the boot menu.

## Crates

| Crate | Kind | Purpose |
|---|---|---|
| `update-manifest` | library | Release versions, the platforms, the signed `manifest.toml`, the release chain and the channel rules. The `fetch` feature adds the download and the signature check against the pacman keyring. |
| `update-proto` | library | The `crownos-ipc` contract: `state`, `check`, `download`, `apply`, `restart`, the `StateChanged` and `Progress` events, and the `Snapshot` types. `Snapshot.rolled_back` tells that the system runs a rolled-back root and holds the failed release. |
| `update-client` | library | `UpdateClient` for apps such as Settings: connect, call the verbs and read the events in order. |
| `crownos-updated` | binary | The root daemon. It runs each step and keeps the state. |
| `crownos-update-notify` | binary | A user service. It shows one notification for each new release. A click opens Settings on System Updates. |

## Platforms

Each platform has its own repository, manifest and boot loader:

| Platform | Architecture | Boot loader | Way back |
|---|---|---|---|
| `x86_64` | x86_64 | rEFInd | The kept kernel pair and a hidden rEFInd entry |
| `mac-intel` | x86_64 | rEFInd | The same. `/efi/EFI/refind` must exist before the update. |
| `arm64` | aarch64 | systemd-boot | `crownos-rollback.efi` and its addon |
| `snapdragon` | aarch64 | systemd-boot | The same |
| `apple-silicon` | aarch64 | Aurora | None. The daemon downloads an update, but always refuses `apply`. |

- **Identity**: the package `crownos-platform-<id>` installs
  `/usr/lib/crownos/platform`, which holds the platform ID. When the file is
  missing on an x86_64 kernel, the platform is `x86_64`, because older
  releases do not have the file. In all other cases a missing file, an unknown
  ID or an ID that does not fit `/proc/sys/kernel/arch` is an error, and the
  daemon does not update the system.
- **URLs**: a channel is at
  `https://download.crownos.org/repo/<platform>/<channel>/`, with the packages in
  `$arch` and the manifest in `manifest.toml`. The older layout
  `https://repo.crownos.org/<channel>/` means `x86_64`. The daemon reads the
  layout from the `[crownos]` server in `pacman.conf` and keeps it, so an older
  system stays on its layout.
- **Manifest**: `platform` names the platform of the release. A manifest
  without it is for `x86_64`. The daemon refuses a manifest when `platform` is
  not the platform of its URL, when `architecture` does not fit `platform`, or
  when `packages` has the `crownos-platform-` package of another platform.
  Each platform release must include its own platform package. Only legacy
  x86-64 releases without an architecture can omit it. A correct signature
  does not change these checks.
- **`pacman.conf`**: each `[crownos]` server must belong to the installed
  platform. The daemon looks at this before each pacman command that can
  download or install, and before it writes the new channel.

The daemon looks at the platform again at the start of `apply`, before it makes
a snapshot.

## The socket

The daemon listens on `/run/crownos/crownos-updated.sock` with mode 0666.
Every local user can read the state and receive the events. Only root and the
members of `wheel` can call `check`, `download`, `apply` and `restart`. Other
users get the error code `UNAUTHORIZED`. A verb that does not fit the current
state gets `WRONG_PHASE` (100), with a sentence that tells why. `apply` gets
`POWER_REQUIRED` (101) when the battery is low and no charger is connected. The
message is a sentence for the user, for example "The battery is at 18 %.
Connect the charger, then update." `UpdateClient` shows it as
`ClientError::PowerRequired`.

`crownos-ipc` hashes the written signature of each call. The `Snapshot` type
travels as `SnapshotV2`. When the wire format of the snapshot changes, the
alias gets a new name. A client that is newer than the running daemon then gets
the error code `UNKNOWN_METHOD` (1) and does not read wrong bytes.
`UpdateClient` shows this as `ClientError::RestartRequired`. The `state()` call is
the probe that returns it against an old daemon; a subscribe alone succeeds without an error: the daemon
is replaced when the computer restarts. `crownos-update-notify` stays quiet in
this case and tries again later. The test `the_wire_bytes_of_a_snapshot_do_not_change`
holds the bytes of a sample snapshot. Change the alias name when it fails.

### Power protection

- The daemon looks at `/sys/class/power_supply` when it gets `apply`. External
  power is any `Mains`, `USB` (also `USB_C`, `USB_PD`) or `Wireless` supply
  that is not `scope=Device` and has `online` other than 0, or any system
  battery with the status `Charging` or `Full`. A peripheral battery (mouse,
  keyboard, `scope=Device`) does not count.
- Without external power, the daemon takes the average `capacity` of the system
  batteries. Below `MINIMUM_BATTERY_PERCENT` (30) it refuses `apply`, before it
  runs a snapper command. A computer without a battery, and a battery that
  cannot be read, never refuse.
- From the start of an apply until it ends, the daemon holds a
  `systemd-inhibit` lock (`sleep`, `shutdown`, `idle`, `handle-lid-switch`,
  `handle-power-key`, `handle-suspend-key`, `handle-hibernate-key`,
  mode `block`). The lock is a child process that runs
  `systemd-inhibit ... sh -c 'echo held; exec cat'` with a pipe as input. The
  daemon waits for the line `held`. When the daemon drops the pipe, or dies,
  `cat` ends and the lock is gone. When the lock cannot be taken, the daemon
  writes a line with the first line of the error output of `systemd-inhibit` to the
  log tail and the update continues.
- On systemd 262-1, `systemd-logind` crashed once when this argv took the lock
  as a normal user, and it left a record in `/run/systemd/inhibit`. That argv
  included `handle-reboot-key`. The cause is not known. The daemon does not
  block `handle-reboot-key` as a precaution; the `shutdown` block still covers
  reboot requests. Test the exact `systemd-inhibit` argv as root in a virtual
  machine before a release. Never run it on a development computer.

### The rollback hold

After a rollback, the failed release is still the next release, and Settings
would offer it again at once. The daemon fills `Snapshot.rolled_back` so that
Settings asks before it tries that release again. The hold has no effect on the
check or the download, and `apply` stays allowed.

- The running root is a copy of a rollback when `/proc/self/mountinfo` shows the
  root subvolume `/@snapshots/<M>/snapshot` and `/.snapshots/<M>/info.xml` has
  the userdata `crownos-recovered-from=<N>` or the description "Recovered from
  snapshot <N>". `<N>` is the snapshot that the rollback restored.
- The failed release is the `crownos-rollback` userdata of snapshot `<N>` in
  `snapper --jsonout list`. When snapper cannot tell, it is the next release.
- The hold applies when the system runs such a copy, `recovery.toml` does not
  name `<N>`, the installed release is older than the failed release and the
  failed release is the next release. `RolledBack.restored` is the installed release.
- `apply` writes `released_recovery = <N>` to `recovery.toml` and clears
  `rolled_back`. The hold does not return after a restart of the daemon.
- A new apply runs `crownos-replaced-roots prune --keep 0` after it deletes the
  older rollback snapshots. This deletes the roots that earlier rollbacks
  replaced. A missing helper or a failure only writes a warning.

## The update steps

1. **Check**: a stable install reads the `stable` manifest and takes the
   first release in its `releases` list that is after the installed release.
   Then it reads the manifest and the notes of that release from its
   `v<X.Y.Z>` channel. A testing install stays on `testing`: it takes the
   version of the `testing` manifest when that version is after the installed
   one. Tags are not candidates for a testing install. All files must have a
   valid CrownOS signature.
2. **Download**: `pacman -Syuw` with a copy of `pacman.conf` that points
   `[crownos]` at the next release. A check starts the download
   automatically. The download uses a private database path,
   `/var/lib/crownos/update/db`, with `--logfile /dev/null`. Its `local`
   entry is a symbolic link to `/var/lib/pacman/local`, so pacman knows the
   installed packages. The download does not take the lock of the system
   database and does not change the system database, so a package manager of
   the user can run at the same time. The daemon removes a private `db.lck` that
   a killed download left behind. After the download, `pacman -Sup
   --print-format %n --needed` with `LC_ALL=C` lists the packages that the
   upgrade installs. The daemon looks them up in the restart rules of
   `update-manifest` (`restart_rules.rs`) and keeps the result as
   `needed_restart` of the next release. When this preview fails, the daemon
   writes a warning and keeps the `needed_restart` of an earlier preview, or no
   `needed_restart` when no earlier preview gave one; the download is still
   complete.
3. **Apply**: a low battery without a charger stops the apply (see Power
   protection). When `/var/lib/pacman/db.lck` exists, stop before the snapshot
   with the message "Another program is installing packages. Wait until it
   stops, then try again. If no program is installing packages, remove
   /var/lib/pacman/db.lck." An update that already has its rollback keeps the
   rollback in the failure. Then make a snapper snapshot, keep the kernel, write the
   rollback entry (see The way back), run one `pacman -Syu`, point `/etc/pacman.conf`
   at the new release and run `/usr/lib/crownos/post-update` if the release
   has one. When an apply fails after the snapshot, or the daemon stops during
   it, the next apply uses the same snapshot and continues after the last
   completed step. It does not make a second snapshot.
4. **Restart**: `systemctl reboot`, `systemctl soft-reboot` or a session
   restart. The restart is the largest of three: the `restart` of the release
   manifest, the `needed_restart` of the preview, and what the daemon finds after
   the install. Before the pacman upgrade, the daemon records the versions of the
   packages that the restart rules watch (`watched_versions`). After the upgrade,
   a changed or new watched package raises the restart. A reboot is also needed
   when `/usr/lib/modules/<running kernel release>` is gone. The restart never
   gets smaller. When the version query fails after the install, the daemon writes
   a warning and keeps the restart it has. A record from an older daemon has no
   `watched_versions` and is not compared.

   | Restart | Packages |
   |---|---|
   | Reboot | `linux`, `linux-lts`, `linux-zen`, `linux-aarch64`, `linux-aurora`, `linux-cachyos*` (not `-headers`, `-dbg`, `-docs`), `nvidia*`, `*-nvidia*` |
   | Soft reboot | `glibc`, `systemd`, `systemd-libs`, `dbus`, `dbus-broker`, `dbus-broker-units`, `crownos-update` |
   | None | all other packages: they add no restart, and the `restart` of the release manifest applies |

   `linux-firmware*` never needs a restart. The `linux-cachyos*` rule stays for
   systems that move from the CachyOS kernel of CrownOS 0.5.0 to `linux`.

The daemon checks 15 minutes after it starts and then every 24 hours. When a
scheduled check fails, for example because the computer is offline, the
daemon only writes the error to the log. When a user starts the check, the
daemon shows the failure. A scheduled check also downloads again when the next
release is already complete, because pacman then fetches only what changed in
the repository. When this download fails, the daemon only writes the error to
the log: the release stays complete and keeps its `needed_restart`. A successful
download runs the preview again.

On SIGTERM the daemon stops the socket, lets the running verb finish and then
exits with status 0. A running apply goes to its end: the upgrade, the channel
switch, the post-update script and the applied marker. The `TimeoutStopSec` of
the unit limits the wait. Verbs that are still in the queue do not run.

### The way back

The daemon calls `/usr/bin/crownos-esp-kernel` of the platform package.

- **rEFInd**: `keep` copies the kernel pair. The daemon writes the hidden entry
  in the rEFInd files.
- **systemd-boot**: the kernel is one unified kernel image,
  `/efi/EFI/Linux/crownos.efi`, that holds the kernel arguments and the device
  trees. The helper writes all files on the EFI partition:
  1. `keep` copies the image to `crownos-rollback.efi`.
  2. `rollback-entry <N>` writes
     `crownos-rollback.efi.extra.d/recover.addon.efi`, which adds
     `crownos.recover=<N>` to the arguments of the copy.
  3. The pacman hook runs `install`, which builds the new `crownos.efi`.
- pacman exits with status 0 when a hook fails. So on systemd-boot the daemon
  compares `crownos.efi` with `crownos-rollback.efi` after the upgrade. When they
  are equal, it runs `install` itself. When `install` fails, the `install` step
  fails and the rollback stays.
- When `keep` or `rollback-entry` fails, the daemon runs
  `remove-rollback-entry`, deletes the snapshot and does not start pacman.
- The daemon refuses an ARM update before the snapshot when `crownos.efi` is
  missing or Secure Boot is on. The addon has no signature, and with Secure Boot
  the firmware does not accept it.
- After a rollback boot, `crownos-recover-finish.service` runs `restore`. The
  daemon does not run it, because later in the session it could replace a
  newer kernel image.

### The post-update script

- The script runs as root after the pacman upgrade, with
  `CROWNOS_FROM_VERSION` and `CROWNOS_TO_VERSION` set.
- Make the script safe to run again. If the daemon stops during the
  script, or the script fails, the next apply runs it again.
- Every local user can read the output of the script, because the log tail
  is part of the state. Do not write secrets to the output.

## The state files

The daemon keeps its state in `/var/lib/crownos/update/`:

| File | Content |
|---|---|
| `state.toml` | The last check time, the next release with its `needed_restart`, and the last failure. |
| `next-manifest.toml` | The signed manifest of the next release, as downloaded. |
| `next-notes.md` | The release notes of the next release. |
| `db/` | The private pacman database path of the download. |
| `in-progress.toml` | Written before the pacman upgrade and after each later step: the two releases, the largest restart so far, the rollback snapshot, the `watched_versions` and the last completed step. The daemon removes it when the update is complete. While it is there, only `apply` is allowed. |
| `recovery.toml` | `released_recovery`: the snapshot number of the rollback that the user released. |
| `applied.toml` | Written after a successful update. It stays until the restart. |

An example `state.toml` after a failed post-update script:

```toml
last_check = 1795158726

[next]
version = "0.4.1"
restart = "soft-reboot"
new_packages = ["crowndock"]
download = "complete"

[next.needed_restart]
kind = "reboot"
packages = ["linux"]

[failure]
message = "post-update failed with exit status: 1"

[failure.step]
apply = "post-update"

[failure.rollback]
snapshot = 7
from = "0.4.0"
```

An example `in-progress.toml` after the pacman upgrade:

```toml
from = "0.4.0"
to = "0.4.1"
restart = "soft-reboot"
new_packages = ["crowndock"]
completed = "install"

[rollback]
snapshot = 7
from = "0.4.0"

[watched_versions]
glibc = "2.40-1"
nvidia-utils = "570.1-2"
```

An example `applied.toml`:

```toml
version = "0.4.1"
from = "0.4.0"
restart = "soft-reboot"
boot_id = "boot-1"
soft_reboots = 0
```

## Run the daemon against a fixture

You do not need root. Make a directory that has the files the daemon reads,
and a directory of fake tools:

- `ROOT/etc/os-release` with `VERSION_ID=0.4.0`.
- `ROOT/etc/pacman.conf` with a `[crownos]` section and
  `Server = https://repo.crownos.org/v0.4.0/$arch`.
- `ROOT/etc/passwd` and `ROOT/etc/group` that put your user in `wheel`.
- `ROOT/proc/sys/kernel/arch` with `x86_64`. For another platform, also
  `ROOT/usr/lib/crownos/platform`. An ARM fixture needs `aarch64` and
  `ROOT/efi/EFI/Linux/crownos.efi`.
- `ROOT/etc/kernel/cmdline`, `ROOT/efi/EFI/refind/` and
  `ROOT/usr/share/pacman/keyrings/crownos-trusted`.
- `TOOLS/pacman`, `TOOLS/snapper`, `TOOLS/gpg`, `TOOLS/systemctl` and
  `TOOLS/crownos-esp-kernel`.
- A repository with `stable/manifest.toml`, `v0.4.1/manifest.toml`, the
  notes and a `.sig` file for each.

Then start the daemon:

```sh
CROWNOS_UPDATE_ROOT=$ROOT \
CROWNOS_UPDATE_TOOLS=$TOOLS \
CROWNOS_REPOSITORY_URL=file://$REPOSITORY \
RUST_LOG=debug \
cargo run -p crownos-updated
```

Set `CROWNOS_UPDATE_FIRST_CHECK_SECONDS` to move the first scheduled check,
which is 15 minutes after the start by default. The fake `pacman` must also
answer `-Q` (a name and a version on each line), `-Sup` (package names) and
`-Syuw`. The file `ROOT/proc/sys/kernel/osrelease` and the directory
`ROOT/usr/lib/modules/<release>` stand for the running kernel.

The socket is then `$ROOT/run/crownos/crownos-updated.sock`.
`UpdateClient::connect()` uses the same `CROWNOS_UPDATE_ROOT`, so start
Settings with it to use the fixture daemon. `crownos-updated/tests/support/`
builds a complete fixture; read it for an example.

## Test

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`crownos-updated/tests/esp_kernel_contract.rs` runs the real
`crownos-esp-kernel` for systemd-boot from `../crownos-iso`. It passes without
a check when that repository is not there.

## License

MIT or Apache-2.0.
