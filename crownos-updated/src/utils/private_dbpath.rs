use crate::utils::pacman_lock::LOCK_FILE_NAME;
use std::{
    fs::{self, DirBuilder, Permissions},
    io,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::Path,
};

const DIRECTORY_MODE: u32 = 0o755;
const LOCAL_DATABASE: &str = "local";

/// Makes `private` a pacman database path that shares the installed-package
/// records of `system` and keeps its own sync databases and lock. A download
/// that uses it never takes the system lock and never changes the system
/// database. The link target is absolute, so it reaches `system` from the
/// directory of the link also when `system` is relative. The directories are 0755 because pacman downloads as an
/// unprivileged user that must be able to enter them.
pub fn prepare_private_dbpath(system: &Path, private: &Path) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(DIRECTORY_MODE)
        .create(private)?;
    fs::set_permissions(private, Permissions::from_mode(DIRECTORY_MODE))?;
    link_local_database(
        &std::path::absolute(system.join(LOCAL_DATABASE))?,
        &private.join(LOCAL_DATABASE),
    )?;
    remove_stale_lock(&private.join(LOCK_FILE_NAME))
}

fn link_local_database(target: &Path, link: &Path) -> io::Result<()> {
    match fs::symlink_metadata(link) {
        Ok(metadata) if metadata.is_symlink() && fs::read_link(link)? == target => return Ok(()),
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(link)?,
        Ok(_) => fs::remove_file(link)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    std::os::unix::fs::symlink(target, link)
}

/// Only one daemon task runs a private pacman, so a lock that exists when
/// one starts is left over from a run that was killed.
fn remove_stale_lock(lock: &Path) -> io::Result<()> {
    match fs::remove_file(lock) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(path: &Path) -> io::Result<u32> {
        Ok(fs::metadata(path)?.permissions().mode() & 0o777)
    }

    #[test]
    fn a_relative_system_path_links_to_the_system_database() -> io::Result<()> {
        let working_directory = std::env::current_dir()?;
        let root = tempfile::tempdir_in(&working_directory)?;
        let relative_root = root
            .path()
            .strip_prefix(&working_directory)
            .map_err(io::Error::other)?;
        let system = relative_root.join("var/lib/pacman");
        let private = relative_root.join("var/lib/crownos/update/db");
        fs::create_dir_all(system.join("local"))?;
        fs::write(system.join("local/ALPM_DB_VERSION"), "9")?;
        prepare_private_dbpath(&system, &private)?;
        assert_eq!(
            fs::read_to_string(private.join("local/ALPM_DB_VERSION"))?,
            "9"
        );
        Ok(())
    }

    #[test]
    fn creates_the_directory_and_links_the_local_database() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let system = root.path().join("var/lib/pacman");
        let private = root.path().join("var/lib/crownos/update/db");
        fs::create_dir_all(system.join("local"))?;
        fs::write(system.join("local/ALPM_DB_VERSION"), "9")?;
        prepare_private_dbpath(&system, &private)?;
        assert_eq!(mode(&private)?, DIRECTORY_MODE);
        assert_eq!(fs::read_link(private.join("local"))?, system.join("local"));
        assert_eq!(
            fs::read_to_string(private.join("local/ALPM_DB_VERSION"))?,
            "9"
        );
        Ok(())
    }

    #[test]
    fn repairs_a_wrong_link_without_touching_the_system_database() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let system = root.path().join("system");
        let private = root.path().join("private");
        fs::create_dir_all(system.join("local"))?;
        fs::create_dir_all(&private)?;
        std::os::unix::fs::symlink(root.path().join("elsewhere"), private.join("local"))?;
        prepare_private_dbpath(&system, &private)?;
        assert_eq!(fs::read_link(private.join("local"))?, system.join("local"));
        assert!(system.join("local").is_dir());

        fs::remove_file(private.join("local"))?;
        fs::create_dir_all(private.join("local/package-1"))?;
        prepare_private_dbpath(&system, &private)?;
        assert_eq!(fs::read_link(private.join("local"))?, system.join("local"));
        Ok(())
    }

    #[test]
    fn a_second_run_changes_nothing_and_removes_a_stale_lock() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let system = root.path().join("system");
        let private = root.path().join("private");
        fs::create_dir_all(system.join("local"))?;
        prepare_private_dbpath(&system, &private)?;
        fs::create_dir_all(private.join("sync"))?;
        fs::write(private.join("db.lck"), "")?;
        fs::set_permissions(&private, Permissions::from_mode(0o700))?;
        prepare_private_dbpath(&system, &private)?;
        prepare_private_dbpath(&system, &private)?;
        assert!(!private.join("db.lck").exists());
        assert!(private.join("sync").is_dir());
        assert_eq!(mode(&private)?, DIRECTORY_MODE);
        assert_eq!(fs::read_link(private.join("local"))?, system.join("local"));
        Ok(())
    }
}
