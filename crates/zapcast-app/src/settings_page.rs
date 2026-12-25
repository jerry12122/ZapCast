//! The settings page (v6): a full page with section tabs instead of a window.
use crate::i18n::t;
use crate::settings::Settings;
use crate::theme::{self, bold, pal, regular};
use eframe::egui::{self, Margin, Ui};
use zapcast_core::nic::NicChoice;
use zapcast_core::pairing::PinMode;

/// What the page needs from outside the settings file.
pub struct Env {
    /// Usable network adapters: (name, IPv4 address).
    pub nics: Vec<(String, String)>,
    /// Adapter names "auto" would pick, for turning auto off.
    pub auto_nics: Vec<String>,
    /// UxPlay binary found on this computer.
    pub uxplay: Option<String>,
    /// True when the found binary is the uxplay-windows 2.0 tray app.
    pub uxplay_standalone: bool,
    /// True when `%ProgramData%\uxplay-windows\arguments.txt` overrides the user file.
    pub uxplay_machine_override: bool,
    /// Progress of the one-click UxPlay install, shared with its background thread.
    pub uxplay_install: std::sync::Arc<std::sync::Mutex<crate::uxplay_setup::InstallState>>,
    /// Last finished update check, Unix seconds.
    pub last_update_check: Option<u64>,
    /// Miracast probe summary for the receive tab.
    pub miracast_probe: &'static str,
    /// True when this computer can start Miracast receive.
    pub miracast_ready: bool,
    /// A check is running on the worker.
    pub update_checking: bool,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Out {
    /// Save the settings file.
    pub changed: bool,
    /// The receiver must restart to pick this up.
    pub restart: bool,
    pub language: bool,
    pub appearance: bool,
    pub clear_airplay_pairing: bool,
    /// Open the first-run checklist of software to install.
    pub open_setup: bool,
    /// The Windows logon auto-start toggle changed.
    pub autostart: bool,
    /// Quit even when the receiver is set to stay resident.
    pub quit_app: bool,
    /// Write a diagnostic zip of logs, adapters and encoders.
    pub export_diagnostics: bool,
    /// Open the folder that holds zapcast.log.
    pub open_log_folder: bool,
    /// Open the Windows list of apps allowed through the firewall.
    pub open_firewall: bool,
    /// Run an update check now.
    pub check_updates_now: bool,
    /// The update channel changed; the worker should use the new one.
    pub update_channel: bool,
}

pub const TABS: usize = 5;

pub fn page(ui: &mut Ui, s: &mut Settings, tab: &mut usize, env: &Env) -> Out {
    let p = pal(ui.ctx());
    let mut out = Out::default();
    ui.label(egui::RichText::new(t("設定")).font(bold(28.0)).color(p.text));
    ui.add_space(10.0);
    if let Some(i) = theme::tabs(ui, &[t("一般"), t("接收"), t("信任的裝置"), t("網路"), t("進階")], *tab) {
        *tab = i;
    }
    ui.add_space(10.0);
    egui::ScrollArea::vertical().id_salt(("settings", *tab)).auto_shrink([false, false]).show(ui, |ui| {
        ui.set_width(ui.available_width() - 4.0);
        match *tab {
            0 => general(ui, s, env, &mut out),
            1 => receive(ui, s, env, &mut out),
            2 => trusted(ui, s, &mut out),
            3 => network(ui, s, env, &mut out),
            _ => advanced(ui, s, env, &mut out),
        }
        ui.add_space(16.0);
    });
    out
}

fn general(ui: &mut Ui, s: &mut Settings, env: &Env, out: &mut Out) {
    use crate::i18n::tf;
    theme::group(ui, "", |g| {
        g.row(t("語言"), "", |ui| {
            let cur = s.language.clone();
            let name = |c: &Option<String>| match c.as_deref() {
                Some("zh-TW") => "繁體中文（台灣）",
                Some("zh-CN") => "简体中文",
                Some("en") => "English",
                _ => t("跟隨系統"),
            };
            egui::ComboBox::from_id_salt("lang").width(190.0).selected_text(name(&cur)).show_ui(ui, |ui| {
                for opt in [None, Some("zh-TW".to_string()), Some("zh-CN".to_string()), Some("en".to_string())] {
                    let label = name(&opt);
                    ui.selectable_value(&mut s.language, opt, label);
                }
            });
            if cur != s.language {
                out.language = true;
                out.changed = true;
            }
        });
        g.row(t("外觀"), "", |ui| {
            let cur = match s.appearance.as_deref() {
                Some("light") => 1,
                Some("dark") => 2,
                _ => 0,
            };
            if let Some(i) = theme::segmented(ui, &[t("跟隨系統"), t("淺色"), t("深色")], Some(cur), false) {
                s.appearance = match i {
                    1 => Some("light".into()),
                    2 => Some("dark".into()),
                    _ => None,
                };
                out.appearance = true;
                out.changed = true;
            }
        });
        g.row(t("裝置名稱"), t("別人在清單裡看到的名字"), |ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut s.device_name).desired_width(220.0).margin(Margin::symmetric(10, 6)).font(regular(14.5)));
            // Not on lost_focus: closing the page while typing never sends it.
            if r.changed() {
                out.restart = true;
                out.changed = true;
            }
            if r.lost_focus() {
                s.tidy();
            }
        });
    });
    theme::group(ui, t("投影"), |g| {
        g.row(t("顯示滑鼠游標"), t("把畫面投出去時，對方看得到你的游標"), |ui| out.changed |= theme::toggle(ui, &mut s.show_cursor).changed());
    });
    theme::group(ui, t("更新"), |g| {
        g.row(t("自動檢查更新"), t("每天查一次，有新版會通知你"), |ui| {
            out.changed |= theme::toggle(ui, &mut s.auto_check_updates).changed();
        });
        let last = if env.update_checking {
            t("正在檢查…").to_string()
        } else if let Some(ts) = env.last_update_check.or(s.last_update_check) {
            tf("上次檢查：{time}", &[("time", &crate::update::time_ago(crate::update::unix_now().saturating_sub(ts)))])
        } else {
            t("尚未檢查").to_string()
        };
        g.row(t("檢查更新"), &last, |ui| {
            if theme::ghost_button(ui, None, t("立即檢查")).clicked() {
                out.check_updates_now = true;
            }
        });
    });
    theme::group(ui, t("關於"), |g| {
        g.row(&format!("ZapCast v{}", env!("CARGO_PKG_VERSION")), t("在同一個網路上，把畫面投到另一台電腦"), |_| {});
        g.row(t("回報問題"), t("匯出一個壓縮檔，回報時附上就好。PIN 和配對金鑰會先拿掉"), |ui| {
            if theme::ghost_button(ui, None, t("匯出診斷資訊")).clicked() {
                out.export_diagnostics = true;
            }
        });
    });
}

