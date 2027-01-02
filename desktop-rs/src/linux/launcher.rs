//! Desktop entries: the launcher that identifies this app to portals, and the
//! optional one that starts it at login.
use super::APP;
use crate::config;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

/// Passed at login, so that only a deliberate launch opens the window.
pub const BACKGROUND: &str = "--background";

/// Quote one Exec argument using the Desktop Entry rules.
fn quoted(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            // Escaped once for the argument and again for the string value.
            '\\' => out.push_str("\\\\\\\\"),
            '"' | '`' | '$' => out.extend(["\\\\", c.encode_utf8(&mut [0; 4])]),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out + "\""
}

fn folder(variable: &str, fallback: &str) -> io::Result<PathBuf> {
    let absolute = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    absolute(variable)
        .or_else(|| Some(absolute("HOME")?.join(fallback)))
        .ok_or_else(|| io::Error::other("no home folder"))
}

fn autostart() -> io::Result<PathBuf> {
    Ok(folder("XDG_CONFIG_HOME", ".config")?
        .join("autostart")
        .join(format!("{APP}.desktop")))
}

/// The tray app, whichever of the installed programs asks.
fn program() -> io::Result<PathBuf> {
    let exe = env::current_exe()?;
    ["utterleaf", "utterleaf-rs"]
        .map(|name| exe.with_file_name(name))
        .into_iter()
        .find(|path| path.is_file())
        .ok_or_else(|| io::Error::other("the Utterleaf program is missing"))
}

fn entry(program: &Path, arguments: &str) -> io::Result<String> {
    let icon = program.with_file_name("utterleaf.png");
    let icon = match icon.to_str().filter(|_| icon.is_file()) {
        Some(path) => path.replace('\\', "\\\\"),
        None => "audio-input-microphone".into(),
    };
    let program = program
        .to_str()
        .filter(|path| !path.contains(char::is_control))
        .ok_or_else(|| io::Error::other("unusual install path"))?;
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=Utterleaf\nComment=Dictate with a shortcut, locally\n\
         Exec={}{arguments}\nIcon={icon}\nTerminal=false\nCategories=Utility;\n",
        quoted(program)
    ))
}

fn write(path: &Path, text: &str) -> io::Result<()> {
    if fs::read_to_string(path).is_ok_and(|current| current == text) {
        return Ok(());
    }
    config::atomic_write_text(path, text)
}

/// Keep both entries pointing at this copy of the app.
pub fn install() -> io::Result<()> {
    let path = folder("XDG_DATA_HOME", ".local/share")?
        .join("applications")
        .join(format!("{APP}.desktop"));
    write(&path, &entry(&program()?, "")?)?;
    if startup_enabled() {
        set_startup(true)?;
    }
    Ok(())
}

pub fn startup_enabled() -> bool {
    // Desktops switch an entry off by marking it rather than deleting it.
    const OFF: [&str; 2] = ["Hidden=true", "X-GNOME-Autostart-enabled=false"];
    autostart()
        .and_then(fs::read_to_string)
        .is_ok_and(|text| !text.lines().any(|line| OFF.contains(&line.trim())))
}

pub fn set_startup(enabled: bool) -> io::Result<()> {
    let path = autostart()?;
    if enabled {
        return write(&path, &entry(&program()?, &format!(" {BACKGROUND}"))?);
    }
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_arguments_are_escaped() {
        assert_eq!(quoted("/opt/My App/100%"), "\"/opt/My App/100%%\"");
        assert_eq!(quoted("/a$b"), "\"/a\\\\$b\"");
        let text = entry(Path::new("/opt/My App/utterleaf"), " --background").unwrap();
        assert!(text.contains("\nExec=\"/opt/My App/utterleaf\" --background\n"));
        assert!(entry(Path::new("/a\nExec=evil"), "").is_err());
    }
}
