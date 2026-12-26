//! Fetch and verify packages from PCBcraft's stable GitHub releases.

use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    sync::Arc,
    time::Duration,
};
use tempfile::NamedTempFile;
use ureq::http::{Response, StatusCode, Uri};

const API: &str = "https://api.github.com/repos/tangency-labs/pcbcraft/releases/latest";
const WEB: &str = "https://github.com/tangency-labs/pcbcraft/releases";
const SUMS: &str = "SHA256SUMS.txt";
const MAX_METADATA: u64 = 512 * 1024;
const MAX_PACKAGE: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Clone, Debug, Deserialize)]
struct Asset {
    name: String,
    size: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Package {
    AppImage,
    Deb,
    Rpm,
    Tar,
    Msi,
    Zip,
    Dmg,
}

impl Package {
    /// Package types that PCBcraft publishes for this operating system and architecture.
    pub(super) const fn for_host() -> &'static [Self] {
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            &[Self::AppImage, Self::Deb, Self::Rpm, Self::Tar]
        } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            &[Self::Msi, Self::Zip]
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            &[Self::Dmg]
        } else {
            &[]
        }
    }

    /// Display name of the package format.
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::AppImage => "AppImage",
            Self::Deb => "DEB",
            Self::Rpm => "RPM",
            Self::Tar => "Tarball",
            Self::Msi => "Installer",
            Self::Zip => "ZIP",
            Self::Dmg => "Disk image",
        }
    }

    /// Stable target component for the corresponding download button.
    pub(super) const fn handle(self) -> &'static str {
        match self {
            Self::AppImage => "appimage",
            Self::Deb => "deb",
            Self::Rpm => "rpm",
            Self::Tar => "tarball",
            Self::Msi => "msi",
            Self::Zip => "zip",
            Self::Dmg => "dmg",
        }
    }

    /// The exact versioned filename used by the stable packaging job.
    fn name(self, version: &str) -> String {
        let suffix = match self {
            Self::AppImage => "linux-x86_64.AppImage",
            Self::Deb => "linux-x86_64.deb",
            Self::Rpm => "linux-x86_64.rpm",
            Self::Tar => "linux-x86_64.tar.gz",
            Self::Msi => "windows-x64.msi",
            Self::Zip => "windows-x64.zip",
            Self::Dmg => "macos-aarch64.dmg",
        };
        format!("pcbcraft-{version}-{suffix}")
    }
}

impl Release {
    /// The version portion of a validated stable release tag.
    pub(super) fn version(&self) -> &str {
        self.tag_name.trim_start_matches('v')
    }

    /// The release notes on the canonical project page.
    pub(super) fn notes_url(&self) -> String {
        format!("{WEB}/tag/{}", self.tag_name)
    }

    /// Offer a package only when the release lists an unambiguous package and manifest.
    pub(super) fn package_name(&self, package: Package) -> Option<String> {
        let name = package.name(self.version());
        self.asset_size(SUMS, MAX_METADATA)?;
        self.asset_size(&name, MAX_PACKAGE).map(|_| name)
    }

    /// Look up exactly one named asset whose stated size fits the relevant bound.
    fn asset_size(&self, name: &str, max: u64) -> Option<u64> {
        let mut matches = self.assets.iter().filter(|asset| asset.name == name);
        let size = matches.next()?.size;
        (matches.next().is_none() && (1..=max).contains(&size)).then_some(size)
    }

    /// Compare canonical stable tags numerically and reject unexpected release metadata.
    fn newer_than(&self, current: &Version) -> Result<bool, String> {
        let version = Version::parse(self.version()).map_err(|_| "The stable release has an invalid version.".to_owned())?;
        if self.draft || self.prerelease || !version.pre.is_empty() || !version.build.is_empty() || self.tag_name != format!("v{version}") {
            return Err("GitHub returned an unexpected stable release tag.".to_owned());
        }
        Ok(version.cmp_precedence(current).is_gt())
    }