fn receive(ui: &mut Ui, s: &mut Settings, env: &Env, out: &mut Out) {
    let p = pal(ui.ctx());
    theme::group(ui, "", |g| {
        g.row(t("有人投影過來時先問我"), t("按「接受」之後，對方的畫面才會出現"), |ui| out.changed |= theme::toggle(ui, &mut s.confirm_required).changed());
        g.row(t("需要 PIN"), t("對方要輸入 4 位數字才能投影過來"), |ui| {
            let before = s.pin_mode;
            let name = |m: PinMode| match m {
                PinMode::Off => t("關閉"),
                PinMode::Fixed => t("固定"),
                PinMode::Random => t("每次隨機"),
            };
            egui::ComboBox::from_id_salt("pin").width(150.0).selected_text(name(s.pin_mode)).show_ui(ui, |ui| {
                for m in [PinMode::Off, PinMode::Fixed, PinMode::Random] {
                    ui.selectable_value(&mut s.pin_mode, m, name(m));
                }
            });
            if before != s.pin_mode {
                out.restart = true;
                out.changed = true;
            }
        });
        if s.pin_mode == PinMode::Fixed {
            g.row(t("固定 PIN"), t("4 位數字"), |ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut s.fixed_pin).desired_width(80.0).margin(Margin::symmetric(10, 6)).font(bold(16.0)).char_limit(4));
                if r.changed() {
                    s.fixed_pin.retain(|c| c.is_ascii_digit());
                    out.restart = true;
                    out.changed = true;
                }
                if r.lost_focus() {
                    s.tidy();
                }
            });
        }
    });
    theme::group(ui, "AirPlay", |g| {
        g.row(t("接收 AirPlay"), t("讓 iPhone、iPad、Mac 投影到這台"), |ui| {
            if theme::toggle(ui, &mut s.airplay_enabled).changed() {
                out.restart = true;
                out.changed = true;
            }
        });
    });
    if s.airplay_enabled {
        if env.uxplay_standalone && env.uxplay_machine_override {
            note(ui, t("這台電腦有全機的 uxplay-windows 參數檔，ZapCast 寫入的裝置名稱與 PIN 可能不會生效。"), p.muted);
        }
        if env.uxplay.is_none() {
            uxplay_guide(ui, &env.uxplay_install);
            ui.add_space(4.0);
        }
        note(ui, t("電視本身就有 AirPlay 的話，可以關掉這項，iPhone 清單就只會看到電視那一台。"), p.muted);
    }
    theme::group(ui, "Miracast", |g| {
        g.row(t("接收 Miracast"), t("讓沒裝 ZapCast 的 Windows 筆電、Android 手機投影到這台"), |ui| {
            if theme::toggle(ui, &mut s.miracast_enabled).changed() {
                out.restart = true;
                out.changed = true;
            }
        });
    });
    if s.miracast_enabled {
        note(ui, env.miracast_probe, if env.miracast_ready { p.muted } else { p.warn });
        note(ui, t("Miracast 的 PIN 由 Windows 產生，不是上面那組。延遲通常比用 ZapCast 投影高。"), p.muted);
    }
    theme::group(ui, t("手機和瀏覽器"), |g| {
        g.row(t("允許手機或瀏覽器投影過來"), t("待機畫面會顯示 QR 碼，掃了就能投，不用裝軟體"), |ui| {
            if theme::toggle(ui, &mut s.web_receive_enabled).changed() {
                out.restart = true;
                out.changed = true;
            }
        });
    });
    theme::group(ui, t("待機"), |g| {
        g.row(t("待機時保持螢幕開啟"), t("等人投影過來的時候，不讓螢幕關閉或電腦睡眠"), |ui| out.changed |= theme::toggle(ui, &mut s.keep_awake_standby).changed());
    });
    theme::group(ui, t("在背景接收"), |g| {
        g.row(t("關閉視窗時保持接收"), t("按關閉只會縮到工作列，別人還是可以投影過來"), |ui| {
            out.changed |= theme::toggle(ui, &mut s.keep_receiver_resident).changed();
        });
        g.row(t("啟動後先最小化"), t("上次是接收模式時，打開後先縮到工作列"), |ui| {
            out.changed |= theme::toggle(ui, &mut s.receiver_start_minimized).changed();
        });
        #[cfg(windows)]
        g.row(t("開機時自動啟動"), t("登入 Windows 後自動打開 ZapCast"), |ui| {
            if theme::toggle(ui, &mut s.receiver_autostart).changed() {
                out.autostart = true;
                out.changed = true;
            }
        });
        if s.keep_receiver_resident {
            g.row(t("結束 ZapCast"), t("完全關閉，不再接收投影"), |ui| {
                if theme::ghost_button(ui, None, t("結束")).clicked() {
                    out.quit_app = true;
                }
            });
        }
    });
}

