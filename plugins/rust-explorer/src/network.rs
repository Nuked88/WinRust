//! rust-explorer: the Network place in the left pane (#75). It lists the computers the shell's Network folder finds, and
//! `\\server` (a row of it, or typed in the address bar) lists that server's shared folders; `\\server\share` is an ordinary
//! folder from there on. Both are asked on a worker thread: a server that does not answer, or network discovery being off,
//! must never freeze the window. The list shows what is known at once (empty the first time) and fills in when the worker
//! posts WM_NETROWS.

use super::*;
use std::{collections::{HashMap, HashSet}, sync::{LazyLock, Mutex}, time::{Duration, Instant}};

/// The Network place's own address (a path no real folder can have: ':' is not allowed in names).
pub const NETWORK: &str = "::network";
/// worker -> window: wp = Box<PathBuf>, the listing that is ready
pub const WM_NETROWS: u32 = WM_APP + 12;
/// A listing younger than this is shown as it is; an older one is shown and asked again behind it.
const FRESH: Duration = Duration::from_secs(10);

struct Listing { rows: Vec<String>, at: Instant, denied: bool }

static CACHE: LazyLock<Mutex<HashMap<PathBuf, Listing>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static PENDING: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

pub fn label() -> &'static str {
    t!("Сеть", "Network", ja: "ネットワーク", pt: "Rede", zh: "网络", es: "Red", de: "Netzwerk", fr: "Réseau", tr: "Ağ", tw: "網路", ko: "네트워크")
}

pub fn is_network(p: &Path) -> bool { p.as_os_str() == NETWORK }

/// The Network folder as Windows and people name it: `shell:NetworkPlacesFolder`, its GUID, our own address, or "Network".
pub fn is_network_address(text: &str) -> bool {
    const GUID: &str = "{f02c1a0d-be21-4350-88b0-7367fc96ef3c}";
    let l = text.trim().trim_end_matches('\\').to_lowercase();
    l == "shell:networkplacesfolder" || l == format!("::{GUID}") || l == format!("shell:::{GUID}") || l == NETWORK
        || l == "network" || l == label().to_lowercase()
}

/// `\\server` (no share after it): the server's name. Not `\\?\...` or `\\.\...` device paths.
pub fn unc_server(p: &Path) -> Option<String> {
    let s = p.to_string_lossy();
    let rest = s.strip_prefix(r"\\")?.trim_end_matches(['\\', '/']);
    if rest.is_empty() || rest.starts_with(['?', '.']) || rest.contains(['\\', '/']) { return None; }
    Some(rest.to_string())
}

/// `\\server\share` itself (not a folder inside it): the server's name.
pub fn share_root(p: &Path) -> Option<String> {
    let s = p.to_string_lossy();
    let rest = s.strip_prefix(r"\\")?.trim_end_matches(['\\', '/']);
    if rest.starts_with(['?', '.']) { return None; }
    let (server, share) = rest.split_once(['\\', '/'])?;
    (!server.is_empty() && !share.is_empty() && !share.contains(['\\', '/'])).then(|| server.to_string())
}

/// One level up where the path's own parent does not say it: a share goes to its server, a server to Network.
pub fn up(p: &Path) -> Option<PathBuf> {
    if unc_server(p).is_some() { return Some(NETWORK.into()); }
    share_root(p).filter(|s| !is_wsl(s)).map(|server| PathBuf::from(format!(r"\\{server}")))
}

/// WSL's own pseudo servers (`\\wsl.localhost`, `\\wsl$`): not computers on the network.
pub fn is_wsl(server: &str) -> bool { server.eq_ignore_ascii_case("wsl.localhost") || server.eq_ignore_ascii_case("wsl$") }

/// The listing a path is shown from: Network itself or `\\server`; None for every other folder.
fn key(p: &Path) -> Option<PathBuf> {
    if is_network(p) { return Some(NETWORK.into()); }
    unc_server(p).map(|s| PathBuf::from(format!(r"\\{}", s.to_lowercase())))
}

/// Listed here, not read from the disk: Network and `\\server`.
pub fn is_net_view(p: &Path) -> bool { key(p).is_some() }

/// A computer in the Network folder: its parsing name is `\\NAME`. Media servers, printers and other devices are not.
pub fn computer_path(parse: &str) -> Option<String> {
    let p = parse.trim();
    unc_server(Path::new(p)).map(|_| p.trim_end_matches('\\').to_string())
}