    /// Stream the exact named asset into staging and verify it against the release manifest.
    pub(super) fn download(&self, name: &str, staged: &mut NamedTempFile) -> Result<(), String> {
        let size = self.asset_size(name, MAX_PACKAGE).ok_or("The package is unavailable.")?;
        let endpoint = format!("{WEB}/download/{}", self.tag_name);
        let agent = agent(600);
        let mut sums = download_response(&agent, &format!("{endpoint}/{SUMS}"))?;
        let sums = sums.body_mut().with_config().limit(MAX_METADATA).read_to_string().map_err(|error| error.to_string())?;
        let digest = expected_digest(&sums, name)?;
        let mut response = download_response(&agent, &format!("{endpoint}/{name}"))?;
        let reader = response.body_mut().with_config().limit(size + 1).reader();
        copy_verified(reader, &mut *staged, size, &digest)?;
        staged.as_file().sync_all().map_err(|error| error.to_string())
    }
}

#[derive(Debug)]
pub(super) enum Check {
    NoStable,
    Current,
    Available(Release),
}

/// Lookup the latest stable release without treating a missing release as a transport failure.
pub(super) fn check() -> Result<Check, String> {
    let current = Version::parse(crate::VERSION).map_err(|error| error.to_string())?;
    let mut response = get(&agent(20), API)?;
    match response.status() {
        StatusCode::NOT_FOUND => Ok(Check::NoStable),
        StatusCode::OK => {
            let reader = response.body_mut().with_config().limit(MAX_METADATA).reader();
            let release: Release = serde_json::from_reader(reader).map_err(|error| format!("Could not read release information: {error}"))?;
            if release.newer_than(&current)? { Ok(Check::Available(release)) } else { Ok(Check::Current) }
        }
        status => Err(format!("GitHub returned HTTP {}.", status.as_u16())),
    }
}

/// Use the host trust store and fixed request deadlines. The caller validates any redirect.
fn agent(seconds: u64) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(seconds)))
        .user_agent("PCBcraft-update-check")
        .max_redirects(0)
        .build()
        .into()
}

/// Fetch a fixed project URL or validated asset URL without exposing redirect credentials.
fn get(agent: &ureq::Agent, url: &str) -> Result<Response<ureq::Body>, String> {
    // A failed signed CDN request can include its temporary URL in the library's diagnostic.
    // Keep that URL out of the user-visible error.
    agent.get(url).call().map_err(|_| "Could not connect to GitHub or read its response.".to_owned())
}

/// Follow only the release CDN redirect and require a complete successful HTTP response.
fn download_response(agent: &ureq::Agent, url: &str) -> Result<Response<ureq::Body>, String> {
    let mut response = get(agent, url)?;
    // GitHub sends versioned release downloads to its signed asset CDN. Follow at most one
    // such redirect and only to the known HTTPS hosts.
    if matches!(response.status(), StatusCode::FOUND | StatusCode::TEMPORARY_REDIRECT | StatusCode::SEE_OTHER) {
        let location = response.headers().get("location").and_then(|header| header.to_str().ok()).ok_or("GitHub sent a redirect without a URL.")?;
        let uri: Uri = location.parse().map_err(|_| "GitHub sent an invalid download URL.")?;
        if !trusted_cdn(&uri) {
            return Err("GitHub redirected the download to an unexpected host.".to_owned());
        }
        response = get(agent, location)?;
    }
    if response.status() == StatusCode::OK { Ok(response) } else { Err(format!("Package download returned HTTP {}.", response.status().as_u16())) }
}

/// Check the exact authority and HTTPS scheme, excluding alternate ports and lookalikes.
fn trusted_cdn(uri: &Uri) -> bool {
    uri.scheme_str() == Some("https")
        && matches!(
            uri.authority().map(|authority| authority.as_str()),
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
        )
}