/// UxPlay is missing: install steps. Also shown on the first-run page. The app
/// looks for it every few seconds, so there is no "check again" button.
pub fn uxplay_guide(
    ui: &mut Ui,
    install: &std::sync::Arc<std::sync::Mutex<crate::uxplay_setup::InstallState>>,
) {
    use crate::i18n::tf;
    use crate::uxplay_setup::{command_text, install_command, start_install, InstallState, GUIDE_URL, WINDOWS_DOWNLOAD_URL};
    let p = pal(ui.ctx());
    let state = install.lock().unwrap().clone();
    let cmd = install_command();
    let note = |ui: &mut Ui, text: String, color| self::note(ui, &text, color);

    let windows_missing = cfg!(windows) && cmd.is_none();
    let action = match (&cmd, &state) {
        (Some(_), InstallState::Running) => None,
        (Some(_), _) => Some(t("自動安裝 UxPlay")),
        (None, _) if windows_missing => Some(t("打開下載頁")),
        (None, _) => None,
    };
    let missing = if windows_missing {
        t("要接收 iPhone、iPad、Mac 的畫面，請先安裝免費的 uxplay-windows。")
    } else {
        t("找不到 UxPlay，接收 AirPlay 需要另外安裝。請把 uxplay 放在 ZapCast 同一個資料夾，或加到 PATH。")
    };
    if theme::info_bar(ui, p.warn, missing, action) {
        if let Some(c) = cmd.clone() {
            start_install(c, install.clone(), ui.ctx().clone());
        } else if windows_missing {
            ui.ctx().open_url(egui::OpenUrl::new_tab(WINDOWS_DOWNLOAD_URL));
        }
    }
    ui.add_space(4.0);
    match &cmd {
        Some(c) => note(ui, tf("會執行：{cmd}", &[("cmd", &command_text(c))]), p.muted),
        None if cfg!(windows) => {
            note(ui, t("1. 在下載頁點 uxplaywindows-installer.msi，下載後打開安裝。").to_string(), p.muted);
            note(ui, t("2. Windows 若跳出藍色警示，點「其他資訊」再點「仍要執行」。這個安裝檔沒有數位簽章，所以會被提醒。").to_string(), p.muted);
            note(ui, t("3. Windows 問要不要允許網路存取時，按「允許」。").to_string(), p.muted);
            note(ui, t("4. 裝好後不用做別的，ZapCast 幾秒內會自動接上。").to_string(), p.muted);
        }
        None if cfg!(target_os = "macos") => note(ui, t("先安裝 Homebrew（照 brew.sh 首頁的指令），再到「終端機」執行 brew install uxplay。").to_string(), p.muted),
        None => note(ui, t("用系統的套件管理員安裝 uxplay，例如 Ubuntu 執行 sudo apt install uxplay，Fedora 執行 sudo dnf install uxplay。").to_string(), p.muted),
    }
    match &state {
        InstallState::Running => {
            ui.horizontal(|ui| {
                ui.spinner();
                note(ui, t("正在安裝 UxPlay…").to_string(), p.text);
            });
        }
        InstallState::Done(Ok(())) => note(ui, t("UxPlay 安裝完成，幾秒內會自動接上，不用重開 ZapCast").to_string(), p.ok),
        InstallState::Done(Err(e)) => note(ui, tf("安裝失敗：{err}", &[("err", e)]), p.danger),
        InstallState::Idle => {}
    }
    if theme::link(ui, t("打開 UxPlay 說明文件")).clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(GUIDE_URL));
    }
}

