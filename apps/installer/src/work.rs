//! The setup's file work: unpack the app, shortcuts, the "Apps & features"
//! entry, updating in place and uninstalling. Per-user only (no admin).

use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const APP_EXE: &str = "steam-rs.exe";
pub const UNINSTALL_EXE: &str = "uninstall.exe";
const UNINSTALL_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\SteamInRust";
const UNINSTALL_PS_KEY: &str = r"HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\SteamInRust";
const STEAM_LINK_KEY: &str = r"HKCU\Software\Classes\steam\shell\open\command";

/// The app files, zipped (see build.rs).
pub static PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.zip"));

pub fn has_payload() -> bool {
    PAYLOAD.len() > 22
}

#[derive(Default, Clone)]
pub struct Progress {
    pub fraction: f32,
    pub file: String,
    /// What happened so far, for "Show details" (like Steam's setup).
    pub log: Vec<String>,
    /// Bytes unpacked / total (the updater shows "x of y KB").
    pub bytes: (u64, u64),
    pub done: bool,
    pub error: Option<String>,
}

pub type Shared = Arc<Mutex<Progress>>;

#[derive(Clone)]
pub struct Options {
    pub dir: PathBuf,
    pub desktop: bool,
    /// Updating: repair missing shortcuts while respecting the desktop choice.
    pub update: bool,
}

fn set(p: &Shared, f: impl FnOnce(&mut Progress)) {
    if let Ok(mut g) = p.lock() {
        f(&mut g);
    }
}

fn log(p: &Shared, line: String) {
    set(p, |g| g.log.push(line));
}

pub fn default_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("Programs").join("SteamInRust")
}

/// Where an earlier install lives, from its "Apps & features" entry.
pub fn installed_dir() -> Option<PathBuf> {
    let path = registered_dir()?;
    path.join(APP_EXE).exists().then_some(path)
}

fn registered_dir() -> Option<PathBuf> {
    let value = uninstall_property("InstallLocation")?;
    let path = PathBuf::from(value);
    path.is_absolute().then_some(path)
}

fn uninstall_property(name: &str) -> Option<String> {
    powershell(&format!("Get-ItemPropertyValue -LiteralPath '{UNINSTALL_PS_KEY}' -Name '{name}'"))
        .ok().map(|value| value.trim().to_owned())
}

/// Install or update. Waits up to `wait` for a running copy to close.
pub fn install(opts: &Options, p: &Shared, wait: Duration) -> Result<(), String> {
    std::fs::create_dir_all(&opts.dir).map_err(|e| format!("{}: {e}", opts.dir.display()))?;
    log(p, format!("Output folder: {}", opts.dir.display()));
    set(p, |g| g.file = i18n::tr_dyn("Waiting for SteamInRust to close…"));
    wait_unlocked(&opts.dir.join(APP_EXE), wait)?;

    let mut zip = zip::ZipArchive::new(Cursor::new(PAYLOAD)).map_err(|e| format!("payload: {e}"))?;
    let total: u64 = (0..zip.len()).filter_map(|i| zip.by_index(i).ok().map(|f| f.size())).sum::<u64>().max(1);
    let mut written = 0u64;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = f.enclosed_name() else { continue };
        let out = opts.dir.join(&rel);
        if f.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let name = rel.display().to_string();
        set(p, |g| g.file = format!("Extract: {name}"));
        written += replace_file(&out, &mut f)?;
        log(p, format!("Extract: {}... 100%", rel.display()));
        set(p, |g| {
            g.fraction = 0.9 * written as f32 / total as f32;
            g.bytes = (written, total);
        });
    }

    // The uninstaller is this setup (it knows `--uninstall`).
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let un = opts.dir.join(UNINSTALL_EXE);
    if me != un {
        let mut installer = std::fs::File::open(&me).map_err(|e| e.to_string())?;
        replace_file(&un, &mut installer)?;
        log(p, format!("Created uninstaller: {}", un.display()));
    }
    set(p, |g| {
        g.fraction = 0.95;
        g.file = i18n::tr_dyn("Creating shortcuts…");
    });
    let exe = opts.dir.join(APP_EXE);
    let desktop = if opts.update { uninstall_property("DesktopShortcut").as_deref() != Some("0") } else { opts.desktop };
    let start_link = known_folder("Programs")?.join("SteamInRust.lnk");
    let desktop_link = known_folder("DesktopDirectory")?.join("SteamInRust.lnk");
    for link in [&start_link, &desktop_link].into_iter().filter(|link| desktop || *link != &desktop_link) {
        if !opts.update || !link.exists() {
            shortcut(link, &exe)?;
            log(p, format!("Create shortcut: {}", link.display()));
        }
    }
    if !desktop && !opts.update {
        remove_file(&desktop_link)?;
    }
    register(&opts.dir, desktop)?;
    log(p, "Completed".into());
    set(p, |g| {
        g.fraction = 1.0;
        g.file = i18n::tr_dyn("Completed");
        g.done = true;
    });
    Ok(())
}

