//! topbar: the command-line tools the PowerShell profile block knows (rg, fd, bat, eza, zoxide), installed with winget
//! from the settings window. Opt-in: nothing here runs until the switch is turned on by hand (never at install or at
//! start), and turning it off removes nothing. The block itself (src/install/profile.ps1) asks `Get-Command` for each
//! tool, so it works with any of them missing and with tools that came from somewhere else.
use super::*;

/// (command, winget id)
const TOOLS: [(&str, &str); 5] = [("rg", "BurntSushi.ripgrep.MSVC"), ("fd", "sharkdp.fd"), ("bat", "sharkdp.bat"), ("eza", "eza-community.eza"), ("zoxide", "ajeetdsouza.zoxide")];
const FILE: &str = "topbar-shell-tools.txt"; // there = the switch is on, like the OPTS files

static RUNNING: AtomicBool = AtomicBool::new(false);
static STATUS: Mutex<Vec<String>> = Mutex::new(Vec::new()); // what the last run did, a line per row under the switch
static WND: AtomicIsize = AtomicIsize::new(0); // the settings window that shows STATUS

#[derive(Clone, Copy, PartialEq, Debug)]
enum Got {
    Had,
    New,
    Failed(i32),
}

pub(crate) fn enabled() -> bool {
    appdata_file(FILE).exists()
}

pub(crate) fn status() -> Vec<String> {
    STATUS.lock().unwrap().clone()
}

fn say(lines: Vec<String>) {
    *STATUS.lock().unwrap() = lines;
    let w = WND.load(Relaxed) as HWND;
    unsafe {
        if !w.is_null() && IsWindow(w) != 0 {
            InvalidateRect(w, null(), 0); // from the install thread: the window paints on its own
        }
    }
}

fn mark(on: bool) {
    let f = appdata_file(FILE);
    let _ = if on { std::fs::write(f, "1") } else { std::fs::remove_file(f) };
}

/// The switch in the settings window `wnd`. On: installs what is missing, in the background. Off: only forgets the
/// choice; an install that is running stops before its next tool, and nothing is uninstalled.
pub(crate) fn set(on: bool, wnd: HWND) {
    mark(on);
    WND.store(wnd as isize, Relaxed);
    if !on {
        return say(Vec::new());
    }
    if RUNNING.swap(true, Relaxed) {
        return;
    }
    thread::spawn(|| {
        let (lines, ok) = run();
        RUNNING.store(false, Relaxed);
        if !ok {
            mark(false); // off again, so that one more click tries again
        }
        say(lines.clone());
        if !lines.is_empty() {
            // the settings window may be long closed by now
            unsafe { MessageBoxW(null_mut(), wide(&lines.join("\n")).as_ptr(), wide("WinRust").as_ptr(), MB_TOPMOST | MB_SETFOREGROUND | if ok { MB_ICONINFORMATION } else { MB_ICONWARNING }) };
        }
    });
}

/// What happened, a line per kind, and whether everything wanted is there now.
fn run() -> (Vec<String>, bool) {
    let Some(winget) = winget() else {
        return (vec![t!("winget не найден. Установите «Установщик приложений» из Microsoft Store и включите ещё раз.", "winget was not found. Install App Installer from the Microsoft Store and switch this on again.").into()], false);
    };
    let (dirs, mut res) = (dirs(), Vec::new());
    for (i, &(cmd, id)) in TOOLS.iter().enumerate() {
        if !enabled() {
            return (Vec::new(), true); // switched off meanwhile: the rest is not wanted any more
        }
        let got = if on_path(&format!("{cmd}.exe"), &dirs) {
            Got::Had
        } else {
            say(vec![tf!("Устанавливается {0} ({1} из {2})…", "Installing {0} ({1} of {2})…", cmd, i + 1, TOOLS.len())]);
            let args = ["install", "--id", id, "-e", "--source", "winget", "--accept-package-agreements", "--accept-source-agreements", "--silent"];
            got(Command::new(&winget).args(args).creation_flags(NO_WINDOW).status().ok().and_then(|s| s.code()))
        };
        res.push((cmd, got));
    }
    (summary(&res), !res.iter().any(|r| matches!(r.1, Got::Failed(_))))
}

/// winget, if it answers: by name, then where its Store alias lives (for a PATH without WindowsApps).
fn winget() -> Option<PathBuf> {
    let alias = std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join(r"Microsoft\WindowsApps\winget.exe"));
    [Some(PathBuf::from("winget")), alias].into_iter().flatten().find(|w| Command::new(w).arg("--version").creation_flags(NO_WINDOW).status().is_ok_and(|s| s.success()))
}

