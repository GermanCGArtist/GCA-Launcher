use std::{fs, path::Path};

use anyhow::{Context, Result, bail, ensure};
use reqwest::blocking::Client;

use crate::releases::{self, App, Release};

fn version(tag: &str) -> Option<(u64, u64, u64)> {
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
    let result = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    parts.next().is_none().then_some(result)
}

fn archive_name() -> String {
    format!(
        "GCA-Launcher-{}-{}.zip",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

pub fn check(client: &Client) -> Result<Option<Release>> {
    let app = App::parse("GermanCGArtist/GCA-Launcher")?;
    let release = releases::latest(client, &app)?.context("No launcher release found on GitHub")?;
    let latest =
        version(&release.tag_name).context("The launcher release has an invalid version")?;
    let current = version(env!("CARGO_PKG_VERSION")).expect("stable launcher package version");
    if latest <= current {
        return Ok(None);
    }
    ensure!(
        release.choices().any(|asset| asset.name == archive_name()),
        "The latest launcher release has no package for this platform"
    );
    Ok(Some(release))
}

pub fn install(client: &Client, release: &Release, progress: impl Fn(f32)) -> Result<()> {
    ensure!(
        !cfg!(debug_assertions),
        "Install the packaged launcher from GitHub to use in-app updates"
    );
    let executable = std::env::current_exe().context("Could not locate the running launcher")?;
    install_at(client, release, progress, &executable)
}

fn install_at(
    client: &Client,
    release: &Release,
    progress: impl Fn(f32),
    executable: &Path,
) -> Result<()> {
    let asset = release
        .choices()
        .find(|asset| asset.name == archive_name())
        .context("The launcher update archive is missing")?;

    let (installed, packaged) = if cfg!(target_os = "macos") {
        let bundle = executable
            .ancestors()
            .find(|path| path.extension().is_some_and(|ext| ext == "app"))
            .context("Open the launcher from its extracted macOS app bundle to update it")?;
        (bundle, "GCA Launcher.app")
    } else if cfg!(target_os = "windows") {
        (executable, "gca-launcher.exe")
    } else {
        (executable, "gca-launcher")
    };

    let parent = installed
        .parent()
        .context("Missing launcher install directory")?;
    let work = tempfile::Builder::new()
        .prefix(".gca-update-")
        .tempdir_in(parent)
        .context("The launcher directory must be writable. Move the app to a writable folder.")?;
    let incoming = work.path().join("incoming");
    fs::create_dir(&incoming)?;
    releases::download_and_unpack(client, release, asset, &incoming, true, progress)?;
    let next = incoming.join(packaged);
    if cfg!(target_os = "macos") {
        ensure!(
            next.join("Contents/MacOS/gca-launcher").is_file(),
            "Invalid macOS launcher bundle"
        );
        let status = std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&next)
            .status()?;
        ensure!(
            status.success(),
            "The downloaded launcher failed code signature verification"
        );
    } else {
        ensure!(next.is_file(), "The archive does not contain the launcher");
    }

    let previous = work.path().join("previous");
    if let Err(error) = replace(installed, &next, &previous) {
        if previous.exists() {
            let kept = work.keep();
            bail!(
                "{error:#}. The previous launcher is in {}",
                kept.join("previous").display()
            );
        }
        return Err(error);
    }
    Ok(())
}

fn replace(installed: &Path, next: &Path, previous: &Path) -> Result<()> {
    fs::rename(installed, previous).context("Could not move the existing launcher")?;
    if let Err(error) = fs::rename(next, installed) {
        fs::rename(previous, installed).context("Could not restore the previous launcher")?;
        return Err(error).context("Could not install the new launcher");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_release_components_numerically() {
        assert!(version("v0.10.0") > version("0.9.9"));
        assert_eq!(version("v0.10.0-beta.1"), None);
    }

    #[test]
    #[ignore = "downloads the public GitHub launcher release"]
    fn installs_the_official_release_into_a_temporary_installation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let installed = if cfg!(target_os = "macos") {
            root.path()
                .join("GCA Launcher.app/Contents/MacOS/gca-launcher")
        } else if cfg!(target_os = "windows") {
            root.path().join("gca-launcher.exe")
        } else {
            root.path().join("gca-launcher")
        };
        fs::create_dir_all(installed.parent().unwrap())?;
        fs::write(&installed, b"old version")?;
        let client = releases::client()?;
        let app = App::parse("GermanCGArtist/GCA-Launcher")?;
        let release = releases::latest(&client, &app)?.context("No launcher release")?;
        install_at(&client, &release, |_| {}, &installed)?;
        assert!(fs::metadata(installed)?.len() > 1024);
        Ok(())
    }

    #[test]
    fn restores_launcher_after_failed_swap() -> Result<()> {
        let root = tempfile::tempdir()?;
        let installed = root.path().join("launcher");
        let next = root.path().join("next");
        let previous = root.path().join("previous");
        fs::write(&installed, b"old version")?;
        assert!(replace(&installed, &next, &previous).is_err());
        assert_eq!(fs::read(&installed)?, b"old version");
        assert!(!previous.exists());
        fs::write(&next, b"new version")?;
        replace(&installed, &next, &previous)?;
        assert_eq!(fs::read(&installed)?, b"new version");
        assert_eq!(fs::read(previous)?, b"old version");
        Ok(())
    }
}
