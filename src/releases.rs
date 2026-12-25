use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize)]
pub struct App {
    pub repo: String,
}

impl App {
    pub fn parse(input: &str) -> Result<Self> {
        let slug = input.trim();
        let slug = slug.strip_prefix("https://github.com/").unwrap_or(slug);
        let slug = slug.trim_end_matches('/');
        let slug = slug.strip_suffix(".git").unwrap_or(slug);
        let (owner, name) = slug
            .split_once('/')
            .context("Enter a GitHub owner/repository.")?;
        let valid = |part: &str| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        };
        ensure!(
            valid(owner) && valid(name),
            "Enter a GitHub owner/repository."
        );
        Ok(Self {
            repo: slug.to_owned(),
        })
    }

    pub fn name(&self) -> &str {
        match self.repo.to_ascii_lowercase().as_str() {
            "germancgartist/duerer" => "Dürer",
            "germancgartist/stage" => "Stage",
            "germancgartist/modsundbots" => "Mods und Bots",
            _ => self.repo.split_once('/').unwrap().1,
        }
    }

    pub fn url(&self) -> String {
        format!("https://github.com/{}", self.repo)
    }

    fn folder(&self, root: &Path) -> PathBuf {
        root.join("apps")
            .join(hex::encode(self.repo.to_ascii_lowercase()))
    }

    pub fn installed(&self, root: &Path) -> Result<Option<Installed>> {
        let path = self.folder(root).join("installed.json");
        let Some(mut installed) = read_json::<Installed>(&path)? else {
            return Ok(None);
        };
        // The metadata is written after extraction, so a newer executable was replaced by the app.
        let recorded = fs::metadata(&path)?.modified()?;
        let directory = self.folder(root).join(&installed.directory);
        installed.self_updated = installed
            .targets
            .iter()
            .filter_map(|target| modified(&directory.join(target)))
            .any(|time| time > recorded);
        Ok(Some(installed))
    }

    /// Reads the installation and records the new version if the app updated itself and can report it.
    pub fn refresh(&self, root: &Path) -> Result<Option<Installed>> {
        let Some(mut installed) = self.installed(root)? else {
            return Ok(None);
        };
        // Other apps open their window when they receive --version.
        if installed.self_updated
            && self.repo.eq_ignore_ascii_case("germancgartist/stage")
            && let Some(target) = installed.targets.first()
        {
            let folder = self.folder(root);
            let mut executable = folder.join(&installed.directory).join(target);
            if extension(target, "app") {
                executable.push("Contents/MacOS/stage");
            }
            if let Some(version) = reported_version(&executable) {
                installed.tag = format!("v{version}");
                installed.self_updated = false;
                write_json(&folder.join("installed.json"), &installed)?;
            }
        }
        Ok(Some(installed))
    }

    pub fn uninstall(&self, root: &Path) -> Result<()> {
        discard(root, &self.folder(root)).with_context(|| {
            format!(
                "Could not uninstall {}. Close it and try again",
                self.name()
            )
        })
    }
}

#[derive(Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}

impl Asset {
    pub fn label(&self) -> String {
        if self.name.to_ascii_lowercase().contains("optix") {
            format!("{} (NVIDIA OptiX)", self.name)
        } else {
            self.name.clone()
        }
    }

    fn supported(&self) -> bool {
        let name = self.name.to_ascii_lowercase();
        [".zip", ".tar.gz", ".tgz"]
            .iter()
            .any(|ext| name.ends_with(ext))
    }
}

#[derive(Clone, Deserialize)]
pub struct Release {
    pub tag_name: String,
    assets: Vec<Asset>,
}

impl Release {
    pub fn choices(&self) -> impl Iterator<Item = &Asset> {
        self.assets.iter().filter(|asset| asset.supported())
    }