/// Where a tool may already be: this process's PATH, and winget's own link folders, which are on the user's PATH but
/// not on ours when they were added after the bar started.
fn dirs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).filter(|d| !d.as_os_str().is_empty()).collect();
    let var = |name: &str, sub: &str| std::env::var_os(name).map(|d| PathBuf::from(d).join(sub));
    v.extend([var("LOCALAPPDATA", r"Microsoft\WinGet\Links"), var("ProgramFiles", r"WinGet\Links")].into_iter().flatten());
    v
}

/// symlink_metadata, not exists(): winget's links and the Store's aliases are reparse points that cannot always be followed.
fn on_path(exe: &str, dirs: &[PathBuf]) -> bool {
    dirs.iter().any(|d| d.join(exe).symlink_metadata().is_ok())
}

/// winget's exit code for one install. "No newer version" (0x8A15002B) and "already installed" (0x8A150061, 0x8A15010D):
/// the tool is there, only not where `on_path` looked.
fn got(code: Option<i32>) -> Got {
    match code {
        Some(0) => Got::New,
        Some(c) if matches!(c as u32, 0x8A15_002B | 0x8A15_0061 | 0x8A15_010D) => Got::Had,
        c => Got::Failed(c.unwrap_or(-1)), // -1: winget could not be started or was killed
    }
}

fn summary(res: &[(&str, Got)]) -> Vec<String> {
    let list = |want: fn(Got) -> bool| {
        let named = res.iter().filter(|r| want(r.1)).map(|&(cmd, g)| match g {
            Got::Failed(code) => format!("{cmd} (0x{:08X})", code as u32),
            _ => cmd.to_string(),
        });
        named.collect::<Vec<_>>().join(", ")
    };
    let (new, had, bad) = (list(|g| g == Got::New), list(|g| g == Got::Had), list(|g| matches!(g, Got::Failed(_))));
    let mut v = Vec::new();
    if !new.is_empty() {
        v.push(tf!("Установлено: {}. Откройте новое окно PowerShell.", "Installed: {}. Open a new PowerShell window.", new));
    }
    if !had.is_empty() {
        v.push(tf!("Уже есть: {}.", "Already there: {}.", had));
    }
    if !bad.is_empty() {
        v.push(tf!("Не удалось: {}. Включите ещё раз, чтобы повторить.", "Failed: {}. Switch it on again to retry.", bad));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winget_exit_codes() {
        assert_eq!(got(Some(0)), Got::New);
        assert_eq!(got(Some(0x8A15_002Bu32 as i32)), Got::Had, "installed, nothing newer");
        assert_eq!(got(Some(0x8A15_0061u32 as i32)), Got::Had, "already installed");
        assert_eq!(got(Some(0x8A15_0014u32 as i32)), Got::Failed(0x8A15_0014u32 as i32), "no such package");
        assert_eq!(got(None), Got::Failed(-1));
    }

    #[test]
    fn the_result_names_every_tool_once() {
        let s = summary(&[("rg", Got::New), ("fd", Got::Had), ("bat", Got::New), ("eza", Got::Failed(0x8A15_0014u32 as i32)), ("zoxide", Got::Had)]);
        assert_eq!(s, vec!["Установлено: rg, bat. Откройте новое окно PowerShell.", "Уже есть: fd, zoxide.", "Не удалось: eza (0x8A150014). Включите ещё раз, чтобы повторить."]);
        assert_eq!(summary(&[("rg", Got::Had)]), vec!["Уже есть: rg."]);
        assert!(summary(&[]).is_empty());
    }

    #[test]
    fn a_tool_is_found_in_any_folder_of_the_path() {
        let dir = std::env::temp_dir().join(format!("topbar-shelltools-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("rg.exe"), "").unwrap();
        let dirs = [PathBuf::from(r"Z:\no such folder"), dir.clone()];
        assert!(on_path("rg.exe", &dirs) && !on_path("fd.exe", &dirs) && !on_path("rg.exe", &dirs[..1]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn every_tool_of_the_profile_block_has_a_package() {
        let block = include_str!("../../../src/install/profile.ps1");
        for (cmd, id) in TOOLS {
            assert!(cmd == "fd" || block.contains(&format!("Get-Command {cmd} ")), "{cmd} is not in the profile block"); // fd is used by its own name
            assert!(id.contains('.') && !id.contains(' '));
        }
    }
}
