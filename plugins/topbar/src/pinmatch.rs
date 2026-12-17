//! Which pin a window belongs to: the rule that puts a window on a pinned button, kept apart from the Win32 code so it
//! also compiles and tests on the host (`rustc --test plugins/topbar/src/pinmatch.rs`). Also which arguments of a running
//! process a pin keeps, and how a pin's arguments pick its windows (#79).

/// One pin of the window's executable: its index in the bar's pin list and the AppUserModelID its shortcut carries
/// (lower-case, "" when it has none).
pub(crate) type PinKey<'a> = (usize, &'a str);

/// The pin a window belongs to, if any. `pins` are the pins of the window's executable in bar order; `claimed` remembers
/// which AUMID-less pins already stand for a window's AppUserModelID in this pass.
pub(crate) fn pick_pin(pins: &[PinKey], claimed: &mut Vec<(usize, String)>, id: &str) -> Option<usize> {
    if let Some((i, _)) = pins.iter().find(|(_, a)| !id.is_empty() && *a == id) {
        return Some(*i);
    }
    if id.is_empty() {
        return pins.iter().find(|(_, a)| a.is_empty()).map(|(i, _)| *i);
    }
    // A pin without an AppUserModelID cannot tell web apps apart: it stands for one of them only, and the next
    // different one gets its own button instead of joining it (#508).
    if let Some((i, _)) = claimed.iter().find(|(_, a)| a == id) {
        return Some(*i);
    }
    let free = pins.iter().find(|(i, a)| a.is_empty() && !claimed.iter().any(|(c, _)| c == i)).map(|(i, _)| *i)?;
    claimed.push((free, id.to_string()));
    Some(free)
}

/// One pin of the window's executable with its shortcut's arguments: (index, AppUserModelID lower-case, arguments).
pub(crate) type ArgPin<'a> = (usize, &'a str, &'a str);

/// `pick_pin` that also looks at the arguments the window's process was started with (#79): two pins of one browser
/// with `--profile-directory="Profile 1"` and `--profile-directory=Default` are two buttons, each with its windows.
/// An exact AppUserModelID still wins. Then, in this order: the pins whose arguments the process carries (the one with
/// the most words first), the pins without arguments, the pins whose arguments the process neither carries nor
/// contradicts. A pin whose `--name=value` switch the process has with another value never takes the window.
/// Chromium runs every profile in one process, so the command line is only a hint: a process that says nothing about a
/// switch (started plain, or a profile opened from inside the browser) can still join such a pin.
pub(crate) fn pick_pin_args(pins: &[ArgPin], claimed: &mut Vec<(usize, String)>, id: &str, proc: &str) -> Option<usize> {
    if let Some((i, _, _)) = pins.iter().find(|(_, a, _)| !id.is_empty() && *a == id) {
        return Some(*i);
    }
    let fits: Vec<Fit> = pins.iter().map(|p| args_fit(p.2, proc)).collect();
    let mut carries: Vec<(usize, &ArgPin)> = pins.iter().enumerate().filter(|(k, _)| fits[*k] == Fit::Carries).collect();
    carries.sort_by_key(|(_, p)| std::cmp::Reverse(split_args(p.2).len())); // stable: ties keep the bar order
    let plain = pins.iter().filter(|p| p.2.trim().is_empty());
    let silent = pins.iter().enumerate().filter(|(k, p)| fits[*k] == Fit::Silent && !p.2.trim().is_empty()).map(|x| x.1);
    let keys: Vec<PinKey> = carries.into_iter().map(|x| x.1).chain(plain).chain(silent).map(|p| (p.0, p.1)).collect();
    pick_pin(&keys, claimed, id)
}

/// How a pin's arguments relate to the arguments of a running process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fit {
    /// The pin has arguments and the process carries every word of them.
    Carries,
    /// The pin has no arguments, or the process does not say (it lacks some words but contradicts none).
    Silent,
    /// The pin has a `--name=value` switch the process has with another value: another profile.
    Conflicts,
}

