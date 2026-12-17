//! Changing an adapter's IPv4 address, gateway and DNS servers, going back to DHCP, turning an adapter off, and opening the
//! classic Control Panel pages for the network.
//! The window is not elevated: `elevate` starts this exe again with `--net <ifindex> ...` through the "runas" verb (UAC asks),
//! and that copy (`helper`) runs netsh.exe with the fixed argument lists of `netsh_lines`. Nothing typed by the user reaches a
//! command line unparsed: addresses are parsed into `Ipv4Addr` first, the adapter is named by its numeric index.
use std::net::Ipv4Addr;

/// The values the prompts start from, for one adapter.
#[derive(Clone)]
pub struct Edit {
    pub name: String,
    pub index: u32,
    pub ip: Option<(Ipv4Addr, u8)>,
    pub gw: Option<Ipv4Addr>,
    pub dns: Vec<Ipv4Addr>,
    pub dhcp: bool,
}

impl crate::net::Adapter {
    pub fn edit(&self) -> Edit {
        Edit {
            name: self.name.clone(),
            index: self.index,
            ip: self.ipv4.iter().find(|(ip, _)| ip.octets()[..2] != [169, 254]).copied(),
            gw: self.gateway.iter().find_map(|g| g.parse().ok()),
            dns: self.dns.iter().filter_map(|d| d.parse().ok()).collect(),
            dhcp: self.dhcp,
        }
    }
}

impl Edit {
    /// "192.168.1.20/24" for the address prompt.
    pub fn ip_text(&self) -> String {
        self.ip.map(|(ip, p)| format!("{ip}/{p}")).unwrap_or_default()
    }
    pub fn dns_text(&self) -> String {
        self.dns.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(", ")
    }
}

/// What to change.
#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    /// Address and DNS from DHCP again.
    Dhcp,
    /// A fixed address; an empty `dns` leaves the adapter without DNS servers.
    Static { ip: Ipv4Addr, prefix: u8, gw: Option<Ipv4Addr>, dns: Vec<Ipv4Addr> },
    /// Only the DNS servers; empty: from DHCP again.
    Dns(Vec<Ipv4Addr>),
    /// Turns the adapter off (it then leaves this list: it comes back on in the classic Network Connections page).
    Disable,
}

/// The subnet mask of a prefix length.
pub fn mask(prefix: u8) -> Ipv4Addr {
    let p = prefix.min(32) as u32;
    Ipv4Addr::from(if p == 0 { 0 } else { u32::MAX << (32 - p) })
}

/// The prefix length of a subnet mask, None when its ones are not contiguous.
pub fn prefix_of(m: Ipv4Addr) -> Option<u8> {
    let v = u32::from(m);
    let p = v.leading_ones();
    (v.checked_shl(p).unwrap_or(0) == 0).then_some(p as u8)
}

/// "192.168.1.20/24", "192.168.1.20 255.255.255.0" or a bare address (then /24, what home routers use).
pub fn parse_addr(s: &str) -> Option<(Ipv4Addr, u8)> {
    let s = s.trim();
    let (ip, rest) = match s.split_once(['/', ' ']) {
        Some((a, b)) => (a.trim(), Some(b.trim())),
        None => (s, None),
    };
    let ip: Ipv4Addr = ip.parse().ok()?;
    let prefix = match rest {
        None | Some("") => 24,
        Some(r) if r.contains('.') => prefix_of(r.parse().ok()?)?,
        Some(r) => r.parse::<u8>().ok().filter(|p| (1..=32).contains(p))?,
    };
    let usable = !ip.is_unspecified() && !ip.is_broadcast() && !ip.is_multicast() && !ip.is_loopback();
    // not the network or broadcast address of its own subnet (a /31 and /32 have none)
    let host = u32::from(ip) & !u32::from(mask(prefix));
    let edge = prefix < 31 && (host == 0 || host == !u32::from(mask(prefix)));
    (usable && !edge).then_some((ip, prefix))
}