/// A share worth a row: a folder share (not a printer or IPC$), not hidden (C$, ADMIN$, print$).
pub fn share_listed(name: &str, kind: u32) -> bool {
    const STYPE_MASK: u32 = 0xFF;
    const STYPE_DISKTREE: u32 = 0;
    const STYPE_SPECIAL: u32 = 0x8000_0000;
    kind & STYPE_MASK == STYPE_DISKTREE && kind & STYPE_SPECIAL == 0 && !name.is_empty() && !name.ends_with('$')
}

/// NetShareEnum's answers that mean "who are you?": ask for a login and try again.
pub fn needs_login(code: u32) -> bool {
    // ERROR_ACCESS_DENIED, ERROR_INVALID_PASSWORD, ERROR_NOT_AUTHENTICATED, ERROR_LOGON_FAILURE
    matches!(code, 5 | 86 | 1244 | 1326)
}

/// The rows of Network or `\\server`: (name, is folder). What is known now; a worker asks for the rest.
/// Computers are named `\\NAME` (joined onto the current folder that is the whole path), shares by their name.
pub fn rows(dir: &Path) -> Vec<(String, bool)> {
    let Some(key) = key(dir) else { return vec![] };
    let known = CACHE.lock().unwrap().get(&key).map(|l| (l.rows.clone(), l.at.elapsed() < FRESH));
    let (rows, fresh) = known.unwrap_or_default();
    if !fresh { start(key); }
    rows.into_iter().map(|n| (n, true)).collect()
}

/// The stock icon of a row of `dir`: a computer in Network, a shared folder under `\\server`.
pub fn icon(dir: &Path) -> i32 {
    use windows_sys::Win32::UI::Shell::{SHGSI_SYSICONINDEX, SHSTOCKICONINFO, SIID_SERVER, SIID_SERVERSHARE, SHGetStockIconInfo};
    let mut si: SHSTOCKICONINFO = unsafe { std::mem::zeroed() };
    si.cbSize = size_of::<SHSTOCKICONINFO>() as u32;
    let id = if is_network(dir) { SIID_SERVER } else { SIID_SERVERSHARE };
    if unsafe { SHGetStockIconInfo(id, SHGSI_SYSICONINDEX, &mut si) } >= 0 { si.iSysImageIndex } else { -1 }
}

/// Still asking for the rows of `dir` with none to show yet: the empty list shows a busy ring.
pub fn loading(dir: &Path) -> bool {
    key(dir).is_some_and(|key| PENDING.lock().unwrap().contains(&key) && CACHE.lock().unwrap().get(&key).is_none_or(|l| l.rows.is_empty()))
}

/// The status line while the list is empty: still asking, or nothing found (and why that may be).
pub fn status(dir: &Path) -> Option<String> {
    let key = key(dir)?;
    if loading(dir) {
        return Some(if is_network(dir) {
            t!("Поиск компьютеров в сети…", "Looking for computers on the network…", pt: "Procurando computadores na rede…", es: "Buscando equipos en la red…", de: "Computer im Netzwerk werden gesucht…", fr: "Recherche des ordinateurs du réseau…").into()
        } else {
            t!("Получение общих папок…", "Getting the shared folders…", pt: "Obtendo as pastas compartilhadas…", es: "Obteniendo las carpetas compartidas…", de: "Freigegebene Ordner werden abgerufen…", fr: "Lecture des dossiers partagés…").into()
        });
    }
    let empty = CACHE.lock().unwrap().get(&key).is_some_and(|l| l.rows.is_empty());
    (empty && is_network(dir)).then(|| t!("Компьютеры не найдены: возможно, сетевое обнаружение выключено. Введите \\\\сервер в адресной строке",
        "No computers found: network discovery may be off. Type \\\\server in the address bar",
        pt: "Nenhum computador encontrado: a descoberta de rede pode estar desativada. Digite \\\\servidor na barra de endereços",
        es: "No se encontraron equipos: la detección de redes puede estar desactivada. Escribe \\\\servidor en la barra de direcciones",
        de: "Keine Computer gefunden: Die Netzwerkerkennung ist vielleicht aus. \\\\Server in die Adressleiste eingeben",
        fr: "Aucun ordinateur trouvé : la découverte du réseau est peut-être désactivée. Tapez \\\\serveur dans la barre d'adresse").into())
}