/// See `Fit`. Words are compared case-insensitively, after the quotes are gone.
pub(crate) fn args_fit(pin: &str, proc: &str) -> Fit {
    let low = |s: &str| split_args(s).into_iter().map(|w| w.to_lowercase()).collect::<Vec<_>>();
    let (pin, proc) = (low(pin), low(proc));
    if pin.is_empty() {
        return Fit::Silent;
    }
    if pin.iter().all(|w| proc.contains(w)) {
        return Fit::Carries;
    }
    let switch = |w: &str| w.starts_with('-').then(|| w.split_once('=')).flatten().map(|(k, v)| (k.to_string(), v.to_string()));
    let theirs: Vec<(String, String)> = proc.iter().filter_map(|w| switch(w.as_str())).collect();
    let clash = pin.iter().filter_map(|w| switch(w.as_str())).any(|(k, v)| theirs.iter().any(|(tk, tv)| *tk == k && *tv != v));
    if clash { Fit::Conflicts } else { Fit::Silent }
}

/// The words of the argument part of a command line, split the way `CommandLineToArgvW` does: blanks part words, double
/// quotes group them and are dropped, 2n backslashes before a quote are n backslashes, 2n+1 are n and a literal quote.
pub(crate) fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut any) = (false, false);
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let mut n = 1;
                while chars.peek() == Some(&'\\') { chars.next(); n += 1; }
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push_str(&"\\".repeat(n / 2));
                    if n % 2 == 1 { cur.push('"'); } else { quoted = !quoted; }
                } else {
                    cur.push_str(&"\\".repeat(n));
                }
                any = true;
            }
            '"' => { quoted = !quoted; any = true; }
            c if c.is_whitespace() && !quoted => {
                if any { out.push(std::mem::take(&mut cur)); any = false; }
            }
            c => { cur.push(c); any = true; }
        }
    }
    if any { out.push(cur); }
    out
}

/// Words back into a command line: a word with a blank gets quotes, around the value only for a `--name=value` switch
/// (`--profile-directory="Profile 1"`, the way browsers write their own shortcuts).
pub(crate) fn join_args(words: &[String]) -> String {
    let quote = |w: &str| {
        let w = w.replace('"', "\\\"");
        if !w.is_empty() && !w.contains(char::is_whitespace) {
            return w;
        }
        match w.split_once('=').filter(|(k, _)| w.starts_with('-') && !k.contains(char::is_whitespace)) {
            Some((k, v)) => format!("{k}=\"{v}\""),
            None => format!("\"{w}\""),
        }
    };
    words.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" ")
}

/// A switch of a helper process (Chromium / Electron renderer, GPU and utility processes, crash reporters): such a
/// process is never an app of its own, so its arguments are never pinned.
const HELPER: [&str; 3] = ["--type=", "--crashpad-handler", "--monitor-self"];

/// Words about one start rather than about what the app is: dropped from a pin. A word is either the whole switch or
/// the prefix of `name=value` / `name:value`. Kept short on purpose: anything not listed here stays.
const VOLATILE: [&str; 10] = [
    "--flag-switches-begin", "--flag-switches-end", "--restore-last-session", "--no-startup-window", "--from-installer",
    "--launch-time-ticks=", "--startup-launch-id=", "/prefetch:", "-embedding", "-servername:",
];