/// Remove the app. `data`: also delete settings, saved sign-ins and caches.
pub fn uninstall(dir: &Path, data: bool, p: &Shared) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let owns_registration = registered_dir().as_deref().is_some_and(|registered| same_directory(dir, registered));
    if me.file_name().is_none_or(|name| !name.eq_ignore_ascii_case(UNINSTALL_EXE))
        || !me.parent().is_some_and(|parent| same_directory(dir, parent))
        || !(owns_registration || dir.join(APP_EXE).is_file())
    {
        return Err(i18n::tr_dyn("Run uninstall.exe from the SteamInRust installation folder."));
    }
    set(p, |g| g.file = i18n::tr_dyn("Waiting for SteamInRust to close…"));
    wait_unlocked(&dir.join(APP_EXE), Duration::from_secs(20))?;
    set(p, |g| {
        g.file = i18n::tr_dyn("Removing files…");
    });
    remove_payload_files(dir, p)?;
    if data {
        set(p, |g| {
            g.fraction = 0.7;
            g.file = i18n::tr_dyn("Removing your settings…");
        });
        for d in data_dirs() {
            let _ = std::fs::remove_dir_all(d);
        }
    }
    if owns_registration {
        set(p, |g| g.file = i18n::tr_dyn("Removing shortcuts…"));
        remove_file(&known_folder("Programs")?.join("SteamInRust.lnk"))?;
        remove_file(&known_folder("DesktopDirectory")?.join("SteamInRust.lnk"))?;
        restore_steam_links(dir);
        let _ = reg(&["delete", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "SteamInRust", "/f"]);
        reg(&["delete", UNINSTALL_KEY, "/f"]).ok_or_else(|| i18n::tr_dyn("Windows refused the change"))?;
    }
    schedule_delete(&me)?;
    log(p, "Completed".into());
    set(p, |g| {
        g.fraction = 1.0;
        g.file = i18n::tr_dyn("Completed");
        g.done = true;
    });
    Ok(())
}

fn same_directory(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()),
        _ => false,
    }
}

fn remove_file(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn remove_payload_files(dir: &Path, p: &Shared) -> Result<(), String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(PAYLOAD)).map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        let entry = zip.by_index(i).map_err(|e| e.to_string())?;
        // Windows packages contain only files at the root. Never follow a
        // subdirectory junction or remove unrelated files in a custom folder.
        if let Some(name) = entry.enclosed_name().filter(|n| n.components().count() == 1) {
            if entry.is_file() && name.file_name().is_some_and(|name| !name.eq_ignore_ascii_case(UNINSTALL_EXE)) {
                let path = dir.join(name);
                remove_file(&path)?;
                log(p, format!("Delete file: {}", path.display()));
            }
        }
    }
    Ok(())
}

