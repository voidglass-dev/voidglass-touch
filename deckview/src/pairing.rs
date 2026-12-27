//! Tablet pairing display: which LAN address to show, and the QR code
//! that opens it. Address ranking reuses the strict tiers learned from
//! real-device QR failures in the MIT Voidglass bridge (22 Dec 2026):
//! a VPN/virtual adapter must never be recommended while a physical LAN
//! address exists, whatever holds the default gateway, because a tablet
//! on home Wi-Fi cannot reach the tunnel address.

use std::net::{IpAddr, Ipv4Addr};

/// One address the deck can be reached at, with ranking context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub ip: IpAddr,
    pub interface: String,
    /// Point-to-point interface (tunnels report this on Windows/Linux).
    pub point_to_point: bool,
    /// Explicit --host choice: the operator's word wins.
    pub configured: bool,
}

impl Candidate {
    pub fn url(&self, port: u16) -> String {
        match self.ip {
            IpAddr::V4(ip) => format!("http://{ip}:{port}/"),
            IpAddr::V6(ip) => format!("http://[{ip}]:{port}/"),
        }
    }
    pub fn label(&self) -> String {
        let kind = if self.ip.is_loopback() {
            "this PC only"
        } else if is_virtual(self) {
            "virtual/VPN — a device on Wi-Fi usually cannot reach this"
        } else if is_private(&self.ip) {
            "home network"
        } else {
            "network"
        };
        if self.interface.is_empty() {
            format!("{} ({kind})", self.ip)
        } else {
            format!("{} — {} ({kind})", self.ip, self.interface)
        }
    }
    /// QR-eligible: reachable from another device in principle.
    /// Loopback and link-local never get the QR.
    pub fn qr_eligible(&self) -> bool {
        !self.ip.is_loopback() && !is_link_local(&self.ip) && !self.ip.is_unspecified()
    }
}

fn is_private(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private(),
        IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00) == 0xfc00,
    }
}

fn is_link_local(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

fn is_cgnat(v4: &Ipv4Addr) -> bool {
    let o = v4.octets();
    o[0] == 100 && (64..=127).contains(&o[1])
}

pub fn is_virtual(c: &Candidate) -> bool {
    c.point_to_point || is_virtual_interface_name(&c.interface)
}

/// Strict tiers, lower is better (ported from the MIT bridge):
/// physical private IPv4 (192.168, then 172.16/12, then 10/8) 10-14,
/// physical public IPv4 40, CGNAT 55, unique-local IPv6 58, global
/// IPv6 60, virtual/VPN every class 65-74, link-local 80, loopback 90.
/// No gateway bonus: a VPN holding the default route is exactly the
/// failure this ranking exists to prevent.
pub fn score(c: &Candidate) -> i32 {
    if c.ip.is_loopback() {
        return 90;
    }
    if is_link_local(&c.ip) {
        return 80;
    }
    if c.configured {
        return -100;
    }
    if is_virtual(c) {
        return match c.ip {
            IpAddr::V4(v4) if v4.is_private() => 65,
            IpAddr::V4(v4) if !is_cgnat(&v4) => 68,
            IpAddr::V4(_) => 70,
            IpAddr::V6(_) if is_private(&c.ip) => 72,
            IpAddr::V6(_) => 74,
        };
    }
    match c.ip {
        IpAddr::V4(v4) => {
            if v4.is_private() {
                let o = v4.octets();
                if o[0] == 192 && o[1] == 168 {
                    10
                } else if o[0] == 172 && (16..=31).contains(&o[1]) {
                    12
                } else {
                    14
                }
            } else if is_cgnat(&v4) {
                55
            } else {
                40
            }
        }
        IpAddr::V6(_) => {
            if is_private(&c.ip) {
                58
            } else {
                60
            }
        }
    }
}

/// Rank best-first, de-duplicated by address keeping the better context.
pub fn rank(mut candidates: Vec<Candidate>) -> Vec<Candidate> {
    candidates.sort_by_key(score);
    let mut seen = std::collections::HashSet::new();
    candidates.retain(|c| seen.insert(c.ip));
    candidates
}

/// The address the QR code and headline URL use: best QR-eligible.
pub fn recommended(candidates: &[Candidate]) -> Option<&Candidate> {
    candidates.iter().find(|c| c.qr_eligible())
}

/// Candidates for a bind host/port. An explicit non-wildcard host is
/// the only candidate. A wildcard bind expands to real interface
/// addresses (IPv4 only for 0.0.0.0, matching what actually listens).
pub fn candidates_for(host: &str, _port: u16) -> Vec<Candidate> {
    let parsed: Option<IpAddr> = host.parse().ok();
    match parsed {
        Some(ip) if !ip.is_unspecified() => vec![Candidate {
            ip,
            interface: String::new(),
            point_to_point: false,
            configured: true,
        }],
        Some(wildcard) => {
            let ipv4_only = wildcard.is_ipv4();
            let mut out = Vec::new();
            if let Ok(ifaces) = if_addrs::get_if_addrs() {
                for iface in ifaces {
                    if !iface.is_oper_up() {
                        continue;
                    }
                    let ip = iface.ip();
                    if ip.is_unspecified() || ip.is_multicast() {
                        continue;
                    }
                    if ipv4_only && ip.is_ipv6() {
                        continue;
                    }
                    out.push(Candidate {
                        ip,
                        interface: iface.name.clone(),
                        point_to_point: iface.is_p2p(),
                        configured: false,
                    });
                }
            }
            if out.is_empty() {
                out.push(Candidate {
                    ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    interface: String::new(),
                    point_to_point: false,
                    configured: false,
                });
            }
            rank(out)
        }
        // Hostname bind: show it as configured; never invent addresses.
        None => Vec::new(),
    }
}

/// Pairing URL for the QR code. The code rides in the fragment, which
/// browsers never send to the server, so it cannot land in server logs;
/// the page clears the fragment from the address bar/history entry as
/// soon as it reads it. The code is one-time and expires in 10 minutes.
pub fn pairing_url(candidate: &Candidate, port: u16, code: &str) -> String {
    format!("{}#pair={code}", candidate.url(port))
}

/// QR modules as rows of '1'/'0', quiet zone included, for the admin
/// page to draw. None if the text cannot fit a QR code.
pub fn qr_rows(text: &str) -> Option<Vec<String>> {
    let qr = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).ok()?;
    let size = qr.size();
    let quiet = 4;
    let mut rows = Vec::new();
    for y in -quiet..size + quiet {
        let mut row = String::new();
        for x in -quiet..size + quiet {
            row.push(if qr.get_module(x, y) { '1' } else { '0' });
        }
        rows.push(row);
    }
    Some(rows)
}