/// Things most people never need to touch.
fn advanced(ui: &mut Ui, s: &mut Settings, env: &Env, out: &mut Out) {
    use zapcast_core::update::Channel;
    theme::group(ui, t("效能"), |g| {
        g.row(t("投影時用顯示卡加速"), t("比較順也比較省電。對方看到的畫面不正常時，關掉試試"), |ui| out.changed |= theme::toggle(ui, &mut s.allow_hardware_encoding).changed());
        g.row(t("接收時用顯示卡加速"), t("比較順也比較省電。收到的畫面破圖或全黑時，關掉試試"), |ui| {
            if theme::toggle(ui, &mut s.allow_hardware_decoding).changed() {
                out.restart = true;
                out.changed = true;
            }
        });
        g.row(t("降低顯示延遲"), t("畫面可能出現橫向的裂痕；重開 ZapCast 後生效"), |ui| out.changed |= theme::toggle(ui, &mut s.allow_tearing).changed());
        g.row(t("顯示連線數據"), t("接收時在右上角顯示延遲、流量和每秒張數"), |ui| out.changed |= theme::toggle(ui, &mut s.show_stats).changed());
    });
    theme::group(ui, t("更新"), |g| {
        #[cfg(windows)]
        g.row(t("閒置時自動安裝"), t("超過 10 分鐘沒有投影時，自動裝好下載完的新版"), |ui| {
            out.changed |= theme::toggle(ui, &mut s.idle_auto_install).changed();
        });
        g.row(t("更新頻道"), t("測試版比較早拿到新功能，但可能不穩定"), |ui| {
            let before = s.update_channel;
            let name = |c: Channel| match c {
                Channel::Stable => t("正式版"),
                Channel::Prerelease => t("測試版"),
            };
            egui::ComboBox::from_id_salt("update-channel").width(150.0).selected_text(name(s.update_channel)).show_ui(ui, |ui| {
                for c in [Channel::Stable, Channel::Prerelease] {
                    ui.selectable_value(&mut s.update_channel, c, name(c));
                }
            });
            if before != s.update_channel {
                out.update_channel = true;
                out.changed = true;
            }
        });
    });
    theme::group(ui, t("疑難排解"), |g| {
        g.row(t("軟體檢查"), t("看看 AirPlay 等功能需要的軟體裝好了沒"), |ui| {
            if theme::ghost_button(ui, None, t("打開")).clicked() {
                out.open_setup = true;
            }
        });
        if let Some(path) = &env.uxplay {
            g.row(t("AirPlay 元件（UxPlay）"), path, |_| {});
        }
        g.row(t("記錄檔"), t("找問題時給技術人員看的"), |ui| {
            if theme::ghost_button(ui, None, t("打開資料夾")).clicked() {
                out.open_log_folder = true;
            }
        });
    });
}