/// Settings, sign-ins and caches the app keeps outside its folder.
fn data_dirs() -> Vec<PathBuf> {
    // %APPDATA%\SteamInRust and %LOCALAPPDATA%\SteamInRust (the program
    // itself is in %LOCALAPPDATA%\Programs, a different folder).
    ["APPDATA", "LOCALAPPDATA"].iter().filter_map(|v| std::env::var_os(v)).map(|b| PathBuf::from(b).join("SteamInRust")).collect()
}

/// Stream one file into a temporary sibling before replacing the old version.
fn replace_file(path: &Path, source: &mut impl Read) -> Result<u64, String> {
    let mut name = path.file_name().ok_or_else(|| "Missing filename".to_string())?.to_os_string();
    name.push(format!(".{}.setup-tmp", std::process::id()));
    let tmp = path.with_file_name(name);
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    let written = io::copy(source, &mut file).and_then(|bytes| file.sync_all().map(|_| bytes));
    drop(file);
    let result = written.and_then(|bytes| std::fs::rename(&tmp, path).map(|_| bytes));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(|e| format!("{}: {e}", path.display()))
}

/// On Windows a running executable is locked against opening for write access.
fn wait_unlocked(exe: &Path, wait: Duration) -> Result<(), String> {
    let start = Instant::now();
    loop {
        match std::fs::OpenOptions::new().write(true).open(exe) {
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) if matches!(error.raw_os_error(), Some(32 | 33)) => {}
            Err(error) => return Err(format!("{}: {error}", exe.display())),
        }
        if start.elapsed() > wait {
            return Err(i18n::tr_dyn("SteamInRust is still running. Close it (also from the tray) and try again."));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn register(dir: &Path, desktop: bool) -> Result<(), String> {
    let exe = dir.join(APP_EXE).display().to_string();
    let un = dir.join(UNINSTALL_EXE).display().to_string();
    let size_kb: u64 = std::fs::read_dir(dir).map(|r| r.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum::<u64>() / 1024).unwrap_or(0);
    let values = [
        ("DisplayName", "REG_SZ", "SteamInRust".into()),
        ("DisplayVersion", "REG_SZ", env!("CARGO_PKG_VERSION").into()),
        ("Publisher", "REG_SZ", "SteamInRust".into()),
        ("DisplayIcon", "REG_SZ", format!("{exe},0")),
        ("InstallLocation", "REG_SZ", dir.display().to_string()),
        ("UninstallString", "REG_SZ", format!("\"{un}\" --uninstall")),
        ("QuietUninstallString", "REG_SZ", format!("\"{un}\" --uninstall --quiet")),
        ("EstimatedSize", "REG_DWORD", size_kb.to_string()),
        ("NoModify", "REG_DWORD", "1".into()),
        ("NoRepair", "REG_DWORD", "1".into()),
        ("DesktopShortcut", "REG_DWORD", u8::from(desktop).to_string()),
    ];
    for (name, kind, value) in values {
        reg(&["add", UNINSTALL_KEY, "/v", name, "/t", kind, "/d", &value, "/f"]).ok_or_else(|| i18n::tr_dyn("Windows refused the change"))?;
    }
    Ok(())
}

/// If the app took over `steam://` links, give them back.
fn restore_steam_links(dir: &Path) {
    let Some(out) = reg(&["query", STEAM_LINK_KEY, "/ve"]) else { return };
    let ours = out.to_lowercase().contains(&dir.display().to_string().to_lowercase());
    if !ours {
        return;
    }
    let backup = directories::ProjectDirs::from("dev", "SteamInRust", "SteamInRust").and_then(|d| std::fs::read_to_string(d.config_dir().join("steam-protocol-backup.txt")).ok());
    match backup.filter(|b| !b.trim().is_empty()) {
        Some(old) => {
            let _ = reg(&["add", STEAM_LINK_KEY, "/ve", "/d", old.trim(), "/f"]);
        }
        None => {
            let _ = reg(&["delete", r"HKCU\Software\Classes\steam", "/f"]);
        }
    }
}

fn known_folder(name: &str) -> Result<PathBuf, String> {
    let out = powershell(&format!("[Environment]::GetFolderPath('{name}', 'DoNotVerify')"))?;
    let path = PathBuf::from(out.trim());
    if path.is_absolute() { Ok(path) } else { Err(i18n::tr_dyn("Windows refused the change")) }
}

fn shortcut(link: &Path, target: &Path) -> Result<(), String> {
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let q = |p: &Path| p.display().to_string().replace('\'', "''");
    let dir = target.parent().unwrap_or(target);
    let script = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}');$s.TargetPath='{}';$s.WorkingDirectory='{}';$s.IconLocation='{},0';$s.Description='SteamInRust';$s.Save()",
        q(link),
        q(target),
        q(dir),
        q(target)
    );
    powershell(&script)?;
    link.is_file().then_some(()).ok_or_else(|| format!("{}: {}", link.display(), i18n::tr_dyn("Windows refused the change")))
}

