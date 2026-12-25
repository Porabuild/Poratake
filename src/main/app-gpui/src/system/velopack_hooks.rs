use std::path::{Path, PathBuf};

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
    REG_SZ,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

const AUMID: &str = "electron.app.Poratake";
const LEGACY_NSIS_UNINST_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\com.porabuild.poratake";
const LEGACY_ELECTRON_UNINST_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\e53962ac-3318-5756-a837-be6d81ff8e94";

pub fn init() {
    velopack::VelopackApp::build()
        .set_app_user_model_id(AUMID)
        .on_after_install_fast_callback(|_| on_after_install())
        .on_after_update_fast_callback(|_| on_after_update())
        .on_before_uninstall_fast_callback(|_| on_before_uninstall())
        .run();
}

fn on_after_install() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else {
        return;
    };
    register_shell_integration(&exe, dir);
    migrate_autostart_entry(&exe);
    cleanup_legacy_install(dir);
}

fn on_after_update() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else {
        return;
    };
    register_shell_integration(&exe, dir);
    migrate_autostart_entry(&exe);
}

fn on_before_uninstall() {
    delete_reg_value(r"Software\Microsoft\Windows\CurrentVersion\Run", AUMID);
    delete_reg_tree(r"Software\Classes\AppUserModelId\electron.app.Poratake");
    delete_reg_tree(r"Software\Classes\.poratake");
    delete_reg_tree(r"Software\Classes\Poratake.Recording");
}

fn register_shell_integration(exe: &Path, dir: &Path) {
    let exe_str = exe.to_string_lossy();
    let ico_str = dir.join("poratake.ico").to_string_lossy().into_owned();
    let aumid_key = r"Software\Classes\AppUserModelId\electron.app.Poratake";
    set_reg_sz(aumid_key, "DisplayName", "Poratake");
    set_reg_sz(aumid_key, "IconUri", &ico_str);

    set_reg_sz(r"Software\Classes\.poratake", "", "Poratake.Recording");
    set_reg_sz(
        r"Software\Classes\Poratake.Recording",
        "",
        "Poratake Recording",
    );
    set_reg_sz(
        r"Software\Classes\Poratake.Recording\DefaultIcon",
        "",
        &format!("{exe_str},0"),
    );
    set_reg_sz(
        r"Software\Classes\Poratake.Recording\shell\open\command",
        "",
        &format!("\"{exe_str}\" \"%1\""),
    );
}

fn rewrite_autostart_command(existing: &str, exe: &Path) -> Option<String> {
    let trimmed = existing.trim();
    let (program, rest) = if let Some(after_quote) = trimmed.strip_prefix('"') {
        let end = after_quote.find('"')?;
        (&after_quote[..end], &after_quote[end + 1..])
    } else {
        match trimmed.find(char::is_whitespace) {
            Some(idx) => (&trimmed[..idx], &trimmed[idx..]),
            None => (trimmed, ""),
        }
    };
    let file_name = Path::new(program).file_name()?.to_string_lossy();
    if !file_name.eq_ignore_ascii_case("poratake.exe")
        && !file_name.eq_ignore_ascii_case("poratake-gpui.exe")
    {
        return None;
    }
    let exe_str = exe.to_string_lossy();
    let updated = format!("\"{exe_str}\"{rest}");
    (updated != existing).then_some(updated)
}

fn migrate_autostart_entry(exe: &Path) {
    let Some(existing) = read_reg_sz(r"Software\Microsoft\Windows\CurrentVersion\Run", AUMID)
    else {
        return;
    };
    if let Some(updated) = rewrite_autostart_command(&existing, exe) {
        set_reg_sz(
            r"Software\Microsoft\Windows\CurrentVersion\Run",
            AUMID,
            &updated,
        );
    }
}