/// The QR code as console text, two module rows per character row.
pub fn qr_console(text: &str) -> Option<String> {
    let rows = qr_rows(text)?;
    let mut out = String::new();
    for pair in rows.chunks(2) {
        let top: Vec<char> = pair[0].chars().collect();
        let bottom: Vec<char> = pair.get(1).map(|r| r.chars().collect()).unwrap_or_default();
        for (i, t) in top.iter().enumerate() {
            let b = bottom.get(i).copied().unwrap_or('0');
            out.push(match (*t, b) {
                ('1', '1') => '█',
                ('1', _) => '▀',
                (_, '1') => '▄',
                _ => ' ',
            });
        }
        out.push('\n');
    }
    Some(out)
}

/// Only ever hand an internally generated http(s) URL to the OS.
/// ShellExecute can launch local files/programs, so reject every other
/// scheme and anything that could truncate or split the URL.
fn validate_open_url(url: &str) -> Result<(), String> {
    if !(url.starts_with("http://") || url.starts_with("https://"))
        || url.chars().any(|c| c <= ' ' || c == '"' || c == '\0')
    {
        return Err("refusing to open a non-http(s) or malformed URL".to_owned());
    }
    Ok(())
}

/// Open the local page in the default browser.
///
/// Windows must not use `explorer.exe <url>`: on the tester's packaged build
/// (19f218c) Explorer treated the pairing URL as a path and opened
/// Documents instead of dispatching the http protocol handler. It
/// also reports spawn success even when it does that. `cmd /c start`
/// would add shell parsing (`&`, `%VAR%`, quoting) for no benefit.
/// ShellExecuteW hands the whole URL, fragment included, directly to
/// the registered http handler and returns a real error code.
pub fn open_browser(url: &str) -> Result<(), String> {
    validate_open_url(url)?;
    #[cfg(windows)]
    {
        open_browser_windows(url)
    }
    #[cfg(not(windows))]
    {
        let program = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        let mut child = std::process::Command::new(program)
            .arg(url)
            .spawn()
            .map_err(|error| format!("{program}: {error}"))?;
        // Reap the opener instead of leaving a zombie; some xdg-open
        // setups stay attached to the browser, so wait off-thread and
        // only claim the opener started, not that it succeeded.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

#[cfg(windows)]
fn open_browser_windows(url: &str) -> Result<(), String> {
    use std::sync::mpsc;
    use std::time::Duration;

    // Microsoft: COM should be initialized (STA) before ShellExecute,
    // because it can delegate to shell extensions. Do that on a fresh
    // dedicated thread, never a Tokio worker whose apartment state is
    // unknown. Bound the wait so a wedged shell handler cannot stall
    // server startup forever; the printed link remains the fallback.
    let url = url.to_owned();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("voidglass-open-browser".to_owned())
        .spawn(move || {
            let _ = tx.send(shell_execute_open(&url));
        })
        .map_err(|error| format!("could not start browser opener thread: {error}"))?;
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            Err("timed out waiting for Windows to open the browser".to_owned())
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err("browser opener thread stopped unexpectedly".to_owned())
        }
    }
}