/// Asks for `key`'s rows on a worker, once at a time per listing (a server that hangs does not start a thread per F5).
fn start(key: PathBuf) {
    let hwnd = ST.with(|c| c.try_borrow().map_or(ptr::null_mut(), |st| st.list));
    let hwnd = unsafe { GetParent(hwnd) } as isize;
    if hwnd == 0 || !PENDING.lock().unwrap().insert(key.clone()) { return; }
    std::thread::spawn(move || {
        let (rows, denied) = if is_network(&key) {
            (computers(), false)
        } else {
            match shares(&key.to_string_lossy()) { Ok(v) => (v, false), Err(code) => (vec![], needs_login(code)) }
        };
        CACHE.lock().unwrap().insert(key.clone(), Listing { rows, at: Instant::now(), denied });
        PENDING.lock().unwrap().remove(&key);
        let msg = Box::into_raw(Box::new(key));
        if unsafe { PostMessageW(hwnd as HWND, WM_NETROWS, msg as usize, 0) } == 0 { drop(unsafe { Box::from_raw(msg) }); }
    });
}

/// WM_NETROWS: a listing is ready. Shown if the window still is on it; a server that wants a login asks for one first.
pub unsafe fn arrived(h: HWND, wp: WPARAM) {
    let key = *unsafe { Box::from_raw(wp as *mut PathBuf) };
    if self::key(&cur_dir()).as_ref() != Some(&key) || ui::searching() { return; }
    let denied = CACHE.lock().unwrap().get_mut(&key).is_some_and(|l| std::mem::take(&mut l.denied));
    if denied && login(h, &key) { CACHE.lock().unwrap().remove(&key); } // logged in: ask again
    if ST.with_borrow(|st| st.rows.is_empty()) { ui::list_enter(); } // the computers or shares cascade in where the busy ring was
    reload(h);
    unsafe { ui::status_dirty(h) };
}

/// Windows' own login box for `\\server` (through its IPC$), as Explorer asks. Blocks while the server answers.
fn login(h: HWND, server: &Path) -> bool {
    use windows_sys::Win32::NetworkManagement::WNet::{CONNECT_INTERACTIVE, CONNECT_TEMPORARY, NETRESOURCEW, RESOURCETYPE_ANY, WNetAddConnection3W};
    let mut name = w(&format!(r"{}\IPC$", server.to_string_lossy()));
    let mut rn: NETRESOURCEW = unsafe { std::mem::zeroed() };
    rn.dwType = RESOURCETYPE_ANY;
    rn.lpRemoteName = name.as_mut_ptr();
    unsafe { WNetAddConnection3W(h as _, &rn, ptr::null(), ptr::null(), CONNECT_INTERACTIVE | CONNECT_TEMPORARY) == 0 }
}

/// The folder shares of `\\server`, or NetShareEnum's error code.
fn shares(server: &str) -> Result<Vec<String>, u32> {
    use windows_sys::Win32::{NetworkManagement::NetManagement::{MAX_PREFERRED_LENGTH, NetApiBufferFree}, Storage::FileSystem::{NetShareEnum, SHARE_INFO_1}};
    const ERROR_MORE_DATA: u32 = 234;
    let name = w(server);
    let (mut buf, mut read, mut total, mut resume) = (ptr::null_mut::<u8>(), 0u32, 0u32, 0u32);
    unsafe {
        let rc = NetShareEnum(name.as_ptr(), 1, &mut buf, MAX_PREFERRED_LENGTH, &mut read, &mut total, &mut resume);
        if rc != 0 && rc != ERROR_MORE_DATA {
            if !buf.is_null() { NetApiBufferFree(buf as _); }
            return Err(rc);
        }
        if buf.is_null() { return Ok(vec![]); }
        let items = std::slice::from_raw_parts(buf as *const SHARE_INFO_1, read as usize);
        let out = items.iter().filter(|s| !s.shi1_netname.is_null()).map(|s| (wstr(s.shi1_netname), s.shi1_type))
            .filter(|(n, kind)| share_listed(n, *kind)).map(|(n, _)| n).collect();
        NetApiBufferFree(buf as _);
        Ok(out)
    }
}