fn is_safe_legacy_install_dir(legacy_canon: &Path, current_canon: &Path) -> bool {
    if legacy_canon == current_canon || current_canon.starts_with(legacy_canon) {
        return false;
    }
    if legacy_canon.parent().is_none() {
        return false;
    }
    let matches_name = legacy_canon
        .file_name()
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("poratake"));
    if !matches_name {
        return false;
    }
    legacy_canon.join("Poratake.exe").exists() || legacy_canon.join("poratake-gpui.exe").exists()
}

fn normalize_win32_dir_prefix(target_dir: &Path) -> String {
    let raw_prefix = target_dir.to_string_lossy().to_lowercase();
    let trimmed = raw_prefix.strip_prefix(r"\\?\").unwrap_or(&raw_prefix);
    if trimmed.ends_with('\\') {
        trimmed.to_string()
    } else {
        format!("{trimmed}\\")
    }
}

fn image_is_within_dir(image_path: &str, target_prefix: &str) -> bool {
    let lowered = image_path.to_lowercase();
    let image = lowered.strip_prefix(r"\\?\").unwrap_or(&lowered);
    image.starts_with(target_prefix)
}

fn cleanup_legacy_install(current_dir: &Path) {
    let legacy_dirs: Vec<PathBuf> = [
        read_reg_sz(LEGACY_NSIS_UNINST_KEY, "InstallLocation").map(PathBuf::from),
        read_reg_sz(LEGACY_ELECTRON_UNINST_KEY, "InstallLocation").map(PathBuf::from),
        std::env::var_os("LOCALAPPDATA")
            .map(|root| PathBuf::from(root).join("Programs").join("Poratake")),
    ]
    .into_iter()
    .flatten()
    .collect();

    let Ok(current_canon) = current_dir.canonicalize() else {
        return;
    };

    for legacy_dir in legacy_dirs {
        if !legacy_dir.exists() {
            continue;
        }
        let Ok(legacy_canon) = legacy_dir.canonicalize() else {
            continue;
        };
        if !is_safe_legacy_install_dir(&legacy_canon, &current_canon) {
            continue;
        }
        stop_processes_in_dir(&legacy_canon);
        let _ = std::fs::remove_dir_all(&legacy_canon);
    }

    delete_reg_tree(LEGACY_NSIS_UNINST_KEY);
    delete_reg_tree(LEGACY_ELECTRON_UNINST_KEY);

    if let Some(appdata) = std::env::var_os("APPDATA") {
        let legacy_start_folder = PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Poratake");
        let _ = std::fs::remove_dir_all(legacy_start_folder);
    }
}

fn stop_processes_in_dir(target_dir: &Path) {
    let self_pid = std::process::id();
    let target_prefix = normalize_win32_dir_prefix(target_dir);
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let pid = entry.th32ProcessID;
                if pid != 0 && pid != self_pid {
                    let access =
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
                    if let Ok(handle) = OpenProcess(access, false, pid) {
                        let mut buf = vec![0u16; 1024];
                        let mut len = buf.len() as u32;
                        if QueryFullProcessImageNameW(
                            handle,
                            PROCESS_NAME_WIN32,
                            PWSTR(buf.as_mut_ptr()),
                            &mut len,
                        )
                        .is_ok()
                        {
                            let image = String::from_utf16_lossy(&buf[..len as usize]);
                            if image_is_within_dir(&image, &target_prefix) {
                                let _ = TerminateProcess(handle, 1);
                                let _ = WaitForSingleObject(handle, 2_000);
                            }
                        }
                        let _ = CloseHandle(handle);
                    }
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
}

fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn set_reg_sz(subkey: &str, name: &str, value: &str) {
    let subkey_w = to_wide(subkey);
    let name_w = to_wide(name);
    let value_w = to_wide(value);
    let mut key = HKEY::default();
    unsafe {
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            None,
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
        let bytes = std::slice::from_raw_parts(value_w.as_ptr() as *const u8, value_w.len() * 2);
        let name_ptr = if name.is_empty() {
            w!("")
        } else {
            PCWSTR(name_w.as_ptr())
        };
        let _ = RegSetValueExW(key, name_ptr, None, REG_SZ, Some(bytes));
        let _ = RegCloseKey(key);
    }
}

fn read_reg_sz(subkey: &str, name: &str) -> Option<String> {
    let subkey_w = to_wide(subkey);
    let name_w = to_wide(name);
    let mut key = HKEY::default();
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            None,
            KEY_READ,
            &mut key,
        )
        .is_err()
        {
            return None;
        }
        let mut size = 0u32;
        let query = RegQueryValueExW(
            key,
            PCWSTR(name_w.as_ptr()),
            None,
            None,
            None,
            Some(&mut size),
        );
        if query.is_err() || size < 2 {
            let _ = RegCloseKey(key);
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let mut kind = REG_SZ;
        let ok = RegQueryValueExW(
            key,
            PCWSTR(name_w.as_ptr()),
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(key);
        if !ok || kind != REG_SZ {
            return None;
        }
        let u16s: Vec<u16> = buf[..size as usize]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&chunk| u16::from_le_bytes(chunk))
            .take_while(|&ch| ch != 0)
            .collect();
        String::from_utf16(&u16s).ok()
    }
}

fn delete_reg_value(subkey: &str, name: &str) {
    let subkey_w = to_wide(subkey);
    let name_w = to_wide(name);
    let mut key = HKEY::default();
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut key,
        )
        .is_ok()
        {
            let _ = RegDeleteValueW(key, PCWSTR(name_w.as_ptr()));
            let _ = RegCloseKey(key);
        }
    }
}