#[cfg(windows)]
fn shell_execute_open(url: &str) -> Result<(), String> {
    use std::ffi::c_void;
    use std::ptr;

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, co_init: u32) -> i32;
        fn CoUninitialize();
    }
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show_cmd: i32,
        ) -> isize;
    }

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const SW_SHOWNORMAL: i32 = 1;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    // SAFETY: null reserved pointer is documented for CoInitializeEx.
    let com = unsafe {
        CoInitializeEx(
            ptr::null_mut(),
            COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
        )
    };
    // S_OK (0) and S_FALSE (1, already initialized) both require a
    // balancing CoUninitialize. Any other HRESULT is a real failure.
    if com < 0 {
        return Err(format!("CoInitializeEx failed (HRESULT 0x{com:08x})"));
    }

    let operation = wide("open");
    let file = wide(url);
    // SAFETY: both buffers are NUL-terminated UTF-16 and live across
    // the call; null hwnd/parameters/directory are documented valid.
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            operation.as_ptr(),
            file.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // SAFETY: balances the successful CoInitializeEx above, on this
    // same dedicated thread.
    unsafe { CoUninitialize() };

    // Documented convention: > 32 is success; <= 32 is an SE_ERR_*
    // or Win32 error code, not a real HINSTANCE.
    if result > 32 {
        Ok(())
    } else {
        let name = match result {
            0 => "SE_ERR_OOM",
            2 => "SE_ERR_FNF",
            3 => "SE_ERR_PNF",
            5 => "SE_ERR_ACCESSDENIED",
            8 => "SE_ERR_OOM",
            11 => "SE_ERR_BAD_FORMAT",
            26 => "SE_ERR_SHARE",
            27 => "SE_ERR_ASSOCINCOMPLETE",
            28 => "SE_ERR_DDETIMEOUT",
            29 => "SE_ERR_DDEFAIL",
            30 => "SE_ERR_DDEBUSY",
            31 => "SE_ERR_NOASSOC",
            32 => "SE_ERR_DLLNOTFOUND",
            _ => "unknown",
        };
        Err(format!("ShellExecuteW failed with code {result} ({name})"))
    }
}

