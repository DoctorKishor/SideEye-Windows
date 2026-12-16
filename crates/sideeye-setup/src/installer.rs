use std::fs;
use std::path::{Path, PathBuf};

use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog,
    IFileOpenDialog, IShellItem, IShellLinkW, SHCreateItemFromParsingName, SHGetKnownFolderPath,
    ShellLink, KF_FLAG_DEFAULT, SIGDN_FILESYSPATH,
};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const EMBEDDED_SIDEEYE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/embedded_sideeye.bin"));

const UNINSTALL_REG_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\SideEye";
const RUN_REG_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "SideEye";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMode {
    Regular,
    Portable,
}

#[derive(Debug, Clone)]
pub struct InstallConfig {
    pub mode: InstallMode,
    pub target_dir: PathBuf,
    pub create_desktop_shortcut: bool,
    pub start_with_windows: bool,
    pub launch_after: bool,
}

impl Default for InstallConfig {
    fn default() -> Self {
        Self {
            mode: InstallMode::Regular,
            target_dir: default_regular_dir(),
            create_desktop_shortcut: true,
            start_with_windows: false,
            launch_after: true,
        }
    }
}

pub fn default_regular_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\SideEye"));
    base.join("Programs").join("SideEye")
}

pub fn default_portable_dir() -> PathBuf {
    if let Some(desktop) = known_folder(&FOLDERID_Desktop) {
        return desktop.join("SideEye");
    }
    let home = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\SideEye"));
    home.join("Desktop").join("SideEye")
}

pub fn user_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("SideEye")
}

pub fn validate_pe_payload(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 1_000_000 || !bytes.starts_with(b"MZ") {
        return Err(
            "Embedded sideeye.exe payload is missing or incomplete. Please rebuild sideeye-win first."
                .to_string(),
        );
    }
    Ok(())
}

pub fn perform_install(
    cfg: &InstallConfig,
    exe_bytes: &[u8],
    setup_exe_path: Option<&Path>,
    write_system_integration: bool,
) -> Result<PathBuf, String> {
    validate_pe_payload(exe_bytes)?;

    fs::create_dir_all(&cfg.target_dir)
        .map_err(|e| format!("Could not create folder {}: {e}", cfg.target_dir.display()))?;

    if write_system_integration {
        stop_running_sideeye();
    }

    let target_exe = cfg.target_dir.join("sideeye.exe");
    write_file_with_retry(&target_exe, exe_bytes)?;

    if cfg.mode == InstallMode::Portable {
        return Ok(target_exe);
    }

    // Regular install: copy setup executable as uninstaller, create shortcuts & Apps entry.
    let uninstall_exe = cfg.target_dir.join("sideeye-uninstall.exe");
    let src_setup = setup_exe_path
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok());
    if let Some(src) = src_setup {
        if src != uninstall_exe {
            fs::copy(&src, &uninstall_exe).map_err(|e| {
                format!("Could not copy uninstaller {}: {e}", uninstall_exe.display())
            })?;
        }
    }

    if write_system_integration {
        if let Some(programs) = known_folder(&FOLDERID_Programs) {
            let start_lnk = programs.join("SideEye.lnk");
            let _ = create_shortcut(
                &start_lnk,
                &target_exe,
                "SideEye webcam privacy shield",
            );
        }
        if let Some(desktop) = known_folder(&FOLDERID_Desktop) {
            let desktop_lnk = desktop.join("SideEye.lnk");
            if cfg.create_desktop_shortcut {
                let _ = create_shortcut(
                    &desktop_lnk,
                    &target_exe,
                    "SideEye webcam privacy shield",
                );
            } else {
                let _ = fs::remove_file(&desktop_lnk);
            }
        }
        sync_autostart(&target_exe, cfg.start_with_windows);
        register_uninstall_entry(&cfg.target_dir, &target_exe, &uninstall_exe, exe_bytes.len());
    }

    Ok(target_exe)
}

