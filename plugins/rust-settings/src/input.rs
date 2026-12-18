//! rust-settings: clicks, navigation and running commands.
//! (split out of main.rs; shares its items through `super::*`).

use super::*;

pub(super) static MAIN: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// The row under client y (device px), None above the rows or past the last one.
pub(super) fn row_at_scrolled(a: &App, y: i32) -> Option<usize> {
    let p = |v: i32| (v as f64 * (a.dpi as f64 / 96.0)) as i32;
    if y < p(ROWS_TOP - 8) {
        return None;
    }
    let rows = &a.pages.get(a.page)?.rows;
    row_at(y + p(anim::scroll_shown()), p(ROWS_TOP), p(ROW_H), rows.len()) // where the rows are on screen, also while gliding
}

pub(super) fn click(x: i32, y: i32, cw: i32) -> Option<Act> {
    APP.with_borrow(|a| {
        let p = |v: i32| (v as f64 * (a.dpi as f64 / 96.0)) as i32;
        if x < p(SIDE) {
            return row_at(y, p(NAV_TOP), p(NAV_H), a.pages.len()).map(Act::Page);
        }
        let rows = &a.pages.get(a.page)?.rows;
        match rows.get(row_at_scrolled(a, y)?)? {
            Row::Cycle(_, _, op) if listed(*op) => Some(Act::Pick(*op, row_at_scrolled(a, y)?)),
            Row::Cycle(_, _, op) => Some(Act::Do(*op)),
            Row::Slider(_, src) => {
                let (l, r) = track(cw, a.dpi);
                (x >= l - p(12) && x <= r + p(12)).then(|| Act::Volume(slider_value(x, l, r), *src))
            }
            Row::Item(_, _, cmd) => Some(Act::Cmd(cmd.clone())),
            Row::Arrange(_) => Some(Act::Arr(x, y)),
            Row::Toggle { key, name, on_when, default, .. } => {
                let on = is_on(sys::dword(HKEY_CURRENT_USER, key, name), *on_when, *default);
                Some(Act::Flip(key, name, if on { 1 - on_when } else { *on_when }))
            }
            Row::Wifi(n, _) => Some(Act::Wifi(n.clone())),
            Row::Menu(e) => Some(Act::Menu(e.clsid.clone(), !e.on)),
            Row::Optional(id, ..) => Some(Act::Cmd(Cmd::PickUpdate(id.clone()))),
            Row::Adapter(ad, _) => Some(Act::Adapter(ad.name.clone())),
            Row::Switch(_, _, op) => Some(Act::Do(*op)),
            Row::Info(..) | Row::Header(_) => None,
        }
    })
}

/// Ends the confirmation of a display change: `keep` saves the mode, otherwise the saved one comes back.
pub(super) unsafe fn finish_confirm(hwnd: HWND, keep: bool) {
    unsafe {
        KillTimer(hwnd, 1);
        APP.with_borrow_mut(|a| a.pending = 0);
        match (keep, display::current()) {
            (true, Some(m)) => {
                display::apply(m, true);
            }
            _ => display::revert(),
        }
        InvalidateRect(hwnd, null(), 0);
    }
}

/// The rows that act on a click (the others open a list, see `choose`).
pub(super) unsafe fn display_or_mute(_hwnd: HWND, op: Op) {
    match op {
        Op::Mute => audio::set_mute(false, !audio::muted(false).unwrap_or(false)),
        Op::MicMute => audio::set_mute(true, !audio::muted(true).unwrap_or(false)),
        Op::Primary => drop(display::make_primary()),
        Op::Hdr => {
            if let Some(on) = display::hdr() {
                display::set_hdr(!on);
            }
        }
        Op::Bt => {
            if let Some(on) = bt::state().bt {
                bt::set_bluetooth(!on, ping);
            }
        }
        Op::Air => {
            if let Some(on) = bt::state().air {
                bt::set_airplane(!on, ping);
            }
        }
        Op::Hot => {
            if let Some(on) = hotspot::state().on {
                hotspot::set(!on, ping);
            }
        }
        Op::HotName => unsafe { open_prompt(_hwnd, Prompt::HotName) },
        Op::HotPass => unsafe { open_prompt(_hwnd, Prompt::HotPass) },
        Op::Proxy => unsafe { open_prompt(_hwnd, Prompt::Proxy(false)) },
        Op::Pac => unsafe { open_prompt(_hwnd, Prompt::Proxy(true)) },
        Op::WinRustAutoUpdate => {
            if let Some(on) = winrust_autoupdate_on() {
                set_winrust_autoupdate(!on);
            }
        }
        _ => {}
    }
}