/// Why a gateway is refused.
#[derive(Debug, PartialEq)]
pub enum GwError {
    NotAnAddress,
    OtherSubnet,
}

/// Empty: no gateway. Otherwise an address inside the subnet of `ip/prefix`, and not that address itself.
pub fn parse_gw(s: &str, ip: Ipv4Addr, prefix: u8) -> Result<Option<Ipv4Addr>, GwError> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let gw: Ipv4Addr = s.parse().map_err(|_| GwError::NotAnAddress)?;
    let m = u32::from(mask(prefix));
    if gw == ip || u32::from(gw) & m != u32::from(ip) & m {
        return Err(GwError::OtherSubnet);
    }
    Ok(Some(gw))
}

/// Servers separated by commas, semicolons or spaces, at most 4; empty: none.
pub fn parse_dns(s: &str) -> Option<Vec<Ipv4Addr>> {
    let v: Vec<Ipv4Addr> = s.split([',', ';', ' ']).map(str::trim).filter(|x| !x.is_empty()).map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let mut out = vec![];
    for d in v {
        if !out.contains(&d) {
            out.push(d);
        }
    }
    (out.len() <= 4 && out.iter().all(|d| !d.is_unspecified() && !d.is_broadcast() && !d.is_multicast())).then_some(out)
}

/// The helper's arguments after `--net`.
pub fn plan_args(index: u32, plan: &Plan) -> Vec<String> {
    let mut v = vec![index.to_string()];
    match plan {
        Plan::Dhcp => v.push("dhcp".into()),
        Plan::Disable => v.push("disable".into()),
        Plan::Dns(d) => {
            v.push("dns".into());
            v.extend(d.iter().map(|x| x.to_string()));
        }
        Plan::Static { ip, prefix, gw, dns } => {
            v.push("static".into());
            v.push(format!("{ip}/{prefix}"));
            v.push(gw.map_or("-".into(), |g| g.to_string()));
            v.extend(dns.iter().map(|x| x.to_string()));
        }
    }
    v
}

/// The other direction of `plan_args`; anything unexpected is refused.
pub fn parse_plan(args: &[String]) -> Option<(u32, Plan)> {
    let index: u32 = args.first()?.parse().ok()?;
    let ips = |r: &[String]| r.iter().map(|x| x.parse().ok()).collect::<Option<Vec<Ipv4Addr>>>();
    let plan = match (args.get(1)?.as_str(), &args[2..]) {
        ("dhcp", []) => Plan::Dhcp,
        ("disable", []) => Plan::Disable,
        ("dns", r) => Plan::Dns(ips(r)?),
        ("static", [addr, gw, r @ ..]) => {
            let (ip, prefix) = parse_addr(addr)?;
            let gw = if gw == "-" { None } else { Some(gw.parse().ok()?) };
            Plan::Static { ip, prefix, gw, dns: ips(r)? }
        }
        _ => return None,
    };
    Some((index, plan))
}

fn dns_lines(i: &str, dns: &[Ipv4Addr]) -> Vec<Vec<String>> {
    let s = |x: &str| x.to_string();
    if dns.is_empty() {
        return vec![vec![s("interface"), s("ipv4"), s("set"), s("dnsservers"), format!("name={i}"), s("source=dhcp")]];
    }
    let mut out = vec![vec![s("interface"), s("ipv4"), s("set"), s("dnsservers"), format!("name={i}"), s("source=static"), format!("address={}", dns[0]), s("register=primary"), s("validate=no")]];
    for (k, d) in dns.iter().enumerate().skip(1) {
        out.push(vec![s("interface"), s("ipv4"), s("add"), s("dnsservers"), format!("name={i}"), format!("address={d}"), format!("index={}", k + 1), s("validate=no")]);
    }
    out
}

