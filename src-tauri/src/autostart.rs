//! Start at login, for the current user only and without administrator rights.
//!
//! * Windows: a value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
//!   holding the quoted path of this executable.
//! * macOS: a LaunchAgent plist in `~/Library/LaunchAgents` that runs this
//!   executable at login. `SMAppService` would be the modern way, but it
//!   wants a signed app in /Applications; this app is neither, and may be
//!   run from anywhere.
//!
//! Whether autostart is on is read back from the system every time, never
//! remembered, so the setting cannot disagree with what will really happen.
//! A portable app gets moved: [`repair`] rewrites the registration when it
//! points somewhere other than the running executable.

use std::path::{Path, PathBuf};

/// Name of the registration: the registry value, and part of the plist name.
pub const NAME: &str = "DisplaySwitch";

fn current_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| e.to_string())
}

/// The executable registered to start at login, if any.
pub fn registered() -> Option<PathBuf> {
    platform::registered(NAME)
}

pub fn is_enabled() -> bool {
    registered().is_some()
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    if enabled {
        platform::register(NAME, &current_exe()?)
    } else {
        platform::unregister(NAME)
    }
}

/// Points an existing registration at the running executable if it points
/// elsewhere. Returns whether anything was changed.
pub fn repair() -> Result<bool, String> {
    let exe = current_exe()?;
    match registered() {
        Some(path) if path != exe => platform::register(NAME, &exe).map(|()| true),
        _ => Ok(false),
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;

    fn plist_path(name: &str) -> Result<PathBuf, String> {
        let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
        Ok(agent_path(Path::new(&home), name))
    }

    pub fn registered(name: &str) -> Option<PathBuf> {
        registered_at(&plist_path(name).ok()?)
    }

    pub fn register(name: &str, exe: &Path) -> Result<(), String> {
        register_at(&plist_path(name)?, name, exe)
    }

    pub fn unregister(name: &str) -> Result<(), String> {
        unregister_at(&plist_path(name)?)
    }

    pub fn registered_at(plist_path: &Path) -> Option<PathBuf> {
        program_in(&std::fs::read_to_string(plist_path).ok()?)
    }

    pub fn register_at(plist_path: &Path, name: &str, exe: &Path) -> Result<(), String> {
        if let Some(dir) = plist_path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(plist_path, plist(name, exe)).map_err(|e| e.to_string())
    }

    pub fn unregister_at(plist_path: &Path) -> Result<(), String> {
        match std::fs::remove_file(plist_path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }
}

/// Where the LaunchAgent for `name` lives under a home directory.
#[cfg(any(target_os = "macos", test))]
fn agent_path(home: &Path, name: &str) -> PathBuf {
    home.join("Library/LaunchAgents")
        .join(format!("dev.displayswitch.{}.plist", name.to_lowercase()))
}

#[cfg(any(target_os = "macos", test))]
fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A LaunchAgent that runs `exe` once at login. It is not kept alive: quitting
/// the app from its menu must stay quit.
#[cfg(any(target_os = "macos", test))]
fn plist(name: &str, exe: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>dev.displayswitch.{label}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{program}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>ProcessType</key>
	<string>Interactive</string>
</dict>
</plist>
"#,
        label = xml_escape(&name.to_lowercase()),
        program = xml_escape(&exe.to_string_lossy()),
    )
}

/// The program a plist written by [`plist`] runs.
#[cfg(any(target_os = "macos", test))]
fn program_in(plist: &str) -> Option<PathBuf> {
    let after = plist.split_once("<key>ProgramArguments</key>")?.1;
    let value = after.split_once("<string>")?.1.split_once("</string>")?.0;
    let unescaped = value.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
    Some(PathBuf::from(unescaped))
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ,
    };

    use super::*;

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn registered(name: &str) -> Option<PathBuf> {
        let mut buffer = vec![0u16; 2048];
        let mut bytes = (buffer.len() * 2) as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                wide(RUN_KEY).as_ptr(),
                wide(name).as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buffer.as_mut_ptr() as *mut c_void,
                &mut bytes,
            )
        };
        if status != 0 {
            return None;
        }
        let len = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
        super::path_in_command(&String::from_utf16_lossy(&buffer[..len]))
    }

    fn open_run_key() -> Result<HKEY, String> {
        let mut key: HKEY = null_mut();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(RUN_KEY).as_ptr(),
                0,
                null(),
                0,
                KEY_SET_VALUE,
                null(),
                &mut key,
                null_mut(),
            )
        };
        if status == 0 {
            Ok(key)
        } else {
            Err(format!("cannot open the Run key (error {status})"))
        }
    }

    pub fn register(name: &str, exe: &Path) -> Result<(), String> {
        let command = wide(&super::command_for(exe));
        let key = open_run_key()?;
        let status = unsafe {
            RegSetValueExW(
                key,
                wide(name).as_ptr(),
                0,
                REG_SZ,
                command.as_ptr() as *const u8,
                (command.len() * 2) as u32,
            )
        };
        unsafe { RegCloseKey(key) };
        if status == 0 {
            Ok(())
        } else {
            Err(format!("cannot write the Run value (error {status})"))
        }
    }

    pub fn unregister(name: &str) -> Result<(), String> {
        let key = open_run_key()?;
        let status = unsafe { RegDeleteValueW(key, wide(name).as_ptr()) };
        unsafe { RegCloseKey(key) };
        if status == 0 || status == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(format!("cannot delete the Run value (error {status})"))
        }
    }
}