/// The arguments of a running process worth keeping on a pin made from its window (#79), "" when there are none or the
/// process is a helper. Conservative: only what is clearly about this one start goes:
/// - `--single-argument` (how Chromium passes the URL or file it was opened with) and `--` with everything after them;
/// - URLs (`scheme://...`, `file:`) and absolute file paths that do not follow a bare switch (a file opened this time;
///   `-profile C:\p` keeps its path);
/// - a word that is just the exe's own path (some apps repeat it);
/// - the `VOLATILE` switches.
///
/// Everything else (profiles, app ids, `-P name`) stays in its order.
pub(crate) fn pin_args(exe: &str, raw: &str) -> String {
    let words = split_args(raw);
    if words.iter().any(|w| { let w = w.to_lowercase(); HELPER.iter().any(|h| w.starts_with(h)) }) {
        return String::new();
    }
    let path = |w: &str| {
        let b = w.as_bytes();
        w.starts_with(r"\\") || (b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
    };
    let mut kept: Vec<String> = Vec::new();
    for w in words {
        let low = w.to_lowercase();
        if low == "--single-argument" || low == "--" {
            break;
        }
        let volatile = VOLATILE.iter().any(|v| low == v.trim_end_matches(['=', ':']) || (v.ends_with(['=', ':']) && low.starts_with(v)));
        let url = low.contains("://") || low.starts_with("file:");
        let after_switch = kept.last().is_some_and(|k| k.starts_with('-') && !k.contains('='));
        let own_exe = !exe.is_empty() && low == exe.to_lowercase();
        if volatile || url || own_exe || (path(&w) && !after_switch) || w.is_empty() {
            continue;
        }
        kept.push(w);
    }
    join_args(&kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two web apps of one browser, neither pin carrying an AppUserModelID: each window must get a button of its own
    /// instead of both collapsing into the first pin (#508).
    #[test]
    fn web_apps_of_one_browser_do_not_share_a_pin() {
        let pins = [(0, ""), (1, "")];
        let mut claimed = Vec::new();
        assert_eq!(pick_pin(&pins, &mut claimed, "brave_webapp_a"), Some(0));
        assert_eq!(pick_pin(&pins, &mut claimed, "brave_webapp_b"), Some(1));
    }

    /// One pin cannot stand for two different web apps: the second one stays a button of its own.
    #[test]
    fn one_pin_takes_only_one_unknown_web_app() {
        let pins = [(0, "")];
        let mut claimed = Vec::new();
        assert_eq!(pick_pin(&pins, &mut claimed, "webapp_a"), Some(0));
        assert_eq!(pick_pin(&pins, &mut claimed, "webapp_b"), None);
    }

    /// Several windows of the same web app stay together on the pin they already claimed.
    #[test]
    fn windows_of_the_same_web_app_share_their_pin() {
        let pins = [(0, ""), (1, "")];
        let mut claimed = Vec::new();
        assert_eq!(pick_pin(&pins, &mut claimed, "webapp_a"), Some(0));
        assert_eq!(pick_pin(&pins, &mut claimed, "webapp_a"), Some(0));
    }

    /// A pin that carries the window's own AppUserModelID still wins, AUMID-less pins or not.
    #[test]
    fn an_exact_app_id_still_wins() {
        let pins = [(0, ""), (1, "exact")];
        let mut claimed = Vec::new();
        assert_eq!(pick_pin(&pins, &mut claimed, "exact"), Some(1));
    }

    /// Windows without an AppUserModelID keep grouping on the first AUMID-less pin: two Notepad windows, one button.
    #[test]
    fn windows_without_an_app_id_keep_grouping() {
        let pins = [(0, "")];
        let mut claimed = Vec::new();
        assert_eq!(pick_pin(&pins, &mut claimed, ""), Some(0));
        assert_eq!(pick_pin(&pins, &mut claimed, ""), Some(0));
    }

    /// A pin that belongs to another app is never taken by a window with an AppUserModelID.
    #[test]
    fn a_pin_with_another_app_id_never_takes_it() {
        let pins = [(0, "other")];
        let mut claimed = Vec::new();
        assert_eq!(pick_pin(&pins, &mut claimed, "mine"), None);
    }

    /// Two profiles of one browser, both pinned: each window goes to the pin of its own profile (#79).
    #[test]
    fn browser_profiles_keep_their_own_pins() {
        let pins = [(0, "", "--profile-directory=Default"), (1, "", "--profile-directory=\"Profile 1\"")];
        let mut claimed = Vec::new();
        assert_eq!(pick_pin_args(&pins, &mut claimed, "", "--profile-directory=\"Profile 1\""), Some(1));
        assert_eq!(pick_pin_args(&pins, &mut claimed, "", "--profile-directory=Default --flag-switches-begin"), Some(0));
    }

    /// A process of another profile never joins a pin of this one; it stays a button of its own.
    #[test]
    fn another_profile_does_not_join_the_pin() {
        let pins = [(0, "", "--profile-directory=\"Profile 1\"")];
        assert_eq!(pick_pin_args(&pins, &mut Vec::new(), "", "--profile-directory=\"Profile 2\""), None);
    }

    /// A process started without arguments prefers the pin without arguments, and still joins a profile pin when that
    /// is the only one (Chromium opens every profile in one process).
    #[test]
    fn a_plain_process_prefers_a_plain_pin() {
        let pins = [(0, "", "--profile-directory=\"Profile 1\""), (1, "", "")];
        assert_eq!(pick_pin_args(&pins, &mut Vec::new(), "", ""), Some(1));
        let only = [(0, "", "--profile-directory=\"Profile 1\"")];
        assert_eq!(pick_pin_args(&only, &mut Vec::new(), "", ""), Some(0));
    }

    /// The AppUserModelID still wins over the arguments (#132).
    #[test]
    fn the_app_id_wins_over_the_arguments() {
        let pins = [(0, "", "--profile-directory=Default"), (1, "chrome.profile1", "")];
        assert_eq!(pick_pin_args(&pins, &mut Vec::new(), "chrome.profile1", "--profile-directory=Default"), Some(1));
    }

    /// The most specific pin the process carries wins over a shorter one.
    #[test]
    fn the_most_specific_pin_wins() {
        let pins = [(0, "", "--profile-directory=Default"), (1, "", "--profile-directory=Default --app-id=abc")];
        assert_eq!(pick_pin_args(&pins, &mut Vec::new(), "", "--profile-directory=Default --app-id=abc"), Some(1));
    }

    /// Web apps with an AppUserModelID still claim a pin each, arguments or not (#508).
    #[test]
    fn web_apps_still_claim_one_pin_each() {
        let pins = [(0, "", "--profile-directory=Default")];
        let mut claimed = Vec::new();
        assert_eq!(pick_pin_args(&pins, &mut claimed, "webapp_a", "--profile-directory=Default"), Some(0));
        assert_eq!(pick_pin_args(&pins, &mut claimed, "webapp_b", "--profile-directory=Default"), None);
    }

    #[test]
    fn fits() {
        assert_eq!(args_fit("", "--x"), Fit::Silent);
        assert_eq!(args_fit("--Profile-Directory=Default", "--profile-directory=default"), Fit::Carries);
        assert_eq!(args_fit("--profile-directory=Default", ""), Fit::Silent);
        assert_eq!(args_fit("--profile-directory=Default", "--profile-directory=Other"), Fit::Conflicts);
        assert_eq!(args_fit(r"C:\project", r"D:\other"), Fit::Silent);
    }

    #[test]
    fn splits_like_windows() {
        assert_eq!(split_args(r#"--profile-directory="Profile 1"  -a"#), ["--profile-directory=Profile 1", "-a"]);
        assert_eq!(split_args(r#""C:\dir\\" x"#), [r"C:\dir\", "x"]);
        assert_eq!(split_args(r#"a\"b"#), [r#"a"b"#]);
        assert_eq!(split_args(r#""""#), [""]);
        assert!(split_args("   ").is_empty());
    }

    #[test]
    fn joins_with_quotes_where_needed() {
        let w = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(join_args(&w(&["--profile-directory=Profile 1", "-a"])), r#"--profile-directory="Profile 1" -a"#);
        assert_eq!(join_args(&w(&["two words"])), r#""two words""#);
        let back = join_args(&w(&["--profile-directory=Profile 1", "x y"]));
        assert_eq!(split_args(&back), ["--profile-directory=Profile 1", "x y"]);
    }

    /// What a pin made from a running window keeps (#79).
    #[test]
    fn pin_args_keep_what_identifies_the_app() {
        let chrome = r"c:\program files\google\chrome\application\chrome.exe";
        assert_eq!(pin_args(chrome, r#"--profile-directory="Profile 1" --flag-switches-begin --flag-switches-end"#), r#"--profile-directory="Profile 1""#);
        assert_eq!(pin_args(chrome, r#"--profile-directory=Default --single-argument https://example.com/a b"#), "--profile-directory=Default");
        assert_eq!(pin_args(chrome, "--type=renderer --profile-directory=Default"), "");
        assert_eq!(pin_args(chrome, "https://example.com --new-window"), "--new-window");
        assert_eq!(pin_args(chrome, r#""C:\Program Files\Google\Chrome\Application\chrome.exe" --app-id=abc"#), "--app-id=abc");
        assert_eq!(pin_args(r"c:\windows\notepad.exe", r"C:\Users\a\notes.txt"), "");
        assert_eq!(pin_args(r"c:\firefox\firefox.exe", r#"-profile "C:\Users\a\ff work" -P work"#), r#"-profile "C:\Users\a\ff work" -P work"#);
        assert_eq!(pin_args("x.exe", "/prefetch:1 -Embedding -ServerName:App.X --launch-time-ticks=123"), "");
        assert_eq!(pin_args("x.exe", "--keep -- a.txt"), "--keep");
    }
}
