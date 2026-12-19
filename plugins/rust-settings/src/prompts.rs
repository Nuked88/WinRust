//! rust-settings: the text prompt and the Wi-Fi dialogs.
//! (split out of main.rs; shares its items through `super::*`).

use super::*;

pub(super) static EDIT_PROC: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// The field's own procedure, which keeps Enter and Esc (a single-line edit only beeps at them) for the window.
pub(super) unsafe extern "system" fn edit_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_KEYDOWN if wp == VK_RETURN as usize || wp == VK_ESCAPE as usize => {
                PostMessageW(GetParent(h), WM_EDIT_KEY, wp, 0); // posted: the field is destroyed there
                0
            }
            WM_CHAR if wp == 13 || wp == 27 => 0,
            _ => CallWindowProcW(std::mem::transmute::<isize, WNDPROC>(EDIT_PROC.load(std::sync::atomic::Ordering::Relaxed)), h, msg, wp, lp),
        }
    }
}

pub(super) unsafe fn close_prompt(hwnd: HWND) {
    unsafe {
        let ed = APP.with_borrow_mut(|a| {
            a.prompt = None;
            std::mem::take(&mut a.edit)
        });
        if ed != 0 {
            SetWindowTextW(ed as HWND, wide("").as_ptr());
            DestroyWindow(ed as HWND);
            SetFocus(hwnd);
        }
    }
}

/// Shows the prompt with an empty text field (hidden characters for a password).
pub(super) unsafe fn open_prompt(hwnd: HWND, pr: Prompt) {
    unsafe {
        close_prompt(hwnd);
        let key = matches!(pr, Prompt::Key(..) | Prompt::EapPass(..) | Prompt::HotPass);
        let limit = match pr {
            Prompt::Ssid => 32,
            Prompt::Proxy(_) => 300,
            Prompt::EapUser(_) => 64,
            Prompt::HotName => 32,
            Prompt::HotPass => 63,
            _ => 128,
        };
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let (dpi, font) = APP.with_borrow(|a| (a.dpi, a.fonts[0]));
        let (_, e) = bar(rc.right, rc.bottom, dpi);
        let style = WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32 | if key { ES_PASSWORD as u32 } else { 0 };
        let ed = CreateWindowExW(0, wide("EDIT").as_ptr(), null(), style, e.left, e.top, e.right - e.left, e.bottom - e.top, hwnd, null_mut(), GetModuleHandleW(null()), null());
        if ed.is_null() {
            return;
        }
        SendMessageW(ed, WM_SETFONT, font as usize, 0);
        SendMessageW(ed, EM_LIMITTEXT, limit, 0);
        SendMessageW(ed, EM_SETMARGINS, 3, (6 * dpi / 96 * 0x10001) as isize); // left and right
        EDIT_PROC.store(SetWindowLongPtrW(ed, GWLP_WNDPROC, edit_proc as *const () as isize), std::sync::atomic::Ordering::Relaxed);
        SetFocus(ed);
        APP.with_borrow_mut(|a| (a.prompt, a.edit, a.msg) = (Some(pr), ed as isize, None));
        InvalidateRect(hwnd, null(), 0);
    }
}

/// The prompt with `text` already in its field, all of it selected (typing replaces it, an arrow key keeps it).
pub(super) unsafe fn open_prompt_with(hwnd: HWND, pr: Prompt, text: &str) {
    unsafe {
        open_prompt(hwnd, pr);
        let ed = APP.with_borrow(|a| a.edit);
        if ed != 0 && !text.is_empty() {
            SetWindowTextW(ed as HWND, wide(text).as_ptr());
            SendMessageW(ed as HWND, EM_SETSEL, 0, -1);
        }
    }
}

/// A wrong value in the prompt: it stays open with `m` in red and the text selected.
unsafe fn retry(ed: isize, pr: Prompt, m: &str) {
    unsafe {
        APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(pr), Some(m.to_string())));
        SendMessageW(ed as HWND, EM_SETSEL, 0, -1);
    }
}