/// The computers in the shell's Network folder (what Explorer's Network shows). Empty when discovery is off.
fn computers() -> Vec<String> {
    use windows::Win32::{System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize}, UI::Shell::*};
    let mut out = vec![];
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        if let Ok(net) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_NetworkFolder, KF_FLAG_DEFAULT, None)
            && let Ok(en) = net.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems)
        {
            loop {
                let mut got = [None];
                let mut n = 0;
                if en.Next(&mut got, Some(&mut n)).is_err() || n == 0 { break; }
                let Some(it) = got[0].take() else { continue };
                let Ok(p) = it.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING) else { continue };
                let parse = p.to_string().ok();
                CoTaskMemFree(Some(p.0 as *const std::ffi::c_void));
                if let Some(c) = parse.as_deref().and_then(computer_path) && !out.iter().any(|o: &String| o.eq_ignore_ascii_case(&c)) {
                    out.push(c);
                }
            }
        }
        if init { CoUninitialize(); }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_and_shares_are_told_apart() {
        assert_eq!(unc_server(Path::new(r"\\nas")).as_deref(), Some("nas"));
        assert_eq!(unc_server(Path::new(r"\\nas\")).as_deref(), Some("nas"));
        assert_eq!(unc_server(Path::new(r"\\nas\media")), None);
        assert_eq!(unc_server(Path::new(r"\\?\C:\")), None);
        assert_eq!(unc_server(Path::new(r"\\.\pipe")), None);
        assert_eq!(unc_server(Path::new(r"\\")), None);
        assert_eq!(unc_server(Path::new(r"C:\Users")), None);
        assert_eq!(share_root(Path::new(r"\\nas\media")).as_deref(), Some("nas"));
        assert_eq!(share_root(Path::new(r"\\nas\media\")).as_deref(), Some("nas"));
        assert_eq!(share_root(Path::new(r"\\nas\media\films")), None);
        assert_eq!(share_root(Path::new(r"\\nas")), None);
        assert_eq!(share_root(Path::new(r"\\?\UNC\nas")), None);
    }

    #[test]
    fn up_goes_share_server_network() {
        assert_eq!(up(Path::new(r"\\nas\media")), Some(PathBuf::from(r"\\nas")));
        assert_eq!(up(Path::new(r"\\nas")), Some(PathBuf::from(NETWORK)));
        assert_eq!(up(Path::new(r"\\nas\media\films")), None); // its own parent says it
        assert_eq!(up(Path::new(NETWORK)), None);
        assert_eq!(up(Path::new(r"C:\")), None);
        assert_eq!(up(Path::new(r"\\wsl.localhost\Ubuntu")), None); // a distribution is not a share of a server
    }

    #[test]
    fn network_addresses() {
        for a in ["shell:NetworkPlacesFolder", "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}", "shell:::{f02c1a0d-be21-4350-88b0-7367fc96ef3c}", NETWORK, "Network"] {
            assert!(is_network_address(a), "{a}");
        }
        for a in [r"\\nas", "shell:MyComputerFolder", r"C:\Network"] { assert!(!is_network_address(a), "{a}"); }
        assert!(is_net_view(Path::new(NETWORK)) && is_net_view(Path::new(r"\\NAS")));
        assert!(!is_net_view(Path::new(r"\\nas\media")) && !is_net_view(Path::new(r"C:\")));
        assert_eq!(key(Path::new(r"\\NAS\")), key(Path::new(r"\\nas"))); // one listing whatever the case
    }

    #[test]
    #[allow(clippy::join_absolute_paths)] // the replacing join is what is tested
    fn rows_of_a_network_folder_join_to_their_path() {
        // a computer row is a whole path: joined onto the Network address it replaces it
        assert_eq!(Path::new(NETWORK).join(r"\\NAS"), PathBuf::from(r"\\NAS"));
        assert_eq!(Path::new(r"\\NAS").join("media"), PathBuf::from(r"\\NAS\media"));
    }

    #[test]
    fn only_computers_and_visible_folder_shares() {
        assert_eq!(computer_path(r"\\DESKTOP-1").as_deref(), Some(r"\\DESKTOP-1"));
        assert_eq!(computer_path(r"\\?\usb#vid_1234"), None);
        assert_eq!(computer_path("uuid:4d696e69-444c-164e"), None);
        assert_eq!(computer_path("::{208D2C60-3AEA-1069-A2D7-08002B30309D}"), None);
        assert!(share_listed("media", 0));
        assert!(!share_listed("C$", 0x8000_0000));
        assert!(!share_listed("ADMIN$", 0x8000_0000));
        assert!(!share_listed("IPC$", 0x8000_0003));
        assert!(!share_listed("Printer", 1));
        assert!(!share_listed("hidden$", 0));
        assert!(share_listed("temp", 0x4000_0000)); // a temporary share is still a folder
    }

    #[test]
    fn login_is_asked_only_for_refusals() {
        assert!(needs_login(5) && needs_login(1326));
        assert!(!needs_login(53) && !needs_login(0)); // ERROR_BAD_NETPATH: the server is not there
    }
}