pub fn perform_uninstall(
    install_dir: &Path,
    delete_user_data: bool,
    user_data_override: Option<&Path>,
    clear_registry: bool,
) -> Result<(), String> {
    if clear_registry {
        stop_running_sideeye();
        if let Some(programs) = known_folder(&FOLDERID_Programs) {
            let _ = fs::remove_file(programs.join("SideEye.lnk"));
        }
        if let Some(desktop) = known_folder(&FOLDERID_Desktop) {
            let _ = fs::remove_file(desktop.join("SideEye.lnk"));
        }
        clear_uninstall_registry();
    }

    let sideeye_exe = install_dir.join("sideeye.exe");
    if sideeye_exe.exists() {
        fs::remove_file(&sideeye_exe)
            .map_err(|e| format!("Could not remove {}: {e}", sideeye_exe.display()))?;
    }

    if delete_user_data {
        let data_dir = user_data_override
            .map(PathBuf::from)
            .unwrap_or_else(user_data_dir);
        if data_dir.exists() {
            let _ = fs::remove_dir_all(&data_dir);
        }
    }

    let uninstaller = install_dir.join("sideeye-uninstall.exe");
    let running_as_uninstaller = clear_registry
        && std::env::current_exe()
            .ok()
            .is_some_and(|p| p == uninstaller);

    if running_as_uninstaller {
        schedule_self_cleanup(install_dir, &uninstaller);
    } else {
        if uninstaller.exists() {
            let _ = fs::remove_file(&uninstaller);
        }
        let _ = fs::remove_dir(install_dir);
    }

    Ok(())
}

pub fn launch_installed_app(exe_path: &Path) -> Result<(), String> {
    std::process::Command::new(exe_path)
        .arg("--popover")
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not launch SideEye: {e}"))
}

pub fn pick_folder_dialog(owner: HWND, initial_dir: Option<&Path>) -> Option<PathBuf> {
    unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
            let opts = dialog.GetOptions().ok()?;
            dialog
                .SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
                .ok()?;

            if let Some(dir) = initial_dir {
                if dir.exists() {
                    let dir_w = to_wide(&dir.to_string_lossy());
                    if let Ok(item) =
                        SHCreateItemFromParsingName::<PCWSTR, _, IShellItem>(
                            PCWSTR(dir_w.as_ptr()),
                            None,
                        )
                    {
                        let _ = dialog.SetFolder(&item);
                    }
                }
            }

            if dialog.Show(Some(owner)).is_err() {
                return None;
            }
            let item = dialog.GetResult().ok()?;
            let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let text = pwstr_to_string(pwstr);
            CoTaskMemFree(Some(pwstr.0.cast()));
            if text.is_empty() {
                None
            } else {
                Some(PathBuf::from(text))
            }
        })();
        if com_init.is_ok() {
            CoUninitialize();
        }
        res
    }
}