/// The netsh.exe argument lists that carry out `plan` on the interface with this index. `name` is needed only to turn an
/// adapter off (`interface set interface` takes no index); it is passed as one argument, never through a shell.
pub fn netsh_lines(index: u32, name: &str, plan: &Plan) -> Vec<Vec<String>> {
    let i = index.to_string();
    let s = |x: &str| x.to_string();
    match plan {
        Plan::Dhcp => {
            let mut v = vec![vec![s("interface"), s("ipv4"), s("set"), s("address"), format!("name={i}"), s("source=dhcp")]];
            v.extend(dns_lines(&i, &[]));
            v
        }
        Plan::Static { ip, prefix, gw, dns } => {
            let mut v = vec![vec![s("interface"), s("ipv4"), s("set"), s("address"), format!("name={i}"), s("source=static"), format!("address={ip}"), format!("mask={}", mask(*prefix)), format!("gateway={}", gw.map_or("none".into(), |g| g.to_string()))]];
            if dns.is_empty() {
                // a fixed address with no DNS: clear the servers DHCP had given
                v.push(vec![s("interface"), s("ipv4"), s("set"), s("dnsservers"), format!("name={i}"), s("source=static"), s("address=none"), s("register=primary"), s("validate=no")]);
            } else {
                v.extend(dns_lines(&i, dns));
            }
            v
        }
        Plan::Dns(d) => dns_lines(&i, d),
        Plan::Disable => vec![vec![s("interface"), s("set"), s("interface"), format!("name={name}"), s("admin=disabled")]],
    }
}

/// The elevated copy: `rust-settings --net <args>`. Runs the netsh lines in order and stops at the first failure, whose
/// text Windows gave is shown in a message box. "source=dhcp" on an adapter that already uses DHCP is not a failure.
pub fn helper(args: &[String]) -> ! {
    let Some((index, plan)) = parse_plan(args) else { std::process::exit(2) };
    let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let netsh = std::path::Path::new(&sys).join("System32").join("netsh.exe");
    // the adapter's name, read here from its index (only turning it off needs it)
    let name = crate::net::adapters().into_iter().find(|a| a.index == index).map(|a| a.name).unwrap_or_default();
    if plan == Plan::Disable && (name.is_empty() || name.contains('"')) {
        std::process::exit(2);
    }
    for line in netsh_lines(index, &name, &plan) {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new(&netsh).args(&line).creation_flags(0x0800_0000).output(); // CREATE_NO_WINDOW
        let ok = out.as_ref().is_ok_and(|o| o.status.success());
        if !ok && !line.iter().any(|a| a == "source=dhcp") {
            let text = out.map(|o| oem(&[o.stdout, o.stderr].concat())).unwrap_or_else(|e| e.to_string());
            let title = crate::sys::wide(t!("Сеть", "Network", ja: "ネットワーク", pt: "Rede", zh: "网络", es: "Red", de: "Netzwerk", fr: "Réseau", tr: "Ağ", tw: "網路"));
            let body = crate::sys::wide(&format!("netsh {}\n\n{}", line.join(" "), text.trim()));
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(std::ptr::null_mut(), body.as_ptr(), title.as_ptr(), windows_sys::Win32::UI::WindowsAndMessaging::MB_ICONERROR) };
            std::process::exit(1);
        }
    }
    std::process::exit(0)
}

/// netsh writes in the console's OEM code page.
fn oem(b: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{CP_OEMCP, MultiByteToWideChar};
    if b.is_empty() {
        return String::new();
    }
    unsafe {
        let n = MultiByteToWideChar(CP_OEMCP, 0, b.as_ptr(), b.len() as i32, std::ptr::null_mut(), 0);
        if n <= 0 {
            return String::from_utf8_lossy(b).into_owned();
        }
        let mut w = vec![0u16; n as usize];
        MultiByteToWideChar(CP_OEMCP, 0, b.as_ptr(), b.len() as i32, w.as_mut_ptr(), n);
        String::from_utf16_lossy(&w)
    }
}