/// Virtual/VPN/VM adapter names a tablet on the LAN cannot reach.
/// Substring markers are names no physical adapter carries; short or
/// ambiguous markers match whole tokens (with numbered/prefix forms)
/// so "Olympia Ethernet" and "Piano" stay physical. A renamed VPN
/// adapter no rule recognises is treated as physical — the console
/// lists every candidate with its label so the user can choose.
pub fn is_virtual_interface_name(name: &str) -> bool {
    let name = name.trim().to_lowercase();
    if name.is_empty() {
        return false;
    }
    const SUBSTRING: &[&str] = &[
        "vpn", "virtual", "hyper-v", "vethernet", "vmware", "virtualbox", "vbox",
        "wsl", "docker", "tailscale", "wireguard", "openvpn", "tap-", "tap ",
        "tunnel", "zerotier", "hamachi", "mullvad", "proton", "anyconnect",
        "globalprotect", "fortinet", "forticlient", "checkpoint", "check point",
        "sonicwall", "loopback pseudo", "veth", "utun", "ppp", "bluetooth",
        "parallels", "npcap", "km-test", "awdl", "wi-fi direct",
        "local area connection*", "virbr", "vmnet", "br-",
        "private internet access", "surfshark", "ipvanish", "cyberghost",
        "windscribe", "hide.me", "shadowsocks", "softether", "openconnect",
        "netbird", "headscale", "radmin", "anydesk", "teamviewer", "cisco",
        "juniper", "ivanti", "zscaler", "cloudflare", "wintun", "amnezia",
        "hiddify", "sing-box", "singbox", "v2ray", "psiphon", "hotspot shield",
        "l2tp", "pptp", "sstp", "ikev2", "ipsec", "mihomo", "adguard",
        "torguard", "astrill", "keepsolid", "nekoray", "nordlayer", "twingate",
        "netskope", "sophos", "barracuda", "watchguard", "firezone", "netmaker",
    ];
    if SUBSTRING.iter().any(|m| name.contains(m)) {
        return true;
    }
    let tokens: Vec<&str> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let physical_medium = name.contains("wi-fi")
        || name.contains("local area connection")
        || tokens.iter().any(|t| matches!(*t, "ethernet" | "wifi" | "wlan"));
    // (marker, prefix-match, medium-guarded, English words that stay physical)
    const TOKEN: &[(&str, bool, bool, &[&str])] = &[
        ("clash", true, false, &[]),
        ("outline", true, false, &[]),
        ("nebula", true, false, &[]),
        ("xray", true, false, &[]),
        ("trojan", true, false, &[]),
        ("hideme", true, false, &[]),
        ("ocserv", true, false, &[]),
        ("wgcf", true, false, &[]),
        ("hma", true, false, &[]),
        ("pia", true, false, &["piano", "piazza"]),
        ("warp", true, false, &["warped", "warping", "warpath", "warplane"]),
        ("tinc", true, false, &["tincture"]),
        ("nord", true, false, &["nordic"]),
        ("pulse", true, true, &["pulsing"]),
        ("f5", true, true, &[]),
        ("cni", true, false, &[]),
        ("flannel", true, true, &[]),
        ("calico", true, true, &[]),
        ("podman", true, false, &[]),
        ("meta", false, true, &[]),
        ("surge", false, true, &[]),
        ("stash", false, true, &[]),
        ("lantern", false, true, &[]),
        ("prisma", false, true, &[]),
        ("tun", true, true, &["tuna", "tunnel"]), // tunnel caught above
        ("tap", false, true, &[]),
        ("wg", true, true, &[]),
    ];
    for token in &tokens {
        for (marker, prefix, medium_guard, english) in TOKEN {
            if english.contains(token) {
                continue;
            }
            if *medium_guard && physical_medium {
                continue;
            }
            if token == marker {
                return true;
            }
            // Numbered form: marker + digits (pia0, clash0, wg12).
            if let Some(rest) = token.strip_prefix(marker) {
                if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                    return true;
                }
                // Prefix form: marker + word (clashhome, wg0).
                if *prefix && !rest.is_empty() {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(ip: &str, iface: &str) -> Candidate {
        Candidate {
            ip: ip.parse().unwrap(),
            interface: iface.to_owned(),
            point_to_point: false,
            configured: false,
        }
    }

    #[test]
    fn physical_lan_beats_vpn_and_virtual_in_every_order() {
        // synthetic regression cases: virtual adapter 192.0.2.207 chosen over
        // LAN 203.0.113.41, then VPN wg0 198.51.100.243 (holding the
        // default gateway) chosen over the same LAN address.
        let sets: Vec<Vec<Candidate>> = vec![
            vec![cand("192.0.2.207", "vEthernet (WSL)"), cand("203.0.113.41", "Ethernet")],
            vec![cand("203.0.113.41", "Ethernet"), cand("192.0.2.207", "vEthernet (WSL)")],
            vec![cand("198.51.100.243", "wg0"), cand("203.0.113.41", "Wi-Fi")],
            vec![cand("203.0.113.41", "Wi-Fi"), cand("198.51.100.243", "wg0")],
            vec![
                cand("198.51.100.243", "wg0"),
                cand("172.20.0.1", "Docker"),
                cand("100.101.0.5", "Tailscale"),
                cand("169.254.1.2", "Ethernet"),
                cand("127.0.0.1", "lo"),
                cand("203.0.113.41", "Ethernet"),
            ],
        ];
        for set in sets {
            let ranked = rank(set);
            assert_eq!(recommended(&ranked).unwrap().ip.to_string(), "203.0.113.41");
        }
    }

    #[test]
    fn virtual_never_recommended_while_any_physical_exists() {
        for physical in ["192.168.1.5", "172.16.0.5", "10.0.0.5", "203.0.113.5", "100.64.0.5"] {
            for virt in ["192.168.9.5", "10.8.0.5", "203.0.113.9"] {
                let ranked = rank(vec![
                    cand(virt, "WireGuard Tunnel"),
                    cand(physical, "Ethernet"),
                ]);
                assert_eq!(recommended(&ranked).unwrap().ip.to_string(), physical,
                    "physical {physical} must beat virtual {virt}");
            }
        }
        // Point-to-point alone marks virtual, whatever the name.
        let mut tunnel = cand("192.168.9.5", "Ethernet 2");
        tunnel.point_to_point = true;
        let ranked = rank(vec![tunnel, cand("10.0.0.5", "Wi-Fi")]);
        assert_eq!(recommended(&ranked).unwrap().ip.to_string(), "10.0.0.5");
    }

    #[test]
    fn loopback_and_link_local_never_get_qr() {
        let ranked = rank(vec![cand("127.0.0.1", "lo"), cand("169.254.1.2", "Ethernet")]);
        assert!(recommended(&ranked).is_none());
        // Only a VPN address: offered, labelled virtual.
        let ranked = rank(vec![cand("10.8.0.5", "wg0"), cand("127.0.0.1", "lo")]);
        let rec = recommended(&ranked).unwrap();
        assert_eq!(rec.ip.to_string(), "10.8.0.5");
        assert!(rec.label().contains("virtual/VPN"));
    }

    #[test]
    fn configured_host_wins_but_loopback_still_no_qr() {
        let mut c = cand("10.8.0.5", "");
        c.configured = true;
        let ranked = rank(vec![cand("203.0.113.41", "Ethernet"), c]);
        assert_eq!(recommended(&ranked).unwrap().ip.to_string(), "10.8.0.5");
        let mut lo = cand("127.0.0.1", "");
        lo.configured = true;
        assert!(recommended(&rank(vec![lo])).is_none());
    }

    #[test]
    fn virtual_name_classification_guards() {
        for virt in ["wg0", "wg0", "tun0", "utun3", "vEthernet (Default Switch)",
                     "Tailscale", "Meta", "clashhome", "pia0", "NordLynx", "Local Area Connection* 9"] {
            assert!(is_virtual_interface_name(virt), "{virt} should be virtual");
        }
        for physical in ["Ethernet", "Wi-Fi", "Olympia Ethernet", "Piano", "Nordic Ethernet",
                         "Meta Ethernet", "Pulse Ethernet", "Local Area Connection", "eth0", "wlan0", "en0"] {
            assert!(!is_virtual_interface_name(physical), "{physical} should be physical");
        }
    }

    #[test]
    fn pairing_url_uses_fragment_and_qr_renders() {
        let c = cand("203.0.113.41", "Ethernet");
        let url = pairing_url(&c, 8642, "123456");
        assert_eq!(url, "http://203.0.113.41:8642/#pair=123456");
        let rows = qr_rows(&url).expect("qr fits");
        assert!(rows.len() >= 29 && rows.iter().all(|r| r.len() == rows.len()));
        // Quiet zone is blank, finder pattern corner is dark.
        assert!(rows[0].chars().all(|c| c == '0'));
        assert_eq!(&rows[4][4..11], "1111111");
        let console = qr_console(&url).expect("console qr");
        assert!(console.contains('█'));
    }

    #[test]
    fn open_url_validation_keeps_fragment_and_rejects_launchers() {
        // The exact auto-pair shape the tester's build must preserve whole.
        assert!(validate_open_url("http://localhost:8642/#pair=123456").is_ok());
        assert!(validate_open_url("https://example.com/?a=1&b=2#pair=123456").is_ok());
        for bad in [
            "file:///C:/Windows/System32/calc.exe",
            "cmd.exe",
            "javascript:alert(1)",
            "http://localhost:8642/ #pair=123456",
            "http://localhost:8642/\"#pair=123456",
            "http://localhost:8642/\0#pair=123456",
            "",
        ] {
            assert!(validate_open_url(bad).is_err(), "{bad:?} must be refused");
        }
    }
}