/// Asks the window (from any thread) to read the page again.
pub(super) fn ping() {
    unsafe { PostMessageW(MAIN.load(std::sync::atomic::Ordering::Relaxed) as HWND, WM_REFRESH, 0, 0) };
}

/// Shows `s` in the bottom bar and reads the page again (from any thread).
pub(super) fn note(s: String) {
    let b = Box::into_raw(Box::new(s));
    if unsafe { PostMessageW(MAIN.load(std::sync::atomic::Ordering::Relaxed) as HWND, WM_NOTE, 0, b as isize) } == 0 {
        drop(unsafe { Box::from_raw(b) });
    }
}

/// Reads the rows of the page on screen again (not while a list is open or something is being dragged). The rows are read
/// outside the borrow of the state: the Win32/COM calls that read them can run the window procedure (STA message pumping).
pub(super) unsafe fn refresh_page(hwnd: HWND) {
    unsafe {
        if ext::APPS_STALE.swap(false, std::sync::atomic::Ordering::Relaxed) {
            APP.with_borrow_mut(|a| a.apps = None); // an uninstaller ended: read the programs again
        }
        let (page, busy, mut apps) = APP.with_borrow_mut(|a| (a.page, a.pick.is_some() || a.drag.is_some() || a.arr.is_some(), a.apps.take()));
        let (rows, layout) = if busy { (None, None) } else { (dynamic(page, &mut apps), (page == 0).then(display::layout)) };
        APP.with_borrow_mut(|a| {
            a.apps = apps;
            if let Some(l) = layout {
                a.layout = l;
            }
            if let Some(rows) = rows {
                if let Some(p) = a.pages.get_mut(page) {
                    p.rows = rows;
                }
                a.hover = a.hover.filter(|&i| a.pages.get(a.page).is_some_and(|p| i < p.rows.len()));
            }
        });
        clamp_scroll(hwnd, 0);
        InvalidateRect(hwnd, null(), 0);
    }
}

/// Opens page `i` (the pages that change by themselves are read fresh).
pub(super) unsafe fn goto(hwnd: HWND, i: usize) {
    unsafe {
        close_prompt(hwnd);
        let from = APP.with_borrow_mut(|a| {
            a.pick = None;
            let from = a.page;
            (a.page, a.scroll, a.hover) = (i, 0, None);
            if i == APPS_PAGE {
                a.apps = None; // read the programs again
            }
            from
        });
        anim::page_changed(from, i); // the content slides in, the pill travels to the new item
        match i {
            NET_PAGE => {
                wifi::scan();
                hotspot::refresh(ping);
            }
            BT_PAGE => bt::refresh(ping),
            2 => {
                if ext::TEMP_BYTES.load(std::sync::atomic::Ordering::Relaxed) == u64::MAX {
                    ext::measure_temp(ping);
                }
            }
            _ => {}
        }
        refresh_page(hwnd);
    }
}