fn delete_reg_tree(subkey: &str) {
    let subkey_w = to_wide(subkey);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(subkey_w.as_ptr()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrite_autostart_command_handles_quoted_paths_and_ignores_other_apps() {
        let target = Path::new(r"C:\Users\me\AppData\Local\Poratake\current\poratake-gpui.exe");
        assert_eq!(
            rewrite_autostart_command(
                r#""C:\Program Files\Poratake\Poratake.exe" --hidden"#,
                target
            ),
            Some(format!("\"{}\" --hidden", target.display()))
        );
        assert_eq!(
            rewrite_autostart_command(r#""C:\Other\app.exe" --open="C:\Poratake.exe""#, target),
            None
        );
        assert_eq!(
            rewrite_autostart_command(
                r#""C:\Users\me\AppData\Local\Poratake\current\poratake-gpui.exe""#,
                target
            ),
            None
        );
    }

    #[test]
    fn legacy_install_dir_requires_poratake_folder_and_binary() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("current");
        let unsafe_dir = dir.path().join("Programs");
        let safe_dir = dir.path().join("Poratake");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::create_dir_all(&unsafe_dir).unwrap();
        std::fs::create_dir_all(&safe_dir).unwrap();
        std::fs::write(unsafe_dir.join("Poratake.exe"), b"").unwrap();
        assert!(!is_safe_legacy_install_dir(&unsafe_dir, &current));
        assert!(!is_safe_legacy_install_dir(&safe_dir, &current));
        std::fs::write(safe_dir.join("Poratake.exe"), b"").unwrap();
        assert!(is_safe_legacy_install_dir(&safe_dir, &current));
        assert!(!is_safe_legacy_install_dir(&safe_dir, &safe_dir));
        assert!(!is_safe_legacy_install_dir(
            &safe_dir,
            &safe_dir.join("sub")
        ));
    }

    #[test]
    fn win32_dir_prefix_folds_unicode_and_strips_extended_prefix() {
        let prefix = normalize_win32_dir_prefix(Path::new(r"\\?\C:\Users\JÖRG\Poratake"));
        assert!(image_is_within_dir(
            r"C:\Users\jörg\Poratake\poratake-gpui.exe",
            &prefix
        ));
        assert!(!image_is_within_dir(
            r"C:\Users\jörg\Poratake2\app.exe",
            &prefix
        ));
    }
}