fn note(ui: &mut Ui, text: &str, color: egui::Color32) {
    ui.add(egui::Label::new(egui::RichText::new(text).size(12.5).color(color)).wrap());
}

fn network(ui: &mut Ui, s: &mut Settings, env: &Env, out: &mut Out) {
    let p = pal(ui.ctx());
    let before = s.nic.clone();
    theme::group(ui, "", |g| {
        let mut auto = s.nic == NicChoice::Auto;
        g.row(t("自動選擇網路"), t("建議開啟。會略過 VPN 和虛擬網卡"), |ui| {
            if theme::toggle(ui, &mut auto).changed() {
                s.nic = if auto { NicChoice::Auto } else { NicChoice::Many(env.auto_nics.clone()) };
            }
        });
        if s.nic != NicChoice::Auto {
            let mut names: Vec<String> = match &s.nic {
                NicChoice::Many(v) => v.clone(),
                NicChoice::Single(n) => vec![n.clone()],
                _ => vec![],
            };
            for (name, ip) in &env.nics {
                let mut on = names.contains(name);
                g.row(name, ip, |ui| {
                    if theme::toggle(ui, &mut on).changed() {
                        if on {
                            names.push(name.clone());
                        } else {
                            names.retain(|n| n != name);
                        }
                    }
                });
            }
            s.nic = NicChoice::Many(names);
        }
    });
    if s.nic != NicChoice::Auto {
        note(ui, t("搜尋和接收只用選到的網卡。電腦開 Wi‑Fi 熱點時，熱點那張（常叫「區域連線* 數字」）也要選。"), p.muted);
    }
    if before != s.nic {
        out.restart = true;
        out.changed = true;
    }
    theme::group(ui, t("找不到裝置？"), |g| {
        g.row(t("兩台要連到同一個網路"), t("公司或飯店的網路常會擋住裝置互相尋找，這時可以在投影頁直接輸入對方的 IP 位址"), |_| {});
        if cfg!(windows) {
            g.row(t("防火牆要允許 ZapCast"), t("在清單裡找到 ZapCast，把「私人」打勾。兩台都要檢查"), |ui| {
                out.open_firewall |= theme::ghost_button(ui, None, t("打開防火牆設定")).clicked();
            });
        }
    });
}

fn trusted(ui: &mut Ui, s: &mut Settings, out: &mut Out) {
    let p = pal(ui.ctx());
    let empty = |g: &mut theme::Group| g.custom(|ui| {
        ui.label(egui::RichText::new(t("還沒有")).size(13.5).color(p.muted));
    });
    let mut revoke = None;
    theme::group(ui, t("投影到這台的電腦"), |g| {
        if s.trusted_publishers.peers.is_empty() {
            empty(g);
        }
        for (id, peer) in &s.trusted_publishers.peers {
            g.row(&peer.name, t("用 PIN 配對過，下次不用再輸入"), |ui| {
                if theme::ghost_button(ui, None, t("移除")).clicked() {
                    revoke = Some(id.clone());
                }
            });
        }
    });
    if let Some(id) = revoke.take() {
        s.trusted_publishers.revoke(&id);
        out.changed = true;
    }
    theme::group(ui, t("配對過的接收端"), |g| {
        if s.paired_viewers.peers.is_empty() {
            empty(g);
        }
        for (id, peer) in &s.paired_viewers.peers {
            g.row(&peer.name, t("投影過去時記住的"), |ui| {
                if theme::ghost_button(ui, None, t("忘記")).clicked() {
                    revoke = Some(id.clone());
                }
            });
        }
    });
    if let Some(id) = revoke {
        s.paired_viewers.revoke(&id);
        out.changed = true;
    }
    theme::group(ui, "AirPlay", |g| {
        g.row(t("iPhone 的 AirPlay 配對紀錄"), t("清除後 iPhone 要重新配對"), |ui| {
            if theme::ghost_button(ui, None, t("清除")).clicked() {
                out.clear_airplay_pairing = true;
                out.restart = true;
            }
        });
    });
}