fn write_file_with_retry(path: &Path, bytes: &[u8]) -> Result<(), String> {
    for attempt in 0..8 {
        match fs::write(path, bytes) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 7 => {
                let _ = e;
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            Err(e) => {
                return Err(format!(
                    "Could not write {} (close SideEye if it is running): {e}",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

fn stop_running_sideeye() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/IM", "sideeye.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    std::thread::sleep(std::time::Duration::from_millis(200));
}

fn schedule_self_cleanup(install_dir: &Path, uninstaller: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let dir_s = install_dir.to_string_lossy();
    let exe_s = uninstaller.to_string_lossy();
    if dir_s.contains('"') || exe_s.contains('"') {
        return;
    }
    let cmd = format!(
        "ping -n 2 127.0.0.1 >nul & del /F /Q \"{exe_s}\" & rmdir \"{dir_s}\""
    );
    let _ = std::process::Command::new("cmd.exe")
        .args(["/C", &cmd])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn pwstr_to_string(pwstr: windows::core::PWSTR) -> String {
    if pwstr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *pwstr.0.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(pwstr.0, len))
}

fn known_folder(id: *const windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let Ok(pwstr) = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) else {
            return None;
        };
        let path_str = pwstr_to_string(pwstr);
        CoTaskMemFree(Some(pwstr.0.cast()));
        if path_str.is_empty() {
            None
        } else {
            Some(PathBuf::from(path_str))
        }
    }
}

fn create_shortcut(lnk_path: &Path, target_exe: &Path, description: &str) -> Result<(), String> {
    unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_ALL)
                .map_err(|e| format!("CoCreateInstance(ShellLink): {e}"))?;
            let target_w = to_wide(&target_exe.to_string_lossy());
            link.SetPath(PCWSTR(target_w.as_ptr()))
                .map_err(|e| format!("SetPath: {e}"))?;
            if let Some(parent) = target_exe.parent() {
                let dir_w = to_wide(&parent.to_string_lossy());
                let _ = link.SetWorkingDirectory(PCWSTR(dir_w.as_ptr()));
            }
            let desc_w = to_wide(description);
            let _ = link.SetDescription(PCWSTR(desc_w.as_ptr()));

            let persist: IPersistFile = link
                .cast()
                .map_err(|e| format!("cast IPersistFile: {e}"))?;
            if let Some(parent) = lnk_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let lnk_w = to_wide(&lnk_path.to_string_lossy());
            persist
                .Save(PCWSTR(lnk_w.as_ptr()), true)
                .map_err(|e| format!("IPersistFile::Save: {e}"))?;
            Ok(())
        })();
        if com_init.is_ok() {
            CoUninitialize();
        }
        result
    }
}

fn set_reg_sz(key: HKEY, name: &str, value: &str) {
    let name_w = to_wide(name);
    let val_w = to_wide(value);
    let bytes = unsafe {
        std::slice::from_raw_parts(val_w.as_ptr() as *const u8, val_w.len() * 2)
    };
    unsafe {
        let _ = RegSetValueExW(key, PCWSTR(name_w.as_ptr()), Some(0), REG_SZ, Some(bytes));
    }
}

fn set_reg_dword(key: HKEY, name: &str, value: u32) {
    let name_w = to_wide(name);
    let bytes = value.to_le_bytes();
    unsafe {
        let _ = RegSetValueExW(
            key,
            PCWSTR(name_w.as_ptr()),
            Some(0),
            REG_DWORD,
            Some(&bytes),
        );
    }
}

fn sync_autostart(target_exe: &Path, enabled: bool) {
    let subkey = to_wide(RUN_REG_SUBKEY);
    let value_name = to_wide(RUN_VALUE_NAME);
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_SET_VALUE,
            &mut key,
        )
        .is_err()
        {
            return;
        }
        if enabled {
            let quoted = format!("\"{}\"", target_exe.display());
            set_reg_sz(key, RUN_VALUE_NAME, &quoted);
        } else {
            let _ = RegDeleteValueW(key, PCWSTR(value_name.as_ptr()));
        }
        let _ = RegCloseKey(key);
    }
}

fn register_uninstall_entry(
    install_dir: &Path,
    target_exe: &Path,
    uninstall_exe: &Path,
    exe_size_bytes: usize,
) {
    let subkey = to_wide(UNINSTALL_REG_SUBKEY);
    unsafe {
        let mut key = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
        .is_err()
        {
            return;
        }
        set_reg_sz(key, "DisplayName", "SideEye");
        set_reg_sz(key, "DisplayVersion", APP_VERSION);
        set_reg_sz(key, "Publisher", "Kishor Anbazhakan");
        set_reg_sz(key, "DisplayIcon", &target_exe.to_string_lossy());
        set_reg_sz(key, "InstallLocation", &install_dir.to_string_lossy());
        set_reg_sz(
            key,
            "UninstallString",
            &format!("\"{}\" --uninstall", uninstall_exe.display()),
        );
        set_reg_sz(
            key,
            "URLInfoAbout",
            "https://github.com/DoctorKishor/SideEye-Windows",
        );
        set_reg_dword(key, "NoModify", 1);
        set_reg_dword(key, "NoRepair", 1);
        set_reg_dword(key, "EstimatedSize", (exe_size_bytes / 1024) as u32);
        let _ = RegCloseKey(key);
    }
}