/// Read a single checksum entry for the exact archive basename.
fn expected_digest(sums: &str, name: &str) -> Result<String, String> {
    let mut matches = sums.lines().filter_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        (file.trim_start().trim_start_matches('*') == name).then_some(hash)
    });
    let digest = matches.next().ok_or_else(|| format!("{SUMS} does not list {name}."))?;
    if matches.next().is_some() || digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("{SUMS} contains an invalid or ambiguous checksum for {name}."));
    }
    Ok(digest.to_ascii_lowercase())
}

/// Bound writes by the asset size and verify both the byte count and SHA-256.
fn copy_verified(reader: impl Read, mut output: impl Write, size: u64, digest: &str) -> Result<(), String> {
    let mut hash = Sha256::new();
    let mut bytes = vec![0; 64 * 1024];
    let mut read = 0u64;
    let mut reader = reader.take(size + 1);
    loop {
        let n = match reader.read(&mut bytes) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(format!("Download was interrupted: {error}")),
        };
        read += n as u64;
        if read > size {
            return Err("The package is larger than the published size.".to_owned());
        }
        let chunk = &bytes[..n];
        output.write_all(chunk).map_err(|error| format!("Could not write the package: {error}"))?;
        hash.update(chunk);
    }
    if read != size || format!("{:x}", hash.finalize()) != digest {
        return Err("The download does not match the release checksum or size.".to_owned());
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn test_release() -> Release {
    Release { tag_name: "v9.0.0".to_owned(), draft: false, prerelease: false, assets: Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, prerelease: bool) -> Release {
        let mut release: Release = serde_json::from_str(r#"{"tag_name":"unused","draft":false,"prerelease":false,"assets":[]}"#).unwrap();
        release.tag_name = tag.to_owned();
        release.prerelease = prerelease;
        release
    }

    #[test]
    fn release_selection_compares_stable_versions_and_rejects_non_release_tags() {
        let current = Version::parse("0.2.0").unwrap();
        assert!(release("v0.10.0", false).newer_than(&current).unwrap());
        assert!(!release("v0.2.0", false).newer_than(&current).unwrap());
        assert!(!release("v0.1.9", false).newer_than(&current).unwrap());
        assert!(release("v0.2.0", false).newer_than(&Version::parse("0.2.0-rc.2").unwrap()).unwrap());
        for tag in ["nightly", "0.3.0", "vv0.3.0", "v0.3.0-rc.4", "v0.3.0+revision", "v0.3.0/"] {
            assert!(release(tag, false).newer_than(&current).is_err(), "{tag}");
        }
        assert!(release("v0.3.0", true).newer_than(&current).is_err());
    }

    #[test]
    fn download_checks_exact_name_size_and_digest() {
        let bytes = b"package";
        let hash = format!("{:X}", Sha256::digest(bytes));
        let name = "pcbcraft-0.3.0-linux-x86_64.AppImage";
        let line = format!("{hash} *{name}");
        let expected = expected_digest(&line, name).unwrap();
        assert!(expected_digest(&line, "elsewhere.AppImage").is_err());
        assert!(expected_digest(&format!("{line}\n{line}"), name).is_err());
        let mut output = Vec::new();
        copy_verified(bytes.as_slice(), &mut output, 7, &expected).unwrap();
        assert_eq!(&output, bytes);
        for (bytes, size) in [(bytes.as_slice(), 6), (bytes.as_slice(), 8), (b"corrupt".as_slice(), 7)] {
            assert!(copy_verified(bytes, Vec::new(), size, &expected).is_err());
        }
    }

    #[test]
    fn redirects_allow_only_github_asset_cdn_over_https() {
        for url in [
            "http://release-assets.githubusercontent.com/",
            "https://release-assets.githubusercontent.com.example.test/",
            "https://release-assets.githubusercontent.com:444/",
            "/relative",
        ] {
            assert!(!trusted_cdn(&url.parse().unwrap()), "{url}");
        }
        assert!(trusted_cdn(&"https://release-assets.githubusercontent.com/assets/file?signed=1".parse().unwrap()));
    }
}