/// The field's text; the buffer it passed through is wiped (it may be a password).
pub(super) unsafe fn edit_text(ed: isize) -> String {
    unsafe {
        let mut buf = vec![0u16; 320];
        let n = GetWindowTextW(ed as HWND, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
        let s = String::from_utf16_lossy(&buf[..n]);
        buf.fill(0);
        s
    }
}

/// A connection was started: the bottom bar says so until its result comes (or 30 s pass).
pub(super) unsafe fn start_wait(hwnd: HWND, ssid: String, profile: String, new: bool) {
    unsafe {
        APP.with_borrow_mut(|a| {
            a.msg = Some(tf!("Подключение к «{}»…", "Connecting to \"{}\"…", ja: "「{}」に接続中…", pt: "Conectando a \"{}\"…", zh: "正在连接“{}”…", es: "Conectando a «{}»…", de: "Verbindung mit „{}“ wird hergestellt …", fr: "Connexion à « {} »…", tr: "\"{}\" ağına bağlanılıyor…", tw: "正在連線至「{}”…", ssid));
            a.connecting = Some((ssid, profile, new));
        });
        SetTimer(hwnd, 3, 30_000, None);
    }
}

/// A new network: saves its profile and connects, or shows why not.
pub(super) unsafe fn add_network(hwnd: HWND, n: &wifi::Net, sec: wifi::Sec, key: &str, hidden: bool) -> bool {
    unsafe {
        match wifi::add_and_connect(&n.ssid, &n.raw, sec, key, hidden, Some(&n.iface)) {
            Ok(p) => {
                close_prompt(hwnd);
                start_wait(hwnd, n.ssid.clone(), p, true);
                true
            }
            Err(e) => {
                APP.with_borrow_mut(|a| a.msg = Some(e));
                false
            }
        }
    }
}

/// Enter in the prompt: the hidden network's name leads to its password; a password saves the network and connects.
pub(super) unsafe fn submit_prompt(hwnd: HWND) {
    unsafe {
        let ed = APP.with_borrow(|a| a.edit);
        let mut s = edit_text(ed);
        match APP.with_borrow_mut(|a| a.prompt.take()) {
            Some(Prompt::Ssid) if s.trim().is_empty() || s.len() > 32 => {
                APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::Ssid), Some(t!("Имя сети: от 1 до 32 байт", "Network name: 1 to 32 bytes", ja: "ネットワーク名: 1 ～ 32 バイト", pt: "Nome da rede: de 1 a 32 bytes", zh: "网络名称：1 到 32 字节", es: "Nombre de red: de 1 a 32 bytes", de: "Netzwerkname: 1 bis 32 Byte", fr: "Nom du réseau : 1 à 32 octets", tr: "Ağ adı: 1-32 bayt", tw: "網路名稱：1 至 32 位元組").into())));
            }
            Some(Prompt::Ssid) => {
                let n = wifi::Net { raw: s.as_bytes().to_vec(), ssid: s.clone(), quality: 0, connected: false, profile: None, sec: Some(wifi::Sec::Wpa2 { tkip: false }), eap: None, iface: std::mem::zeroed() };
                open_prompt(hwnd, Prompt::Key(n, true));
            }
            Some(Prompt::Proxy(pac)) => {
                let v = s.trim().to_string();
                if if pac { ext::valid_pac(&v) } else { ext::valid_proxy(&v) } {
                    ext::set_proxy(pac, &v);
                    close_prompt(hwnd);
                    refresh_page(hwnd);
                } else {
                    APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::Proxy(pac)), Some(t!("Неверный адрес", "Not a valid address", ja: "無効なアドレスです", pt: "Endereço inválido", zh: "地址无效", es: "No es una dirección válida", de: "Keine gültige Adresse", fr: "Adresse non valide", tr: "Geçerli bir adres değil", tw: "位址無效").into())));
                }
            }
            Some(Prompt::HotName) if !hotspot::valid_ssid(&s) => {
                APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::HotName), Some(t!("Имя сети: от 1 до 32 байт", "Network name: 1 to 32 bytes", ja: "ネットワーク名: 1 ～ 32 バイト", pt: "Nome da rede: de 1 a 32 bytes", zh: "网络名称：1 到 32 字节", es: "Nombre de red: de 1 a 32 bytes", de: "Netzwerkname: 1 bis 32 Byte", fr: "Nom du réseau : 1 à 32 octets", tr: "Ağ adı: 1-32 bayt", tw: "網路名稱：1 至 32 位元組").into())));
            }
            Some(Prompt::HotPass) if !hotspot::valid_pass(&s) => {
                APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::HotPass), Some(t!("Пароль: от 8 до 63 символов латиницей", "Password: 8 to 63 ASCII characters", ja: "パスワード: ASCII 8 ～ 63 文字", pt: "Senha: de 8 a 63 caracteres ASCII", zh: "密码：8 到 63 个 ASCII 字符", es: "Contraseña: de 8 a 63 caracteres ASCII", de: "Kennwort: 8 bis 63 ASCII-Zeichen", fr: "Mot de passe : 8 à 63 caractères ASCII", tr: "Parola: 8-63 ASCII karakter", tw: "密碼：8 至 63 個 ASCII 字元").into())));
                SendMessageW(ed as HWND, EM_SETSEL, 0, -1);
            }
            Some(Prompt::HotName) => {
                close_prompt(hwnd);
                hotspot::configure(Some(s.trim().to_string()), None, ping);
            }
            Some(Prompt::HotPass) => {
                close_prompt(hwnd);
                hotspot::configure(None, Some(s.clone()), ping);
            }
            Some(Prompt::EapUser(n)) if s.trim().is_empty() => APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::EapUser(n)), Some(t!("Введите имя пользователя", "Enter the user name", ja: "ユーザー名を入力してください", pt: "Digite o nome de usuário", zh: "输入用户名", es: "Escribe el nombre de usuario", de: "Benutzernamen eingeben", fr: "Saisissez le nom d’utilisateur", tr: "Kullanıcı adını gir", tw: "請輸入使用者名稱").into()))),
            Some(Prompt::EapUser(n)) => open_prompt(hwnd, Prompt::EapPass(n, s.trim().to_string())),
            Some(Prompt::EapPass(n, user)) => match wifi::add_eap_and_connect(&n.ssid, &n.raw, n.eap.unwrap_or("WPA2"), &user, &s, false, Some(&n.iface)) {
                Ok(profile) => {
                    close_prompt(hwnd);
                    start_wait(hwnd, n.ssid.clone(), profile, true);
                }
                Err(e) => {
                    APP.with_borrow_mut(|a| (a.prompt, a.msg) = (Some(Prompt::EapPass(n, user)), Some(e)));
                    SendMessageW(ed as HWND, EM_SETSEL, 0, -1);
                }
            },
            Some(Prompt::Key(n, hidden)) => {
                let sec = if hidden && s.is_empty() { wifi::Sec::Open } else { n.sec.unwrap_or(wifi::Sec::Wpa2 { tkip: false }) };
                if !add_network(hwnd, &n, sec, &s, hidden) {
                    APP.with_borrow_mut(|a| a.prompt = Some(Prompt::Key(n, hidden)));
                    SendMessageW(ed as HWND, EM_SETSEL, 0, -1);
                }
            }
            Some(Prompt::AppFind) => {
                APP_FILTER.with_borrow_mut(|f| *f = s.trim().to_string());
                close_prompt(hwnd);
                APP.with_borrow_mut(|a| a.scroll = 0);
                refresh_page(hwnd);
            }
            Some(Prompt::Ip(e)) => match netedit::parse_addr(&s) {
                Some(addr) => {
                    // the gateway: the current one if it fits the new subnet, else the subnet's first address
                    let gw = e.gw.filter(|g| netedit::parse_gw(&g.to_string(), addr.0, addr.1).is_ok()).map(|g| g.to_string()).unwrap_or_else(|| {
                        let net = u32::from(addr.0) & u32::from(netedit::mask(addr.1));
                        let first = std::net::Ipv4Addr::from(net + 1);
                        if first == addr.0 { String::new() } else { first.to_string() }
                    });
                    open_prompt_with(hwnd, Prompt::Gw(e, addr), &gw);
                }
                None => retry(ed, Prompt::Ip(e), t!("Нужен адрес вида 192.168.1.20/24", "Type an address like 192.168.1.20/24", ja: "192.168.1.20/24 の形式で入力してください", pt: "Digite um endereço como 192.168.1.20/24", zh: "请输入类似 192.168.1.20/24 的地址", es: "Escribe una dirección como 192.168.1.20/24", de: "Adresse wie 192.168.1.20/24 eingeben", fr: "Saisissez une adresse comme 192.168.1.20/24", tr: "192.168.1.20/24 gibi bir adres yaz", tw: "請輸入類似 192.168.1.20/24 的位址")),
            },
            Some(Prompt::Gw(e, (ip, prefix))) => match netedit::parse_gw(&s, ip, prefix) {
                Ok(gw) => {
                    let dns = e.dns_text();
                    open_prompt_with(hwnd, Prompt::Dns(e, Some((ip, prefix, gw))), &dns);
                }
                Err(netedit::GwError::NotAnAddress) => retry(ed, Prompt::Gw(e, (ip, prefix)), t!("Неверный адрес шлюза", "Not a valid gateway address", ja: "ゲートウェイのアドレスが無効です", pt: "Endereço de gateway inválido", zh: "网关地址无效", es: "Dirección de puerta de enlace no válida", de: "Keine gültige Gateway-Adresse", fr: "Adresse de passerelle non valide", tr: "Geçerli bir ağ geçidi adresi değil", tw: "閘道位址無效")),
                Err(netedit::GwError::OtherSubnet) => retry(ed, Prompt::Gw(e, (ip, prefix)), t!("Шлюз должен быть в той же подсети", "The gateway must be in the same subnet", ja: "ゲートウェイは同じサブネット内にある必要があります", pt: "O gateway deve estar na mesma sub-rede", zh: "网关必须位于同一子网", es: "La puerta de enlace debe estar en la misma subred", de: "Das Gateway muss im selben Subnetz liegen", fr: "La passerelle doit être dans le même sous-réseau", tr: "Ağ geçidi aynı alt ağda olmalı", tw: "閘道必須位於同一子網路")),
            },
            Some(Prompt::Dns(e, step)) => match netedit::parse_dns(&s) {
                Some(dns) => {
                    close_prompt(hwnd);
                    let plan = match step {
                        Some((ip, prefix, gw)) => netedit::Plan::Static { ip, prefix, gw, dns },
                        None => netedit::Plan::Dns(dns),
                    };
                    apply_net(e.name.clone(), e.index, plan);
                }
                None => retry(ed, Prompt::Dns(e, step), t!("До 4 адресов IPv4 через запятую", "Up to 4 IPv4 addresses, comma separated", ja: "IPv4 アドレスを 4 つまで、カンマ区切りで", pt: "Até 4 endereços IPv4, separados por vírgula", zh: "最多 4 个 IPv4 地址，用逗号分隔", es: "Hasta 4 direcciones IPv4 separadas por comas", de: "Bis zu 4 IPv4-Adressen, durch Komma getrennt", fr: "Jusqu’à 4 adresses IPv4 séparées par des virgules", tr: "Virgülle ayrılmış en fazla 4 IPv4 adresi", tw: "最多 4 個 IPv4 位址，以逗號分隔")),
            },
            None => {}
        }
        s.as_bytes_mut().fill(0);
        InvalidateRect(hwnd, null(), 0);
    }
}

