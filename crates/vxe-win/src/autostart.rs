use std::io;
use std::path::Path;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "VXE.GPUI";
/// 旧产品名的 Run 值，启动时删除，避免继续指向已不存在的旧 exe。
const LEGACY_VALUE_NAME: &str = "设备电量";
const AUTOSTART_ARG: &str = "--tray";

fn command(exe_path: &Path) -> String {
    format!("\"{}\" {}", exe_path.display(), AUTOSTART_ARG)
}

fn run_key(access: u32) -> io::Result<RegKey> {
    RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN_KEY, access)
}

fn ensure(exe_path: &Path) -> io::Result<()> {
    let key = run_key(KEY_SET_VALUE)?;
    key.set_value(VALUE_NAME, &command(exe_path))
}

fn remove_named(name: &str) -> io::Result<()> {
    let key = match run_key(KEY_SET_VALUE) {
        Ok(key) => key,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    match key.delete_value(name) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn remove() -> io::Result<()> {
    remove_named(VALUE_NAME)
}

pub fn sync(enabled: bool, exe_path: &Path) -> io::Result<()> {
    if enabled { ensure(exe_path) } else { remove() }
}

/// 启动迁移：先删旧产品名的自启值，再按当前开关同步 VXE 自启项。
pub fn migrate(enabled: bool, exe_path: &Path) -> io::Result<()> {
    remove_named(LEGACY_VALUE_NAME)?;
    sync(enabled, exe_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_quotes_the_exe_and_passes_tray() {
        let simple = command(Path::new(r"C:\Apps\VXE\VXE.exe"));
        assert_eq!(simple, r#""C:\Apps\VXE\VXE.exe" --tray"#);
        assert!(simple.ends_with(AUTOSTART_ARG));
        // 路径里有空格时引号同样包住整条路径。
        assert_eq!(
            command(Path::new(r"C:\Program Files\VXE\VXE.exe")),
            r#""C:\Program Files\VXE\VXE.exe" --tray"#
        );
    }

    #[test]
    fn registry_names_stay_stable() {
        assert_eq!(VALUE_NAME, "VXE.GPUI");
        assert_eq!(LEGACY_VALUE_NAME, "设备电量");
        assert_eq!(RUN_KEY, r"Software\Microsoft\Windows\CurrentVersion\Run");
    }
}