fn schedule_delete(exe: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let script = "Wait-Process -Id $env:SIR_UNINSTALL_PID -ErrorAction SilentlyContinue; $file=$env:SIR_UNINSTALL_EXE; for ($i=0; $i -lt 20; $i++) { Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue; if (-not (Test-Path -LiteralPath $file)) { break }; Start-Sleep -Milliseconds 500 }; try { [IO.Directory]::Delete([IO.Path]::GetDirectoryName($file), $false) } catch {}";
        std::process::Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script])
            .env("SIR_UNINSTALL_PID", std::process::id().to_string())
            .env("SIR_UNINSTALL_EXE", exe)
            .current_dir(std::env::temp_dir())
            .creation_flags(0x0800_0000).spawn().map_err(|e| e.to_string())?;
    }
    #[cfg(not(windows))]
    let _ = exe;
    Ok(())
}

/// The language picked in setup becomes the app's language on its first
/// start (the app reads this file only while it has no saved choice).
pub fn save_language(code: &str) {
    if let Some(d) = directories::ProjectDirs::from("dev", "SteamInRust", "SteamInRust") {
        let _ = std::fs::create_dir_all(d.config_dir());
        let _ = std::fs::write(d.config_dir().join("language"), code);
    }
}

/// Bytes the app needs (for "Space required").
pub fn payload_size() -> u64 {
    zip::ZipArchive::new(Cursor::new(PAYLOAD)).map(|mut z| (0..z.len()).filter_map(|i| z.by_index(i).ok().map(|f| f.size())).sum()).unwrap_or(0)
}

/// Free space on the drive of `dir` (for "Space available").
pub fn free_space(dir: &Path) -> Option<u64> {
    let drive = dir.components().next()?.as_os_str().to_string_lossy().trim_end_matches(':').to_string();
    let out = powershell(&format!("(Get-PSDrive -Name '{}').Free", drive.replace('\'', ""))).ok()?;
    out.trim().parse().ok()
}

/// Start the installed app.
pub fn launch(dir: &Path) {
    let _ = std::process::Command::new(dir.join(APP_EXE)).current_dir(dir).spawn();
}

fn hidden(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

fn reg(args: &[&str]) -> Option<String> {
    let out = hidden(std::process::Command::new("reg").args(args)).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn powershell(script: &str) -> Result<String, String> {
    // UTF-8 output: paths like a OneDrive "Рабочий стол" desktop came back
    // garbled in the console's code page.
    let script = format!("$ErrorActionPreference = 'Stop'; [Console]::OutputEncoding = [Text.Encoding]::UTF8; {script}");
    let out = hidden(std::process::Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script])).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_replacement_preserves_the_installed_file() {
        struct Interrupted;
        impl Read for Interrupted {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("simulated extraction failure"))
            }
        }
        let path = std::env::temp_dir().join(format!("sir-setup-replacement-{}", std::process::id()));
        std::fs::write(&path, b"previous").unwrap();
        assert!(replace_file(&path, &mut Interrupted).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"previous");
        replace_file(&path, &mut &b"updated"[..]).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"updated");
        std::fs::remove_file(path).unwrap();
    }
}