/// A click on a Wi-Fi network.
pub(super) unsafe fn wifi_click(hwnd: HWND, n: wifi::Net) {
    unsafe {
        close_prompt(hwnd);
        match (&n.profile, n.sec) {
            _ if n.connected => APP.with_borrow_mut(|a| a.msg = Some(t!("Отключить или забыть: правая кнопка мыши", "Disconnect or forget: right click", ja: "切断または削除: 右クリック", pt: "Desconectar ou esquecer: botão direito", zh: "断开或忘记：右键", es: "Desconectar u olvidar: clic derecho", de: "Trennen oder entfernen: Rechtsklick", fr: "Déconnecter ou oublier : clic droit", tr: "Bağlantıyı kesmek veya unutmak için sağ tıkla", tw: "中斷連線或忘記網路：按右鍵").into())),
            (Some(p), _) => {
                if wifi::connect(p, &n.iface) {
                    start_wait(hwnd, n.ssid.clone(), p.clone(), false);
                }
            }
            (None, Some(s)) if !s.needs_key() => drop(add_network(hwnd, &n, s, "", false)),
            (None, Some(_)) => open_prompt(hwnd, Prompt::Key(n, false)),
            (None, None) if n.eap.is_some() => open_prompt(hwnd, Prompt::EapUser(n)),
            (None, None) => APP.with_borrow_mut(|a| a.msg = Some(t!("Эта сеть входит сертификатом: такие сети не поддерживаются", "This network signs in with a certificate: not supported", ja: "このネットワークは証明書でサインインします: 非対応です", pt: "Esta rede entra com um certificado: sem suporte", zh: "此网络使用证书登录：不支持", es: "Esta red inicia sesión con un certificado: no compatible", de: "Dieses Netzwerk meldet sich mit einem Zertifikat an: nicht unterstützt", fr: "La connexion à ce réseau utilise un certificat : non pris en charge", tr: "Bu ağ sertifikayla oturum açıyor: desteklenmiyor", tw: "此網路使用憑證登入：不支援").into())),
        }
        SetTimer(hwnd, 2, 1500, None); // look again soon: the list changes as the connection goes
    }
}