/// How an elevated change ended.
pub enum Outcome {
    Done,
    /// UAC was declined or the helper could not start.
    Cancelled,
    /// netsh refused (the helper showed its text).
    Failed,
}

/// Starts the elevated helper for `plan` and waits for it on a thread; `done` runs there with the outcome.
pub fn elevate(index: u32, plan: Plan, done: impl FnOnce(Outcome) + Send + 'static) {
    std::thread::spawn(move || {
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
            UI::{
                Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
                WindowsAndMessaging::SW_HIDE,
            },
        };
        let Ok(exe) = std::env::current_exe() else { return done(Outcome::Cancelled) };
        // every argument is a number, an address or a fixed word: no quoting needed
        let params = crate::sys::wide(&format!("--net {}", plan_args(index, &plan).join(" ")));
        let (verb, file) = (crate::sys::wide("runas"), crate::sys::wide(&exe.to_string_lossy()));
        let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_NOCLOSEPROCESS;
        sei.lpVerb = verb.as_ptr();
        sei.lpFile = file.as_ptr();
        sei.lpParameters = params.as_ptr();
        sei.nShow = SW_HIDE;
        if unsafe { ShellExecuteExW(&mut sei) } == 0 || sei.hProcess.is_null() {
            return done(Outcome::Cancelled);
        }
        let mut code = 1u32;
        unsafe {
            WaitForSingleObject(sei.hProcess, INFINITE);
            GetExitCodeProcess(sei.hProcess, &mut code);
            CloseHandle(sei.hProcess);
        }
        done(if code == 0 { Outcome::Done } else { Outcome::Failed });
    });
}