    /// Keeps the installed variant, or picks the standard archive for this platform.
    pub fn suggested(&self, installed: Option<&Installed>) -> Option<String> {
        if let Some(installed) = installed
            && self.choices().any(|asset| asset.name == installed.asset)
        {
            return Some(installed.asset.clone());
        }
        let archs: &[&str] = match std::env::consts::ARCH {
            "aarch64" => &["aarch64", "arm64"],
            "x86_64" => &["x86_64", "x64", "amd64"],
            _ => return None,
        };
        let systems: &[&str] = match std::env::consts::OS {
            "macos" => &["macos", "darwin", "osx"],
            "linux" => &["linux"],
            "windows" => &["windows", "win64"],
            _ => return None,
        };
        let matching: Vec<&Asset> = self
            .choices()
            .filter(|asset| {
                let name = asset.name.to_ascii_lowercase();
                archs.iter().any(|arch| name.contains(arch))
                    && systems.iter().any(|os| name.contains(os))
            })
            .collect();
        if let [only] = matching[..] {
            return Some(only.name.clone());
        }
        // Variants add a suffix after the platform, such as "-optix-cuda".
        let mut standard = matching.into_iter().filter(|asset| {
            let name = asset.name.to_ascii_lowercase();
            let stem = [".zip", ".tar.gz", ".tgz"]
                .iter()
                .find_map(|ext| name.strip_suffix(ext))
                .unwrap_or(&name);
            archs.iter().chain(systems).any(|part| stem.ends_with(part))
        });
        let first = standard.next()?;
        standard.next().is_none().then(|| first.name.clone())
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Installed {
    pub tag: String,
    pub asset: String,
    directory: String,
    pub targets: Vec<PathBuf>,
    #[serde(skip)]
    pub self_updated: bool,
}

impl Installed {
    pub fn launch(&self, app: &App, root: &Path, target: &Path) -> Result<()> {
        let directory = app.folder(root).join(&self.directory);
        let executable = directory.join(target);
        if cfg!(target_os = "macos") && extension(target, "app") {
            Command::new("/usr/bin/open").arg(&executable).spawn()?;
        } else {
            Command::new(&executable)
                .current_dir(executable.parent().unwrap_or(&directory))
                .spawn()
                .with_context(|| format!("Could not launch {}", target.display()))?;
        }
        Ok(())
    }
}

fn modified(target: &Path) -> Option<SystemTime> {
    if target.is_dir() {
        return fs::read_dir(target.join("Contents/MacOS"))
            .ok()?
            .filter_map(|entry| entry.ok()?.metadata().ok()?.modified().ok())
            .max();
    }
    fs::metadata(target).ok()?.modified().ok()
}

fn reported_version(executable: &Path) -> Option<String> {
    let mut command = Command::new(executable);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().ok()?;
    let started = Instant::now();
    while child.try_wait().ok()?.is_none() {
        if started.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut text = String::new();
    child
        .stdout
        .take()?
        .take(4096)
        .read_to_string(&mut text)
        .ok()?;
    parse_version(&text)
}

fn parse_version(text: &str) -> Option<String> {
    let version = text.split_whitespace().nth(1)?;
    (version.starts_with(|c: char| c.is_ascii_digit()) && version.contains('.'))
        .then(|| version.to_owned())
}

/// Moves a directory out of use in one step before deleting it, so a failure leaves its files
/// intact. Refuses while an app inside is running on Windows, where deletion would stop halfway.
fn discard(root: &Path, directory: &Path) -> Result<()> {
    #[cfg(windows)]
    ensure_not_running(directory)?;
    let trash = root.join("trash");
    fs::create_dir_all(&trash)?;
    let slot = tempfile::Builder::new().tempdir_in(&trash)?;
    fs::rename(directory, slot.path().join("removed"))?;
    // Dropping the slot deletes it. purge_trash retries anything that remains.
    Ok(())
}

/// Windows denies write access to an executable while it runs.
#[cfg(windows)]
fn ensure_not_running(directory: &Path) -> Result<()> {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    let mut executables = Vec::new();
    find_targets(directory, directory, &mut executables)?;
    for executable in executables {
        if let Err(error) = File::options()
            .write(true)
            .open(directory.join(&executable))
        {
            ensure!(
                error.raw_os_error() != Some(ERROR_SHARING_VIOLATION),
                "{} is in use",
                executable.display()
            );
        }
    }
    Ok(())
}

pub fn purge_trash(root: &Path) {
    let _ = fs::remove_dir_all(root.join("trash"));
}

/// Removes release directories that an update or an interrupted download left behind.
/// Call it before any installation starts.
pub fn remove_stale_releases(root: &Path) {
    let Ok(folders) = fs::read_dir(root.join("apps")) else {
        return;
    };
    for folder in folders.flatten().map(|entry| entry.path()) {
        let Ok(installed) = read_json::<Installed>(&folder.join("installed.json")) else {
            continue;
        };
        let current = installed.map(|installed| installed.directory);
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("release-") && Some(&name) != current.as_ref() {
                let _ = discard(root, &entry.path());
            }
        }
    }
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match File::open(path) {
        Ok(file) => {
            Ok(Some(serde_json::from_reader(file).with_context(|| {
                format!("Could not read {}", path.display())
            })?))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("Missing data directory")?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut temporary, value)?;
    temporary.flush()?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}

pub fn client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("GCA-Launcher/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .build()?)
}

pub fn latest(client: &Client, app: &App) -> Result<Option<Release>> {
    let response = client
        .get(format!(
            "https://api.github.com/repos/{}/releases/latest",
            app.repo
        ))
        .send()?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    Ok(Some(response.error_for_status()?.json()?))
}

pub fn install(
    client: &Client,
    app: &App,
    root: &Path,
    release: &Release,
    asset_name: &str,
    progress: impl Fn(f32),
) -> Result<Installed> {
    let asset = release
        .choices()
        .find(|asset| asset.name == asset_name)
        .context("Release archive unavailable")?;
    let folder = app.folder(root);
    fs::create_dir_all(&folder)?;
    let staging = tempfile::Builder::new()
        .prefix("release-")
        .tempdir_in(&folder)?;
    download_and_unpack(client, release, asset, staging.path(), progress)?;
    finish_install(app, root, &release.tag_name, &asset.name, staging)
}

fn finish_install(
    app: &App,
    root: &Path,
    tag: &str,
    asset: &str,
    staging: tempfile::TempDir,
) -> Result<Installed> {
    let folder = app.folder(root);
    let mut targets = Vec::new();
    find_targets(staging.path(), staging.path(), &mut targets)?;
    targets.sort();
    let preferred: &[&str] = match app.repo.to_ascii_lowercase().as_str() {
        "germancgartist/duerer" => &[
            "bin/viewer",
            "bin/viewer.exe",
            "bin/duerer",
            "bin/duerer.exe",
        ],
        "germancgartist/stage" => &["Stage.app", "stage", "stage.exe"],
        "germancgartist/modsundbots" => &["ModsUndBots.app", "modsundbots", "modsundbots.exe"],
        _ => &[],
    };
    if !preferred.is_empty() {
        targets = preferred
            .iter()
            .map(PathBuf::from)
            .filter(|path| targets.contains(path))
            .collect();
        ensure!(
            !targets.is_empty(),
            "This archive did not contain the expected executable for this platform"
        );
    }
    // Damaged metadata must not block a reinstall. The next start removes the old files.
    let previous = app.installed(root).ok().flatten();
    let directory = staging
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let installed = Installed {
        tag: tag.to_owned(),
        asset: asset.to_owned(),
        directory,
        targets,
        self_updated: false,
    };
    write_json(&folder.join("installed.json"), &installed)?;
    let _ = staging.keep();
    if let Some(previous) = previous {
        // This fails on Windows while the old version runs. The next start removes it.
        let _ = discard(root, &folder.join(previous.directory));
    }
    Ok(installed)
}

pub fn download_and_unpack(
    client: &Client,
    release: &Release,
    asset: &Asset,
    destination: &Path,
    progress: impl Fn(f32),
) -> Result<()> {
    let expected = match asset.digest.as_deref() {
        Some(digest) => digest
            .strip_prefix("sha256:")
            .context("GitHub published an unsupported checksum")?
            .to_owned(),
        None => {
            let name = format!("{}.sha256", asset.name);
            let checksum = release
                .assets
                .iter()
                .find(|other| other.name == name)
                .context("The release has no SHA-256 checksum")?;
            let mut text = String::new();
            download(client, checksum)?
                .take(4096)
                .read_to_string(&mut text)?;
            text.split_whitespace()
                .next()
                .unwrap_or_default()
                .to_owned()
        }
    };
    verify_and_unpack(
        download(client, asset)?,
        asset,
        &expected,
        destination,
        progress,
    )
}

fn verify_and_unpack(
    mut response: impl Read,
    asset: &Asset,
    expected: &str,
    destination: &Path,
    progress: impl Fn(f32),
) -> Result<()> {
    let mut archive = tempfile::tempfile_in(destination)?;
    let mut hasher = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = [0; 65536];
    let mut received = 0u64;
    let mut last_percent = 0;
    loop {
        let count = response.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        received += count as u64;
        ensure!(
            received <= asset.size,
            "Release download exceeded its expected size"
        );
        archive.write_all(&buffer[..count])?;
        hasher.update(&buffer[..count]);
        let percent = (received * 100 / asset.size.max(1)).min(100);
        if percent != last_percent {
            progress(percent as f32 / 100.0);
            last_percent = percent;
        }
    }
    ensure!(
        asset.size == received,
        "Release download size did not match GitHub metadata"
    );
    ensure!(
        hex::encode(hasher.finish()).eq_ignore_ascii_case(expected),
        "SHA-256 verification failed"
    );

    use std::io::{Seek, SeekFrom};
    archive.seek(SeekFrom::Start(0))?;
    unpack(archive, &asset.name, destination)
}

fn download(client: &Client, asset: &Asset) -> Result<reqwest::blocking::Response> {
    let url = reqwest::Url::parse(&asset.browser_download_url)?;
    ensure!(
        url.scheme() == "https" && url.host_str() == Some("github.com"),
        "Invalid GitHub download URL"
    );
    Ok(client.get(url).send()?.error_for_status()?)
}

fn extension(path: &Path, expected: &str) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(expected))
}

fn unpack(file: File, name: &str, destination: &Path) -> Result<()> {
    if name.to_ascii_lowercase().ends_with(".zip") {
        let mut archive = zip::ZipArchive::new(file)?;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            let path = entry.enclosed_name().context("Unsafe ZIP path")?;
            ensure!(!entry.is_symlink(), "ZIP symlinks are unsupported");
            let output = destination.join(path);
            if entry.is_dir() {
                fs::create_dir_all(output)?;
            } else {
                fs::create_dir_all(output.parent().unwrap())?;
                io::copy(&mut entry, &mut File::create_new(&output)?)?;
                set_executable(&output, entry.unix_mode().unwrap_or_default())?;
            }
        }
    } else {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
        for entry in archive.entries()? {
            let mut entry = entry?;
            let path = entry.path()?;
            ensure!(
                path.components()
                    .all(|part| matches!(part, Component::Normal(_) | Component::CurDir)),
                "Unsafe TAR path"
            );
            let output = destination.join(path);
            let kind = entry.header().entry_type();
            if kind.is_dir() {
                fs::create_dir_all(output)?;
            } else if kind.is_file() {
                fs::create_dir_all(output.parent().unwrap())?;
                io::copy(&mut entry, &mut File::create_new(&output)?)?;
                set_executable(&output, entry.header().mode()?)?;
            } else {
                bail!("Unsupported TAR entry type");
            }
        }
    }
    Ok(())
}

