//! Signs a manifest with a throwaway key and checks it with the real gpg.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use update_manifest::{
    Channel, Keyring, ManifestError, Platform, PublishedFileError, RepositoryLayout, VerifyError,
    fetch_verified,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MANIFEST: &str = "version = \"0.4.1\"\nbuild_id = \"x\"\nchannel = \"stable\"\n\
    releases = [\"0.4.0\", \"0.4.1\"]\npackages = [\"crownbar\"]\n";

fn gpg_available() -> bool {
    Command::new("gpg")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

fn gpg(homedir: &Path, arguments: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let output = Command::new("gpg")
        .args(["--batch", "--no-tty", "--homedir"])
        .arg(homedir)
        .args(arguments)
        .output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

struct SigningKey {
    homedir: PathBuf,
    fingerprint: String,
}

impl SigningKey {
    fn generate(homedir: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        fs::create_dir_all(homedir)?;
        fs::set_permissions(homedir, fs::Permissions::from_mode(0o700))?;
        gpg(
            homedir,
            &[
                "--passphrase",
                "",
                "--quick-generate-key",
                "CrownOS Test <test@crownos.org>",
                "ed25519",
                "sign",
                "never",
            ],
        )?;
        let listing = gpg(homedir, &["--with-colons", "--list-keys"])?;
        let fingerprint = listing
            .lines()
            .find_map(|line| line.strip_prefix("fpr:::::::::"))
            .and_then(|rest| rest.strip_suffix(':'))
            .ok_or("no fingerprint listed")?
            .to_owned();
        Ok(Self {
            homedir: homedir.to_owned(),
            fingerprint,
        })
    }

    fn sign(&self, file: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let signature = format!("{}.sig", file.display());
        let file = file.to_string_lossy();
        gpg(
            &self.homedir,
            &["--yes", "--detach-sign", "--output", &signature, &file],
        )?;
        Ok(())
    }
}

impl Drop for SigningKey {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .arg("--homedir")
            .arg(&self.homedir)
            .args(["--kill", "all"])
            .output();
    }
}

fn keyring(root: &Path, key: &SigningKey, trusted: &str) -> Result<Keyring, std::io::Error> {
    fs::write(root.join("trusted"), format!("{trusted}:4:\n"))?;
    Ok(Keyring {
        gpg: PathBuf::from("gpg"),
        homedir: key.homedir.clone(),
        trusted_keys: root.join("trusted"),
        revoked_keys: root.join("revoked"),
    })
}

#[test]
fn real_gpg_verifies_pins_and_rejects_tampering() -> TestResult {
    if !gpg_available() {
        eprintln!("gpg is not installed; skipping");
        return Ok(());
    }
    let root = tempfile::Builder::new().prefix("cos").tempdir_in("/tmp")?;
    let key = SigningKey::generate(&root.path().join("gnupg"))?;
    let channel_directory = root.path().join("repo/stable");
    fs::create_dir_all(&channel_directory)?;
    let manifest_file = channel_directory.join("manifest.toml");
    fs::write(&manifest_file, MANIFEST)?;
    key.sign(&manifest_file)?;
    let repository = format!("file://{}", root.path().join("repo").display());

    let trusted = keyring(root.path(), &key, &key.fingerprint)?;
    let legacy_stable = RepositoryLayout::Legacy.channel(Channel::Stable);
    let verified = fetch_verified(&repository, legacy_stable, &trusted)?;
    assert_eq!(verified.bytes, MANIFEST.as_bytes());

    fs::write(&manifest_file, MANIFEST.replace("crownbar", "crowndock"))?;
    assert!(matches!(
        fetch_verified(&repository, legacy_stable, &trusted),
        Err(PublishedFileError::Verify {
            source: VerifyError::BadSignature,
            ..
        })
    ));

    fs::write(&manifest_file, MANIFEST)?;
    let unlisted = keyring(
        root.path(),
        &key,
        "FEEDFACEFEEDFACEFEEDFACEFEEDFACEFEEDFACE",
    )?;
    assert!(matches!(
        fetch_verified(&repository, legacy_stable, &unlisted),
        Err(PublishedFileError::Verify {
            source: VerifyError::Untrusted(_),
            ..
        })
    ));
    Ok(())
}

/// One key signs every platform, so a mirror can serve a genuine manifest at
/// the address of another platform.
#[test]
fn a_genuine_manifest_of_another_platform_is_refused() -> TestResult {
    if !gpg_available() {
        eprintln!("gpg is not installed; skipping");
        return Ok(());
    }
    let root = tempfile::Builder::new().prefix("cos").tempdir_in("/tmp")?;
    let key = SigningKey::generate(&root.path().join("gnupg"))?;
    let trusted = keyring(root.path(), &key, &key.fingerprint)?;
    let repository = format!("file://{}", root.path().join("repo").display());
    let publish = |path: &str, manifest: &str| -> TestResult {
        let directory = root.path().join("repo").join(path);
        fs::create_dir_all(&directory)?;
        let file = directory.join("manifest.toml");
        fs::write(&file, manifest)?;
        key.sign(&file)
    };
    let of_platform = |platform: Platform| {
        MANIFEST
            .replace(
                "releases",
                &format!(
                    "platform = \"{platform}\"\narchitecture = \"{}\"\nreleases",
                    platform.architecture()
                ),
            )
            .replace(
                "\"crownbar\"",
                &format!("\"crownbar\", \"crownos-platform-{platform}\""),
            )
    };
    for platform in Platform::ALL {
        publish(&format!("{platform}/stable"), &of_platform(platform))?;
        let path = RepositoryLayout::ByPlatform(platform).channel(Channel::Stable);
        let verified = fetch_verified(&repository, path, &trusted)?;
        assert_eq!(verified.manifest.platform, platform);
        let missing =
            of_platform(platform).replace(&format!(", \"crownos-platform-{platform}\""), "");
        publish(&format!("{platform}/stable"), &missing)?;
        assert!(matches!(
            fetch_verified(&repository, path, &trusted),
            Err(PublishedFileError::Manifest(ManifestError::MissingPlatformPackage(id))) if id == platform
        ));
    }
    publish("snapdragon/testing", &of_platform(Platform::Arm64))?;
    publish("arm64/testing", MANIFEST)?;
    publish("testing", &of_platform(Platform::MacIntel))?;
    for layout in [
        RepositoryLayout::ByPlatform(Platform::Snapdragon),
        RepositoryLayout::ByPlatform(Platform::Arm64),
        RepositoryLayout::Legacy,
    ] {
        assert!(
            matches!(
                fetch_verified(&repository, layout.channel(Channel::Testing), &trusted),
                Err(PublishedFileError::Manifest(
                    ManifestError::WrongPlatform { .. }
                ))
            ),
            "{layout:?}"
        );
    }
    Ok(())
}