/// Right click on an adapter: change its address or DNS, go back to DHCP, turn it off, the classic pages.
unsafe fn adapter_menu(hwnd: HWND, e: netedit::Edit, x: i32, y: i32) {
    unsafe {
        let items: [(usize, &str); 6] = [
            (1, t!("Изменить IP-адрес…", "Edit IP address…", ja: "IP アドレスを編集…", pt: "Editar endereço IP…", zh: "编辑 IP 地址…", es: "Editar dirección IP…", de: "IP-Adresse bearbeiten …", fr: "Modifier l’adresse IP…", tr: "IP adresini düzenle…", tw: "編輯 IP 位址…")),
            (2, t!("Изменить DNS-серверы…", "Edit DNS servers…", ja: "DNS サーバーを編集…", pt: "Editar servidores DNS…", zh: "编辑 DNS 服务器…", es: "Editar servidores DNS…", de: "DNS-Server bearbeiten …", fr: "Modifier les serveurs DNS…", tr: "DNS sunucularını düzenle…", tw: "編輯 DNS 伺服器…")),
            (3, t!("Автоматически (DHCP)", "Automatic (DHCP)", ja: "自動 (DHCP)", pt: "Automático (DHCP)", zh: "自动 (DHCP)", es: "Automático (DHCP)", de: "Automatisch (DHCP)", fr: "Automatique (DHCP)", tr: "Otomatik (DHCP)", tw: "自動 (DHCP)")),
            (4, t!("Отключить адаптер…", "Turn off adapter…", ja: "アダプターを無効にする…", pt: "Desativar adaptador…", zh: "禁用适配器…", es: "Desactivar adaptador…", de: "Adapter deaktivieren …", fr: "Désactiver la carte…", tr: "Bağdaştırıcıyı kapat…", tw: "停用介面卡…")),
            (5, t!("Сетевые подключения (панель управления)", "Network Connections (Control Panel)", ja: "ネットワーク接続 (コントロール パネル)", pt: "Conexões de Rede (Painel de Controle)", zh: "网络连接（控制面板）", es: "Conexiones de red (Panel de control)", de: "Netzwerkverbindungen (Systemsteuerung)", fr: "Connexions réseau (Panneau de configuration)", tr: "Ağ Bağlantıları (Denetim Masası)", tw: "網路連線（控制台）")),
            (6, t!("Центр управления сетями", "Network and Sharing Center", ja: "ネットワークと共有センター", pt: "Central de Rede e Compartilhamento", zh: "网络和共享中心", es: "Centro de redes y recursos compartidos", de: "Netzwerk- und Freigabecenter", fr: "Centre Réseau et partage", tr: "Ağ ve Paylaşım Merkezi", tw: "網路和共用中心")),
        ];
        use winrust_common::menu::Item;
        let glyphs = ["\u{E968}", "\u{E774}", "\u{E895}", "\u{E7E8}", "\u{E839}", "\u{E8CE}"];
        let mut rows = Vec::new();
        for ((id, label), g) in items.into_iter().zip(glyphs) {
            if id == 4 || id == 5 { rows.push(Item::Sep); }
            rows.push(Item::text(label).glyph(g));
        }
        let mut pt = POINT { x, y };
        ClientToScreen(hwnd, &mut pt);
        let cmd = winrust_common::menu::show(hwnd, &rows, pt.x, pt.y).map_or(0, |i| i + 1); // in the WinRust style
        match cmd {
            1 => net_op(hwnd, e, NetOp::Ip),
            2 => net_op(hwnd, e, NetOp::Dns),
            3 => net_op(hwnd, e, NetOp::Dhcp),
            4 => net_op(hwnd, e, NetOp::Disable),
            5 => drop(netedit::open_panel("ncpa")),
            6 => drop(netedit::open_panel("sharing")),
            _ => {}
        }
        InvalidateRect(hwnd, null(), 0);
    }
}

