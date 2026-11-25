//! Tells whether the running root is a copy that a rollback made.

use update_proto::SnapperNumber;

use crate::paths::Paths;

const RECOVERED_FROM_USERDATA: &str = "crownos-recovered-from";
const RECOVERED_DESCRIPTION_PREFIX: &str = "Recovered from snapshot ";
const SNAPSHOTS_ROOT_PREFIX: &str = "/@snapshots/";
const SNAPSHOT_SUBVOLUME: &str = "snapshot";

/// The running root is snapshot `copy`, which the rollback made from snapshot
/// `recovered`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecoveredRoot {
    pub copy: SnapperNumber,
    pub recovered: SnapperNumber,
}

pub async fn recovered_root(paths: &Paths) -> Option<RecoveredRoot> {
    let mountinfo = tokio::fs::read_to_string(&paths.mountinfo).await.ok()?;
    let copy = root_snapshot_number(&mountinfo)?;
    let info_file = paths
        .snapshots_directory
        .join(copy.to_string())
        .join("info.xml");
    let info = tokio::fs::read_to_string(&info_file).await.ok()?;
    recovered_snapshot_number(&info).map(|recovered| RecoveredRoot { copy, recovered })
}

/// The snapshot number in the root of the mount on `/`, when that root is
/// `/@snapshots/<number>/snapshot`.
fn root_snapshot_number(mountinfo: &str) -> Option<SnapperNumber> {
    let root_subvolume = mountinfo
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().skip(3);
            Some((fields.next()?, fields.next()?))
        })
        .rfind(|(_, mount_point)| *mount_point == "/")?
        .0;
    let (number, subvolume) = root_subvolume
        .strip_prefix(SNAPSHOTS_ROOT_PREFIX)?
        .split_once('/')?;
    (subvolume == SNAPSHOT_SUBVOLUME)
        .then(|| number.parse().ok().map(SnapperNumber))
        .flatten()
}

/// The snapshot a copy was recovered from, by the userdata of the hook or by
/// the description that older hooks wrote.
fn recovered_snapshot_number(info: &str) -> Option<SnapperNumber> {
    let from_userdata = info.split("<userdata>").skip(1).find_map(|entry| {
        (element_text(entry, "key")? == RECOVERED_FROM_USERDATA)
            .then(|| element_text(entry, "value"))
            .flatten()
    });
    let from_description =
        || element_text(info, "description")?.strip_prefix(RECOVERED_DESCRIPTION_PREFIX);
    from_userdata
        .or_else(from_description)?
        .trim()
        .parse()
        .ok()
        .map(SnapperNumber)
}

fn element_text<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let (_, after_open) = xml.split_once(&format!("<{name}>"))?;
    after_open
        .split_once(&format!("</{name}>"))
        .map(|(text, _)| text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTINFO: &str = "\
24 1 0:22 /@snapshots/9/snapshot / rw,relatime shared:1 - btrfs /dev/nvme0n1p2 rw,subvolid=300,subvol=/@snapshots/9/snapshot
25 24 0:5 / /dev rw - devtmpfs dev rw
30 24 0:22 /@home /home rw - btrfs /dev/nvme0n1p2 rw,subvol=/@home
";

    #[test]
    fn reads_the_snapshot_number_from_the_root_mount() {
        assert_eq!(root_snapshot_number(MOUNTINFO), Some(SnapperNumber(9)));
    }

    #[test]
    fn other_roots_are_not_a_copy() {
        for root in [
            "/@",
            "/@snapshots/9",
            "/@snapshots/9/other",
            "/@snapshots/x/snapshot",
            "/",
        ] {
            let mountinfo = format!("24 1 0:22 {root} / rw - btrfs /dev/sda rw\n");
            assert_eq!(root_snapshot_number(&mountinfo), None, "{root}");
        }
        assert_eq!(root_snapshot_number(""), None);
    }

    #[test]
    fn the_last_mount_on_the_root_wins() {
        let mountinfo =
            "1 0 0:1 /@ / rw - btrfs a rw\n2 1 0:2 /@snapshots/4/snapshot / rw - btrfs a rw\n";
        assert_eq!(root_snapshot_number(mountinfo), Some(SnapperNumber(4)));
    }

    #[test]
    fn reads_the_userdata_of_the_hook() {
        let info = "<snapshot><num>9</num><description>CrownOS</description>\
            <userdata><key>other</key><value>1</value></userdata>\
            <userdata><key>crownos-recovered-from</key><value>7</value></userdata></snapshot>";
        assert_eq!(recovered_snapshot_number(info), Some(SnapperNumber(7)));
    }

    #[test]
    fn reads_the_description_of_an_older_hook() {
        let info = "<snapshot><description>Recovered from snapshot 7</description></snapshot>";
        assert_eq!(recovered_snapshot_number(info), Some(SnapperNumber(7)));
    }

    #[test]
    fn an_ordinary_snapshot_was_not_recovered() {
        let info = "<snapshot><description>timeline</description>\
            <userdata><key>important</key><value>yes</value></userdata></snapshot>";
        assert_eq!(recovered_snapshot_number(info), None);
        assert_eq!(recovered_snapshot_number("<snapshot/>"), None);
    }
}