/// A Windows Yes/No box with a warning icon; "No" is the default button, so Enter alone never confirms.
pub(super) unsafe fn confirm(hwnd: HWND, title: &str, body: &str) -> bool {
    unsafe { MessageBoxW(hwnd, wide(body).as_ptr(), wide(title).as_ptr(), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
}

/// The question before a program's own uninstaller is started: which program, from whom, what will happen.
pub(super) fn uninstall_question(a: &ext::App) -> String {
    let mut s = tf!("Удалить «{}» с этого компьютера?", "Uninstall \"{}\" from this PC?", ja: "このPCから「{}」をアンインストールしますか?", pt: "Desinstalar \"{}\" deste PC?", zh: "要从此电脑卸载“{}”吗？", es: "¿Desinstalar «{}» de este equipo?", de: "„{}“ von diesem PC deinstallieren?", fr: "Désinstaller « {} » de ce PC ?", tr: "\"{}\" bu bilgisayardan kaldırılsın mı?", tw: "要從此電腦解除安裝「{}」嗎？", a.name);
    let info = app_info(a);
    if !a.publisher.is_empty() || !info.is_empty() {
        s.push_str("\n\n");
        s.push_str(&[a.publisher.as_str(), info.as_str()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("  ·  "));
    }
    s.push_str("\n\n");
    s.push_str(t!("Будет запущена программа удаления этого приложения. Удалённое приложение не восстановить отсюда.", "The program's own uninstaller will start. An uninstalled program cannot be brought back from here.", ja: "このプログラムのアンインストーラーが起動します。アンインストールしたプログラムはここから元に戻せません。", pt: "O desinstalador do próprio programa será iniciado. Um programa desinstalado não pode ser restaurado aqui.", zh: "将启动该程序自带的卸载程序。卸载后无法在此恢复。", es: "Se iniciará el desinstalador del propio programa. Un programa desinstalado no se puede recuperar desde aquí.", de: "Das Deinstallationsprogramm der Anwendung wird gestartet. Eine deinstallierte Anwendung lässt sich hier nicht wiederherstellen.", fr: "Le programme de désinstallation de l’application va démarrer. Une application désinstallée ne peut pas être restaurée d’ici.", tr: "Programın kendi kaldırıcısı başlatılacak. Kaldırılan program buradan geri getirilemez.", tw: "將啟動該程式自己的解除安裝程式。解除安裝後無法在此復原。"));
    s
}

/// Starts the elevated change of an adapter and reports how it ended in the bottom bar.
pub(super) fn apply_net(name: String, index: u32, plan: netedit::Plan) {
    note(t!("Подтвердите изменение в окне Windows…", "Confirm the change in the Windows prompt…", ja: "Windows の確認画面で変更を承認してください…", pt: "Confirme a alteração na janela do Windows…", zh: "请在 Windows 提示中确认更改…", es: "Confirma el cambio en el aviso de Windows…", de: "Bestätigen Sie die Änderung in der Windows-Abfrage …", fr: "Confirmez la modification dans la fenêtre de Windows…", tr: "Değişikliği Windows isteminde onayla…", tw: "請在 Windows 提示中確認變更…").into());
    netedit::elevate(index, plan, move |o| {
        note(match o {
            netedit::Outcome::Done => tf!("Параметры «{}» изменены", "\"{}\" settings changed", ja: "「{}」の設定を変更しました", pt: "Configurações de \"{}\" alteradas", zh: "已更改“{}”的设置", es: "Configuración de «{}» cambiada", de: "Einstellungen von „{}“ geändert", fr: "Paramètres de « {} » modifiés", tr: "\"{}\" ayarları değiştirildi", tw: "已變更「{}」的設定", name),
            netedit::Outcome::Cancelled => t!("Изменение отменено", "Change cancelled", ja: "変更を取り消しました", pt: "Alteração cancelada", zh: "已取消更改", es: "Cambio cancelado", de: "Änderung abgebrochen", fr: "Modification annulée", tr: "Değişiklik iptal edildi", tw: "已取消變更").into(),
            netedit::Outcome::Failed => tf!("Windows не изменила «{}»", "Windows did not change \"{}\"", ja: "Windows は「{}」を変更しませんでした", pt: "O Windows não alterou \"{}\"", zh: "Windows 未更改“{}”", es: "Windows no cambió «{}»", de: "Windows hat „{}“ nicht geändert", fr: "Windows n’a pas modifié « {} »", tr: "Windows \"{}\" ayarını değiştirmedi", tw: "Windows 未變更「{}」", name),
        });
    });
}

/// A click on an adapter's edit rows or its right-click menu.
pub(super) unsafe fn net_op(hwnd: HWND, e: netedit::Edit, op: NetOp) {
    unsafe {
        let title = t!("Сеть", "Network", ja: "ネットワーク", pt: "Rede", zh: "网络", es: "Red", de: "Netzwerk", fr: "Réseau", tr: "Ağ", tw: "網路");
        match op {
            NetOp::Ip => {
                let text = e.ip_text();
                open_prompt_with(hwnd, Prompt::Ip(e), &text);
            }
            NetOp::Dns => {
                let text = e.dns_text();
                open_prompt_with(hwnd, Prompt::Dns(e, None), &text);
            }
            NetOp::Dhcp => {
                let body = tf!("«{}» будет получать адрес и DNS автоматически (DHCP).", "\"{}\" will get its address and DNS automatically (DHCP).", ja: "「{}」はアドレスと DNS を自動 (DHCP) で取得します。", pt: "\"{}\" obterá endereço e DNS automaticamente (DHCP).", zh: "“{}”将自动 (DHCP) 获取地址和 DNS。", es: "«{}» obtendrá la dirección y el DNS automáticamente (DHCP).", de: "„{}“ bezieht Adresse und DNS automatisch (DHCP).", fr: "« {} » obtiendra son adresse et son DNS automatiquement (DHCP).", tr: "\"{}\" adresini ve DNS'i otomatik (DHCP) alacak.", tw: "「{}」將自動 (DHCP) 取得位址與 DNS。", e.name);
                if confirm(hwnd, title, &body) {
                    apply_net(e.name, e.index, netedit::Plan::Dhcp);
                }
            }
            NetOp::Disable => {
                let body = tf!("Отключить адаптер «{}»? Подключение через него пропадёт.\n\nВключить его снова: «Сетевые подключения (панель управления)» на этой странице.", "Turn off the adapter \"{}\"? Its connection will drop.\n\nTo turn it back on: \"Network Connections (Control Panel)\" on this page.", ja: "アダプター「{}」を無効にしますか? その接続は切断されます。\n\n再度有効にするには、このページの「ネットワーク接続 (コントロール パネル)」を使います。", pt: "Desativar o adaptador \"{}\"? A conexão dele cairá.\n\nPara reativá-lo: \"Conexões de Rede (Painel de Controle)\" nesta página.", zh: "要禁用适配器“{}”吗？其连接将断开。\n\n重新启用：本页的“网络连接（控制面板）”。", es: "¿Desactivar el adaptador «{}»? Su conexión se cortará.\n\nPara volver a activarlo: «Conexiones de red (Panel de control)» en esta página.", de: "Adapter „{}“ deaktivieren? Seine Verbindung wird getrennt.\n\nWieder aktivieren: „Netzwerkverbindungen (Systemsteuerung)“ auf dieser Seite.", fr: "Désactiver la carte « {} » ? Sa connexion sera coupée.\n\nPour la réactiver : « Connexions réseau (Panneau de configuration) » sur cette page.", tr: "\"{}\" bağdaştırıcısı kapatılsın mı? Bağlantısı kesilecek.\n\nYeniden açmak için bu sayfadaki \"Ağ Bağlantıları (Denetim Masası)\".", tw: "要停用介面卡「{}」嗎？其連線將中斷。\n\n若要重新啟用：本頁的「網路連線（控制台）」。", e.name);
                if confirm(hwnd, title, &body) {
                    apply_net(e.name, e.index, netedit::Plan::Disable);
                }
            }
        }
    }
}

/// What a click on an `Item` row does.
pub(super) unsafe fn run_cmd(hwnd: HWND, label: &str, cmd: Cmd) {
    unsafe {
        let say = |m: String| APP.with_borrow_mut(|a| a.msg = Some(m));
        match cmd {
            // destructive ones ask first, in a box that names what goes and defaults to No
            Cmd::Uninstall(app) => {
                let title = t!("Удаление программы", "Uninstall a program", ja: "プログラムのアンインストール", pt: "Desinstalar um programa", zh: "卸载程序", es: "Desinstalar un programa", de: "Programm deinstallieren", fr: "Désinstaller un programme", tr: "Program kaldır", tw: "解除安裝程式");
                if confirm(hwnd, title, &uninstall_question(&app)) {
                    say(if ext::uninstall(&app.uninstall, ping) { tf!("Запущено удаление «{}»: следуйте его окну", "Uninstalling \"{}\": follow its window", ja: "「{}」をアンインストールしています: 表示されるウィンドウに従ってください", pt: "Desinstalando \"{}\": siga a janela dele", zh: "正在卸载“{}”：请按照其窗口操作", es: "Desinstalando «{}»: sigue su ventana", de: "„{}“ wird deinstalliert: folgen Sie seinem Fenster", fr: "Désinstallation de « {} » : suivez sa fenêtre", tr: "\"{}\" kaldırılıyor: penceresini izle", tw: "正在解除安裝「{}」：請依照其視窗操作", app.name) } else { tf!("Не удалось запустить удаление «{}»", "Could not start uninstalling \"{}\"", ja: "「{}」のアンインストールを開始できませんでした", pt: "Não foi possível iniciar a desinstalação de \"{}\"", zh: "无法开始卸载“{}”", es: "No se pudo iniciar la desinstalación de «{}»", de: "Deinstallation von „{}“ konnte nicht gestartet werden", fr: "Impossible de démarrer la désinstallation de « {} »", tr: "\"{}\" kaldırma işlemi başlatılamadı", tw: "無法開始解除安裝「{}」", app.name) });
                }
            }
            Cmd::BtUnpair(id) => {
                let body = tf!("Удалить устройство «{}»? Чтобы снова пользоваться им, его придётся сопрячь заново.", "Remove the device \"{}\"? You will have to pair it again to use it.", ja: "デバイス「{}」を削除しますか? 再び使うにはペアリングし直す必要があります。", pt: "Remover o dispositivo \"{}\"? Será preciso pareá-lo de novo para usá-lo.", zh: "要删除设备“{}”吗？需要重新配对才能再次使用。", es: "¿Quitar el dispositivo «{}»? Tendrás que volver a emparejarlo para usarlo.", de: "Gerät „{}“ entfernen? Zum erneuten Verwenden muss es neu gekoppelt werden.", fr: "Supprimer l’appareil « {} » ? Il faudra l’associer à nouveau pour l’utiliser.", tr: "\"{}\" aygıtı kaldırılsın mı? Kullanmak için yeniden eşleştirmen gerekecek.", tw: "要移除裝置「{}」嗎？需要重新配對才能再次使用。", label);
                if confirm(hwnd, "Bluetooth", &body) {
                    bt::unpair(id, ping);
                }
            }
            c => {
                match c {
                    Cmd::AppsFind => {
                        let f = APP_FILTER.with_borrow(|f| f.clone());
                        open_prompt_with(hwnd, Prompt::AppFind, &f);
                    }
                    Cmd::AppsClear => APP_FILTER.with_borrow_mut(|f| f.clear()),
                    Cmd::Net(e, op) => net_op(hwnd, e, op),
                    Cmd::Panel(which) => {
                        if !netedit::open_panel(which) {
                            say(t!("Не удалось открыть панель управления", "Could not open the Control Panel", ja: "コントロール パネルを開けませんでした", pt: "Não foi possível abrir o Painel de Controle", zh: "无法打开控制面板", es: "No se pudo abrir el Panel de control", de: "Die Systemsteuerung konnte nicht geöffnet werden", fr: "Impossible d’ouvrir le Panneau de configuration", tr: "Denetim Masası açılamadı", tw: "無法開啟控制台").into());
                        }
                    }
                    Cmd::Vpn(v) => {
                        let name = v.name.clone();
                        if v.on {
                            std::thread::spawn(move || {
                                ext::hang_up(&name);
                                note(tf!("VPN «{}» отключён", "VPN \"{}\" disconnected", ja: "VPN「{}」を切断しました", pt: "VPN \"{}\" desconectada", zh: "VPN“{}”已断开", es: "VPN «{}» desconectada", de: "VPN „{}“ getrennt", fr: "VPN « {} » déconnecté", tr: "VPN \"{}\" bağlantısı kesildi", tw: "VPN「{}」已中斷連線", name));
                            });
                        } else {
                            say(tf!("Подключение к «{}»…", "Connecting to \"{}\"…", ja: "「{}」に接続中…", pt: "Conectando a \"{}\"…", zh: "正在连接“{}”…", es: "Conectando a «{}»…", de: "Verbindung mit „{}“ wird hergestellt …", fr: "Connexion à « {} »…", tr: "\"{}\" ağına bağlanılıyor…", tw: "正在連線至「{}”…", name));
                            std::thread::spawn(move || note(ext::dial(&name, v.pbk.as_deref()).map_or_else(|e| e, |_| tf!("VPN «{}» подключён", "VPN \"{}\" connected", ja: "VPN「{}」に接続しました", pt: "VPN \"{}\" conectada", zh: "VPN“{}”已连接", es: "VPN «{}» conectada", de: "VPN „{}“ verbunden", fr: "VPN « {} » connecté", tr: "VPN \"{}\" bağlandı", tw: "VPN「{}」已連線", name))));
                        }
                    }
                    Cmd::CleanTemp => {
                        say(t!("Очистка…", "Cleaning…", ja: "クリーンアップ中…", pt: "Limpando…", zh: "正在清理…", es: "Limpiando…", de: "Bereinigung läuft …", fr: "Nettoyage…", tr: "Temizleniyor…", tw: "正在清理…").into());
                        ext::clean_temp(note);
                    }
                    Cmd::Wallpaper => {
                        if sys::pick_wallpaper(hwnd).is_ok() {
                            say(t!("Обои изменены", "Wallpaper changed", ja: "壁紙を変更しました", pt: "Plano de fundo alterado", es: "Fondo de pantalla cambiado", de: "Hintergrundbild geändert", fr: "Fond d’écran modifié", tr: "Duvar kâğıdı değiştirildi", tw: "桌布已變更").into());
                        }
                    }
                    Cmd::DefaultApps => {
                        use windows_sys::Win32::UI::Shell::ShellExecuteW;
                        let (op, page) = (wide("open"), wide("ms-settings:defaultapps"));
                        ShellExecuteW(null_mut(), op.as_ptr(), page.as_ptr(), null(), null(), SW_SHOWNORMAL);
                    }
                    Cmd::EmptyBin => {
                        if ext::empty_bin(hwnd) {
                            say(t!("Корзина очищена", "Recycle Bin emptied", ja: "ごみ箱を空にしました", pt: "Lixeira esvaziada", zh: "回收站已清空", es: "Papelera de reciclaje vaciada", de: "Papierkorb geleert", fr: "Corbeille vidée", tr: "Geri Dönüşüm Kutusu boşaltıldı", tw: "資源回收筒已清空").into());
                        }
                    }
                    Cmd::BtPair(id) => {
                        say(t!("Сопряжение…", "Pairing…", ja: "ペアリング中…", pt: "Pareando…", zh: "正在配对…", es: "Emparejando…", de: "Koppeln …", fr: "Association…", tr: "Eşleştiriliyor…", tw: "正在配對…").into());
                        bt::pair(id, ping);
                    }
                    Cmd::BtScan => {
                        bt::scan(ping);
                        ping();
                    }
                    Cmd::BtFiles(arg) => {
                        if std::process::Command::new("fsquirt.exe").arg(arg).spawn().is_err() {
                            say(t!("Мастер передачи файлов Bluetooth (fsquirt.exe) не найден", "The Bluetooth file transfer wizard (fsquirt.exe) was not found", ja: "Bluetooth ファイル転送ウィザード (fsquirt.exe) が見つかりません", pt: "O assistente de transferência de arquivos Bluetooth (fsquirt.exe) não foi encontrado", zh: "找不到蓝牙文件传输向导（fsquirt.exe）", es: "No se encontró el asistente de transferencia de archivos Bluetooth (fsquirt.exe)", de: "Der Bluetooth-Dateiübertragungs-Assistent (fsquirt.exe) wurde nicht gefunden", fr: "L’assistant de transfert de fichiers Bluetooth (fsquirt.exe) est introuvable", tr: "Bluetooth dosya aktarım sihirbazı (fsquirt.exe) bulunamadı", tw: "找不到藍牙檔案傳輸精靈（fsquirt.exe）").into());
                        }
                    }
                    Cmd::Check => {
                        wu::check(ping);
                        ping();
                    }
                    Cmd::AppsSort => {
                        BY_DATE.fetch_xor(true, std::sync::atomic::Ordering::Relaxed);
                        ping();
                    }
                    Cmd::Install | Cmd::InstallPicked => {
                        wu::install(matches!(c, Cmd::InstallPicked), ping);
                        ping();
                    }
                    Cmd::PickUpdate(id) => wu::pick(&id),
                    Cmd::Uninstall(_) | Cmd::BtUnpair(_) => {}
                }
            }
        }
        refresh_page(hwnd);
    }
}

/// Scrolls the rows by `by` logical px, keeping them inside their range (also after a resize).
pub(super) unsafe fn clamp_scroll(hwnd: HWND, by: i32) {
    unsafe {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        APP.with_borrow_mut(|a| {
            let n = a.pages.get(a.page).map_or(0, |p| p.rows.len());
            a.scroll = (a.scroll + by).clamp(0, max_scroll(n, rc.bottom * 96 / a.dpi.max(1)));
        });
    }
}