/// Right click on a saved network: disconnect / connect, forget. On an adapter: its menu.
pub(super) unsafe fn wifi_menu(hwnd: HWND, x: i32, y: i32) {
    unsafe {
        let adapter = APP.with_borrow(|a| {
            (x >= a.dpi * SIDE / 96).then(|| row_at_scrolled(a, y)).flatten().and_then(|i| match a.pages.get(a.page)?.rows.get(i)? {
                Row::Adapter(ad, _) => Some(ad.edit()),
                _ => None,
            })
        });
        if let Some(e) = adapter {
            return adapter_menu(hwnd, e, x, y);
        }
        let hit = APP.with_borrow(|a| {
            (x >= a.dpi * SIDE / 96).then(|| row_at_scrolled(a, y)).flatten().and_then(|i| match a.pages.get(a.page)?.rows.get(i)? {
                Row::Wifi(n, _) if n.profile.is_some() => Some(n.clone()),
                _ => None,
            })
        });
        let Some(n) = hit else { return };
        let Some(profile) = n.profile.clone() else { return };
        let (on, off, forget) = (wide(t!("Подключить", "Connect", ja: "接続", pt: "Conectar", zh: "连接", es: "Conectar", de: "Verbinden", fr: "Connecter", tr: "Bağlan", tw: "連線")), wide(t!("Отключить", "Disconnect", ja: "切断", pt: "Desconectar", zh: "断开连接", es: "Desconectar", de: "Trennen", fr: "Déconnecter", tr: "Bağlantıyı kes", tw: "中斷連線")), wide(t!("Забыть сеть", "Forget network", ja: "ネットワークを削除", pt: "Esquecer rede", zh: "忘记网络", es: "Olvidar red", de: "Netzwerk entfernen", fr: "Oublier le réseau", tr: "Ağı unut", tw: "忘記網路")));
        use winrust_common::menu::Item;
        let label = |v: &[u16]| String::from_utf16_lossy(&v[..v.len().saturating_sub(1)]);
        let rows = [
            Item::text(label(if n.connected { &off } else { &on })).glyph(if n.connected { "\u{F384}" } else { "\u{E701}" }),
            Item::text(label(&forget)).glyph("\u{E74D}"),
        ];
        let mut pt = POINT { x, y };
        ClientToScreen(hwnd, &mut pt);
        let cmd = winrust_common::menu::show(hwnd, &rows, pt.x, pt.y).map_or(0, |i| i + 1); // in the WinRust style
        match cmd {
            1 if n.connected => drop(wifi::disconnect()),
            1 => wifi_click(hwnd, n),
            2 => drop(wifi::forget(&profile)),
            _ => return,
        }
        SetTimer(hwnd, 2, 1500, None);
        InvalidateRect(hwnd, null(), 0);
    }
}