/// The classic Control Panel pages: Network Connections (the adapters, ncpa.cpl) and the Network and Sharing Center.
pub fn open_panel(which: &str) -> bool {
    let mut c = std::process::Command::new("control.exe");
    match which {
        "ncpa" => c.arg("ncpa.cpl"),
        _ => c.args(["/name", "Microsoft.NetworkAndSharingCenter"]),
    };
    c.spawn().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> Ipv4Addr {
        s.parse().unwrap()
    }

    #[test]
    fn masks_and_prefixes_convert_both_ways() {
        assert_eq!(mask(24), ip("255.255.255.0"));
        assert_eq!(mask(0), ip("0.0.0.0"));
        assert_eq!(mask(32), ip("255.255.255.255"));
        assert_eq!(mask(20), ip("255.255.240.0"));
        assert_eq!(prefix_of(ip("255.255.255.0")), Some(24));
        assert_eq!(prefix_of(ip("255.255.255.255")), Some(32));
        assert_eq!(prefix_of(ip("0.0.0.0")), Some(0));
        assert_eq!(prefix_of(ip("255.0.255.0")), None);
    }

    #[test]
    fn addresses_parse_with_prefix_mask_or_alone() {
        assert_eq!(parse_addr("192.168.1.20/24"), Some((ip("192.168.1.20"), 24)));
        assert_eq!(parse_addr(" 10.0.0.5 255.255.0.0 "), Some((ip("10.0.0.5"), 16)));
        assert_eq!(parse_addr("192.168.1.20"), Some((ip("192.168.1.20"), 24)));
        assert_eq!(parse_addr("192.168.1.0/24"), None); // the network itself
        assert_eq!(parse_addr("192.168.1.255/24"), None); // its broadcast
        assert_eq!(parse_addr("192.168.1.20/33"), None);
        assert_eq!(parse_addr("192.168.1.20 255.0.255.0"), None);
        assert_eq!(parse_addr("127.0.0.1"), None);
        assert_eq!(parse_addr("hello"), None);
        assert_eq!(parse_addr(""), None);
    }

    #[test]
    fn the_gateway_must_be_in_the_subnet() {
        let a = ip("192.168.1.20");
        assert_eq!(parse_gw("", a, 24), Ok(None));
        assert_eq!(parse_gw("192.168.1.1", a, 24), Ok(Some(ip("192.168.1.1"))));
        assert_eq!(parse_gw("192.168.2.1", a, 24), Err(GwError::OtherSubnet));
        assert_eq!(parse_gw("192.168.1.20", a, 24), Err(GwError::OtherSubnet));
        assert_eq!(parse_gw("192.168.2.1", a, 16), Ok(Some(ip("192.168.2.1"))));
        assert_eq!(parse_gw("router", a, 24), Err(GwError::NotAnAddress));
    }

    #[test]
    fn dns_lists_parse_and_drop_repeats() {
        assert_eq!(parse_dns(""), Some(vec![]));
        assert_eq!(parse_dns("1.1.1.1, 8.8.8.8;1.1.1.1 9.9.9.9"), Some(vec![ip("1.1.1.1"), ip("8.8.8.8"), ip("9.9.9.9")]));
        assert_eq!(parse_dns("1.1.1.1, nope"), None);
        assert_eq!(parse_dns("1.1.1.1 1.0.0.1 8.8.8.8 8.8.4.4 9.9.9.9"), None); // more than 4
    }

    #[test]
    fn plans_survive_the_trip_through_the_helper_arguments() {
        let plans = [
            Plan::Dhcp,
            Plan::Disable,
            Plan::Dns(vec![]),
            Plan::Dns(vec![ip("1.1.1.1"), ip("8.8.8.8")]),
            Plan::Static { ip: ip("192.168.1.20"), prefix: 24, gw: Some(ip("192.168.1.1")), dns: vec![ip("1.1.1.1")] },
            Plan::Static { ip: ip("10.0.0.5"), prefix: 8, gw: None, dns: vec![] },
        ];
        for p in plans {
            let args = plan_args(12, &p);
            assert!(args.iter().all(|a| !a.contains([' ', '"'])), "{args:?}");
            assert_eq!(parse_plan(&args), Some((12, p)));
        }
        assert_eq!(parse_plan(&["x".into(), "dhcp".into()]), None);
        assert_eq!(parse_plan(&["3".into(), "dhcp".into(), "more".into()]), None);
        assert_eq!(parse_plan(&["3".into(), "static".into(), "1.2.3.4/24".into(), "-".into(), "&calc".into()]), None);
        assert_eq!(parse_plan(&["3".into(), "format".into()]), None);
    }

    #[test]
    fn netsh_gets_the_index_and_parsed_values_only() {
        let p = Plan::Static { ip: ip("192.168.1.20"), prefix: 24, gw: Some(ip("192.168.1.1")), dns: vec![ip("1.1.1.1"), ip("8.8.8.8")] };
        let l = netsh_lines(12, "Ethernet 2", &p);
        assert_eq!(l[0].join(" "), "interface ipv4 set address name=12 source=static address=192.168.1.20 mask=255.255.255.0 gateway=192.168.1.1");
        assert_eq!(l[1].join(" "), "interface ipv4 set dnsservers name=12 source=static address=1.1.1.1 register=primary validate=no");
        assert_eq!(l[2].join(" "), "interface ipv4 add dnsservers name=12 address=8.8.8.8 index=2 validate=no");
        assert_eq!(l.len(), 3);
        let d = netsh_lines(5, "Wi-Fi", &Plan::Dhcp);
        assert_eq!(d.iter().map(|x| x.join(" ")).collect::<Vec<_>>(), ["interface ipv4 set address name=5 source=dhcp", "interface ipv4 set dnsservers name=5 source=dhcp"]);
        let n = netsh_lines(5, "Wi-Fi", &Plan::Static { ip: ip("10.0.0.5"), prefix: 8, gw: None, dns: vec![] });
        assert!(n[0].join(" ").ends_with("mask=255.0.0.0 gateway=none") && n[1].join(" ").contains("address=none"));
        assert_eq!(netsh_lines(5, "Ethernet 2", &Plan::Disable)[0], ["interface", "set", "interface", "name=Ethernet 2", "admin=disabled"]); // one argument
    }
}