/// The Run command for an executable: its path in quotes, so that a path
/// with spaces is not split.
#[cfg(any(windows, test))]
fn command_for(exe: &Path) -> String {
    format!("\"{}\"", exe.to_string_lossy())
}

/// The executable a Run command starts.
#[cfg(any(windows, test))]
fn path_in_command(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    let path = match command.strip_prefix('"') {
        Some(rest) => rest.split_once('"')?.0,
        None => command.split_whitespace().next()?,
    };
    (!path.is_empty()).then(|| PathBuf::from(path))
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use super::*;

    pub fn registered(_name: &str) -> Option<PathBuf> {
        None
    }

    pub fn register(_name: &str, _exe: &Path) -> Result<(), String> {
        Err("start at login is not supported on this system".into())
    }

    pub fn unregister(_name: &str) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_round_trips_awkward_paths() {
        let exe = Path::new("/Users/someone/My Apps & <Tools>/DisplaySwitch.app/Contents/MacOS/displayswitch");
        let text = plist(NAME, exe);
        assert!(text.contains("<string>dev.displayswitch.displayswitch</string>"));
        assert!(text.contains("My Apps &amp; &lt;Tools&gt;"));
        assert!(text.contains("<key>RunAtLoad</key>\n\t<true/>"));
        // Quitting from the menu must not be undone by launchd.
        assert!(!text.contains("KeepAlive"));
        assert_eq!(program_in(&text).as_deref(), Some(exe));
        assert_eq!(program_in("<plist></plist>"), None);
    }

    #[test]
    fn agent_lives_in_the_users_launch_agents() {
        assert_eq!(
            agent_path(Path::new("/Users/someone"), NAME),
            Path::new("/Users/someone/Library/LaunchAgents/dev.displayswitch.displayswitch.plist")
        );
    }

    #[test]
    fn run_command_round_trips_paths_with_spaces() {
        let exe = Path::new(r"C:\Users\Some One\Desktop\DisplaySwitch-windows-x64\displayswitch.exe");
        let command = command_for(exe);
        assert_eq!(
            command,
            r#""C:\Users\Some One\Desktop\DisplaySwitch-windows-x64\displayswitch.exe""#
        );
        assert_eq!(path_in_command(&command).as_deref(), Some(exe));
        assert_eq!(
            path_in_command(r"C:\apps\displayswitch.exe --flag").as_deref(),
            Some(Path::new(r"C:\apps\displayswitch.exe"))
        );
        assert_eq!(path_in_command("  "), None);
        assert_eq!(path_in_command("\"unterminated"), None);
    }

    /// The plist file itself, in a temporary home rather than the user's.
    #[cfg(target_os = "macos")]
    #[test]
    fn registers_and_unregisters_a_launch_agent() {
        let home = std::env::temp_dir().join(format!("displayswitch-test-{}-autostart", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let path = agent_path(&home, NAME);
        let (first, moved) = (
            Path::new("/Applications/A.app/x"),
            Path::new("/Users/me/Desktop/A.app/x"),
        );
        assert_eq!(platform::registered_at(&path), None);
        platform::register_at(&path, NAME, first).unwrap();
        assert_eq!(platform::registered_at(&path).as_deref(), Some(first));
        platform::register_at(&path, NAME, moved).unwrap();
        assert_eq!(platform::registered_at(&path).as_deref(), Some(moved));
        platform::unregister_at(&path).unwrap();
        assert!(!path.exists());
        // Removing what is not there is not an error.
        platform::unregister_at(&path).unwrap();
    }

    /// The user's real LaunchAgents folder: turn start at login on, look, and
    /// turn it off again. Changes the system, so it only runs when asked for:
    /// `cargo test -p displayswitch -- --ignored real_login_item`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "writes to the user's LaunchAgents folder"]
    fn real_login_item_round_trip() {
        assert!(!is_enabled(), "start at login is already on; not touching it");
        let home = std::env::var_os("HOME").unwrap();
        let path = agent_path(Path::new(&home), NAME);

        set_enabled(true).unwrap();
        println!(
            "registered: {}\n{}",
            path.display(),
            std::fs::read_to_string(&path).unwrap()
        );
        assert!(path.exists());
        assert_eq!(registered(), std::env::current_exe().ok());
        assert_eq!(repair(), Ok(false));

        set_enabled(false).unwrap();
        assert!(!path.exists());
        assert!(!is_enabled());
    }

    /// The real registry, under a value name of its own that is removed again.
    #[cfg(windows)]
    #[test]
    fn registers_and_unregisters_in_the_registry() {
        let name = format!("DisplaySwitchTest{}", std::process::id());
        let first = Path::new(r"C:\Program Files\Display Switch\displayswitch.exe");
        let moved = Path::new(r"D:\tools\displayswitch.exe");
        assert_eq!(platform::registered(&name), None);
        platform::register(&name, first).unwrap();
        assert_eq!(platform::registered(&name).as_deref(), Some(first));
        platform::register(&name, moved).unwrap();
        assert_eq!(platform::registered(&name).as_deref(), Some(moved));
        platform::unregister(&name).unwrap();
        assert_eq!(platform::registered(&name), None);
        // Removing what is not there is not an error.
        platform::unregister(&name).unwrap();
    }
}