fn clear_uninstall_registry() {
    let subkey = to_wide(RUN_REG_SUBKEY);
    let value_name = to_wide(RUN_VALUE_NAME);
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_SET_VALUE,
            &mut key,
        )
        .is_ok()
        {
            let _ = RegDeleteValueW(key, PCWSTR(value_name.as_ptr()));
            let _ = RegCloseKey(key);
        }
        let uninst = to_wide(UNINSTALL_REG_SUBKEY);
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(uninst.as_ptr()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn make_fake_pe(size: usize) -> Vec<u8> {
        let mut buf = vec![0u8; size];
        buf[0] = b'M';
        buf[1] = b'Z';
        buf
    }

    #[test]
    fn validate_pe_payload_rejects_stub_and_accepts_pe_buffer() {
        assert!(validate_pe_payload(b"SIDEEYE_PLACEHOLDER").is_err());
        assert!(validate_pe_payload(b"MZshort").is_err());
        let ok = make_fake_pe(1_200_000);
        assert!(validate_pe_payload(&ok).is_ok());
    }

    #[test]
    fn portable_install_writes_only_sideeye_exe() {
        let dir = std::env::temp_dir().join(format!("sideeye_portable_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let payload = make_fake_pe(1_200_000);
        let cfg = InstallConfig {
            mode: InstallMode::Portable,
            target_dir: dir.clone(),
            create_desktop_shortcut: true,
            start_with_windows: true,
            launch_after: false,
        };
        let installed = perform_install(&cfg, &payload, None, false).expect("portable install");
        assert_eq!(installed, dir.join("sideeye.exe"));
        assert!(installed.is_file());
        assert!(!dir.join("sideeye-uninstall.exe").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn regular_install_and_uninstall_preserve_or_delete_user_data() {
        let root = std::env::temp_dir().join(format!("sideeye_regular_test_{}", std::process::id()));
        let install_dir = root.join("Programs").join("SideEye");
        let data_dir = root.join("AppData").join("SideEye");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&data_dir).unwrap();
        let faces_file = data_dir.join("authorized_faces.json");
        fs::write(&faces_file, b"[]").unwrap();

        let fake_setup = root.join("setup.exe");
        fs::write(&fake_setup, b"MZsetup").unwrap();

        let payload = make_fake_pe(1_200_000);
        let cfg = InstallConfig {
            mode: InstallMode::Regular,
            target_dir: install_dir.clone(),
            create_desktop_shortcut: false,
            start_with_windows: false,
            launch_after: false,
        };
        let installed =
            perform_install(&cfg, &payload, Some(&fake_setup), false).expect("regular install");
        assert_eq!(installed, install_dir.join("sideeye.exe"));
        assert!(installed.is_file());
        assert!(install_dir.join("sideeye-uninstall.exe").is_file());

        // Uninstall keeping user data
        perform_uninstall(&install_dir, false, Some(&data_dir), false).expect("uninstall keep");
        assert!(!install_dir.join("sideeye.exe").exists());
        assert!(faces_file.is_file());

        // Reinstall then uninstall deleting user data
        let _ = perform_install(&cfg, &payload, Some(&fake_setup), false).expect("reinstall");
        perform_uninstall(&install_dir, true, Some(&data_dir), false).expect("uninstall delete");
        assert!(!faces_file.exists());
        assert!(!install_dir.exists());

        let _ = fs::remove_dir_all(&root);
    }
}