fn set_executable(_path: &Path, _mode: u32) -> Result<()> {
    #[cfg(unix)]
    if _mode & 0o111 != 0 {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(_path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

fn find_targets(root: &Path, directory: &Path, targets: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            if cfg!(target_os = "macos")
                && extension(&path, "app")
                && path.join("Contents/Info.plist").is_file()
            {
                targets.push(path.strip_prefix(root)?.to_owned());
            } else {
                find_targets(root, &path, targets)?;
            }
        } else if is_executable(&entry)? {
            targets.push(path.strip_prefix(root)?.to_owned());
        }
    }
    Ok(())
}

fn is_executable(entry: &fs::DirEntry) -> Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(entry.metadata()?.permissions().mode() & 0o111 != 0)
    }
    #[cfg(windows)]
    Ok(extension(&entry.path(), "exe"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_zip_paths_outside_the_installation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let destination = root.path().join("install");
        fs::create_dir(&destination)?;
        let mut writer = zip::ZipWriter::new(tempfile::tempfile()?);
        writer.start_file("../outside", zip::write::SimpleFileOptions::default())?;
        writer.write_all(b"outside")?;
        assert!(unpack(writer.finish()?, "release.zip", &destination).is_err());
        assert!(!root.path().join("outside").exists());
        Ok(())
    }

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.into(),
            browser_download_url: String::new(),
            size: 0,
            digest: None,
        }
    }

    const PROGRAM: &str = if cfg!(windows) { "tool.exe" } else { "tool" };

    fn install_fake(app: &App, root: &Path, tag: &str, program: &[u8]) -> Result<Installed> {
        let folder = app.folder(root);
        fs::create_dir_all(&folder)?;
        let staging = tempfile::Builder::new()
            .prefix("release-")
            .tempdir_in(&folder)?;
        let path = staging.path().join(PROGRAM);
        fs::write(&path, program)?;
        set_executable(&path, 0o755)?;
        finish_install(app, root, tag, "tool.zip", staging)
    }

    fn releases_on_disk(app: &App, root: &Path) -> usize {
        fs::read_dir(app.folder(root))
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .count()
    }

    #[test]
    fn suggests_the_standard_archive_and_keeps_the_installed_variant() {
        let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        let standard = format!("Stage-{platform}.zip");
        let optix = format!("Stage-{platform}-optix-cuda.zip");
        let mut release = Release {
            tag_name: "v1.0.0".into(),
            assets: vec![asset(&optix), asset(&standard), asset("Stage-other.zip")],
        };
        assert_eq!(release.suggested(None), Some(standard));
        let mut installed = Installed {
            tag: "v0.9.0".into(),
            asset: optix.clone(),
            directory: String::new(),
            targets: Vec::new(),
            self_updated: false,
        };
        assert_eq!(release.suggested(Some(&installed)), Some(optix.clone()));
        installed.asset = "renamed.zip".into();
        release.assets.truncate(1);
        assert_eq!(release.suggested(Some(&installed)), Some(optix));
    }

    #[test]
    fn unpacks_only_archives_that_match_the_checksum() -> Result<()> {
        let mut writer = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        writer.start_file("tool", zip::write::SimpleFileOptions::default())?;
        writer.write_all(b"program")?;
        let bytes = writer.finish()?.into_inner();
        let digest = hex::encode(ring::digest::digest(&ring::digest::SHA256, &bytes));
        let mut asset = asset("tool.zip");
        asset.size = bytes.len() as u64;
        let root = tempfile::tempdir()?;
        let wrong = "0".repeat(64);
        assert!(verify_and_unpack(&bytes[..], &asset, &wrong, root.path(), |_| {}).is_err());
        assert!(!root.path().join("tool").exists());
        verify_and_unpack(&bytes[..], &asset, &digest, root.path(), |_| {})?;
        assert_eq!(fs::read(root.path().join("tool"))?, b"program");
        Ok(())
    }

    #[test]
    fn requires_a_checksum_before_downloading() -> Result<()> {
        let release = Release {
            tag_name: "v1".into(),
            assets: vec![asset("tool.zip")],
        };
        let root = tempfile::tempdir()?;
        let error = download_and_unpack(
            &client()?,
            &release,
            &release.assets[0],
            root.path(),
            |_| {},
        )
        .unwrap_err();
        assert!(error.to_string().contains("no SHA-256 checksum"));
        Ok(())
    }

    #[test]
    fn detects_executables_replaced_after_installation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let app = App::parse("owner/tool")?;
        let installed = install_fake(&app, root.path(), "v1", b"one")?;
        assert!(!app.installed(root.path())?.unwrap().self_updated);
        let program = app
            .folder(root.path())
            .join(&installed.directory)
            .join(PROGRAM);
        File::options()
            .write(true)
            .open(program)?
            .set_modified(SystemTime::now() + Duration::from_secs(60))?;
        assert!(app.refresh(root.path())?.unwrap().self_updated);
        Ok(())
    }

    #[test]
    fn parses_reported_versions() {
        assert_eq!(parse_version("Stage 0.5.1\n").as_deref(), Some("0.5.1"));
        assert_eq!(parse_version("Stage"), None);
        assert_eq!(parse_version("unknown option"), None);
    }

    #[test]
    fn cleanup_keeps_only_the_installed_release() -> Result<()> {
        let root = tempfile::tempdir()?;
        let app = App::parse("owner/tool")?;
        install_fake(&app, root.path(), "v1", b"one")?;
        install_fake(&app, root.path(), "v2", b"two")?;
        assert_eq!(releases_on_disk(&app, root.path()), 1);
        fs::create_dir(app.folder(root.path()).join("release-interrupted"))?;
        remove_stale_releases(root.path());
        purge_trash(root.path());
        assert_eq!(releases_on_disk(&app, root.path()), 1);
        assert_eq!(app.installed(root.path())?.unwrap().tag, "v2");
        assert!(!root.path().join("trash").exists());
        app.uninstall(root.path())?;
        assert!(app.installed(root.path())?.is_none());
        assert!(!app.folder(root.path()).exists());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn a_running_app_survives_uninstall_update_and_cleanup() -> Result<()> {
        let root = tempfile::tempdir()?;
        let app = App::parse("owner/tool")?;
        let system = std::env::var("SystemRoot")?;
        let program = fs::read(Path::new(&system).join("System32/PING.EXE"))?;
        let first = install_fake(&app, root.path(), "v1", &program)?;
        let directory = app.folder(root.path()).join(&first.directory);
        fs::write(directory.join("data.bin"), b"data")?;
        let mut child = Command::new(directory.join(PROGRAM))
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()?;
        let uninstall = app.uninstall(root.path());
        let after_uninstall = app.installed(root.path());
        let update = install_fake(&app, root.path(), "v2", &program);
        remove_stale_releases(root.path());
        let intact = directory.join("data.bin").exists() && directory.join(PROGRAM).exists();
        child.kill()?;
        child.wait()?;
        assert!(format!("{:#}", uninstall.unwrap_err()).contains("in use"));
        assert_eq!(after_uninstall?.unwrap().tag, "v1");
        assert_eq!(update?.tag, "v2");
        assert!(intact);
        remove_stale_releases(root.path());
        assert!(!directory.exists());
        app.uninstall(root.path())
    }

    #[test]
    #[ignore = "downloads the official public GitHub release assets"]
    fn official_release_installations() -> Result<()> {
        let root = tempfile::tempdir()?;
        let client = client()?;
        for repo in ["Duerer", "Stage", "modsundbots"] {
            let app = App::parse(&format!("GermanCGArtist/{repo}"))?;
            let release = latest(&client, &app)?.context("No stable release")?;
            let asset = release
                .suggested(None)
                .context("No archive for this platform")?;
            let installed = install(&client, &app, root.path(), &release, &asset, |_| {})
                .with_context(|| format!("Installing {repo} from {asset}"))?;
            assert!(!installed.targets.is_empty());
            let saved = app
                .installed(root.path())?
                .context("Missing installed release")?;
            assert_eq!(saved.targets, installed.targets);
            assert_eq!(saved.tag, release.tag_name);
            eprintln!("{repo} {}: {:?}", saved.tag, saved.targets);
            app.uninstall(root.path())?;
            assert!(app.installed(root.path())?.is_none());
        }
        Ok(())
    }
}
