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
    pub miracast_probe: String,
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
    /// Look again for UxPlay / uxplay-windows.
    pub recheck_uxplay: bool,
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
    if let Some(i) = theme::tabs(ui, &[t("一般"), t("接收"), t("投影"), t("網路"), t("信任的裝置")], *tab) {
        *tab = i;
    }
    ui.add_space(10.0);
    egui::ScrollArea::vertical().id_salt(("settings", *tab)).auto_shrink([false, false]).show(ui, |ui| {
        ui.set_width(ui.available_width() - 4.0);
        match *tab {
            0 => general(ui, s, env, &mut out),
            1 => receive(ui, s, env, &mut out),
            2 => cast(ui, s, &mut out),
            3 => network(ui, s, env, &mut out),
            _ => trusted(ui, s, &mut out),
        }
        ui.add_space(16.0);
    });
    out
}

fn general(ui: &mut Ui, s: &mut Settings, env: &Env, out: &mut Out) {
    use crate::i18n::tf;
    use zapcast_core::update::Channel;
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
            if r.lost_focus() {
                out.restart = true;
                out.changed = true;
            }
        });
    });
    theme::group(ui, t("顯示"), |g| {
        g.row(t("顯示延遲、碼率、fps"), t("接收時在畫面右上角顯示"), |ui| out.changed |= theme::toggle(ui, &mut s.show_stats).changed());
        g.row(t("不等垂直同步"), t("延遲更低，但畫面可能撕裂；重開 ZapCast 後生效"), |ui| out.changed |= theme::toggle(ui, &mut s.allow_tearing).changed());
    });
    theme::group(ui, t("更新"), |g| {
        g.row(t("自動檢查更新"), t("啟動後稍候再查，之後每天查一次。不會拖慢開啟"), |ui| {
            out.changed |= theme::toggle(ui, &mut s.auto_check_updates).changed();
        });
        #[cfg(windows)]
        g.row(t("閒置時自動安裝"), t("新版下載完成後，待機超過 10 分鐘且沒有連線才安裝"), |ui| {
            out.changed |= theme::toggle(ui, &mut s.idle_auto_install).changed();
        });
        g.row(t("更新頻道"), t("測試版是 GitHub 上標成預先發布的版本"), |ui| {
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
        let last = if env.update_checking {
            t("正在檢查…").to_string()
        } else if let Some(ts) = env.last_update_check.or(s.last_update_check) {
            tf("上次檢查：{time}", &[("time", &crate::update::format_last_check(Some(ts)))])
        } else {
            t("尚未檢查").to_string()
        };
        g.row(t("立即檢查"), &last, |ui| {
            if theme::ghost_button(ui, None, t("立即檢查")).clicked() {
                out.check_updates_now = true;
            }
        });
    });
    theme::group(ui, t("關於"), |g| {
        g.row(&format!("ZapCast v{}", env!("CARGO_PKG_VERSION")), t("在同一個網路上，把畫面投到另一台電腦"), |_| {});
        g.row(t("前置軟體"), t("檢查 FFmpeg、UxPlay 這些可能要另外裝的軟體"), |ui| {
            if theme::ghost_button(ui, None, t("打開")).clicked() {
                out.open_setup = true;
            }
        });
        g.row(t("匯出診斷資訊"), t("診斷壓縮檔含目前與上次的記錄、版本、網卡與編碼器，PIN、配對金鑰和網頁代碼會先拿掉。回報問題時附上即可。"), |ui| {
            if theme::ghost_button(ui, None, t("匯出診斷資訊")).clicked() {
                out.export_diagnostics = true;
            }
        });
        g.row(t("開啟記錄檔資料夾"), t("記錄檔在 ZapCast 的設定資料夾裡"), |ui| {
            if theme::ghost_button(ui, None, t("開啟記錄檔資料夾")).clicked() {
                out.open_log_folder = true;
            }
        });
    });
}

fn receive(ui: &mut Ui, s: &mut Settings, env: &Env, out: &mut Out) {
    let p = pal(ui.ctx());
    theme::group(ui, "", |g| {
        g.row(t("有人投影過來時先問我"), t("每次有新裝置連過來，先跳出確認"), |ui| out.changed |= theme::toggle(ui, &mut s.confirm_required).changed());
        g.row(t("PIN 配對"), t("電腦投影、iPhone AirPlay 和 Miracast 都會用到"), |ui| {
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
            let bad = s.effective_fixed_pin().is_none();
            let desc = if bad { t("要 4 位數字，否則視同關閉") } else { t("4 位數字") };
            g.row(t("固定 PIN"), desc, |ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut s.fixed_pin).desired_width(80.0).margin(Margin::symmetric(10, 6)).font(bold(16.0)).char_limit(4));
                if r.lost_focus() {
                    out.restart = true;
                    out.changed = true;
                }
            });
        }
        g.row(t("使用顯示卡硬體解碼"), t("Windows 用 D3D11VA 解 H.264 / HEVC，高解析度時比較省 CPU。畫面有問題可以關掉"), |ui| {
            if theme::toggle(ui, &mut s.allow_hardware_decoding).changed() {
                out.restart = true;
                out.changed = true;
            }
        });
    });
    theme::group(ui, "AirPlay", |g| {
        g.row(t("接收 AirPlay"), t("讓 iPhone、iPad、Mac 投影到這台"), |ui| {
            if theme::toggle(ui, &mut s.airplay_enabled).changed() {
                out.restart = true;
                out.changed = true;
            }
        });
        if s.airplay_enabled {
            if let Some(path) = &env.uxplay {
                let desc = if env.uxplay_standalone { t("已偵測到 uxplay-windows，ZapCast 會自動套用裝置名稱與 PIN 設定並啟動 AirPlay") } else { path.as_str() };
                g.row("UxPlay", desc, |_| {});
            }
        }
    });
    if s.airplay_enabled {
        if env.uxplay_standalone {
            ui.label(egui::RichText::new(env.uxplay.as_deref().unwrap_or("")).size(12.5).color(p.muted));
            if env.uxplay_machine_override {
                ui.add_space(4.0);
                ui.label(egui::RichText::new(t("這台電腦有全機的 uxplay-windows 參數檔，ZapCast 寫入的裝置名稱與 PIN 可能不會生效。")).size(12.5).color(p.muted));
            }
            ui.add_space(4.0);
        } else if env.uxplay.is_none() {
            let guide = uxplay_guide(ui, &env.uxplay_install);
            out.recheck_uxplay |= guide.recheck;
            ui.add_space(4.0);
        }
        ui.label(egui::RichText::new(t("電視本身就有 AirPlay 的話，可以關掉這項，iPhone 清單就只會看到電視那一台。")).size(12.5).color(p.muted));
    }
    theme::group(ui, "Miracast", |g| {
        g.row(t("接收 Miracast"), t("讓 Windows 筆電、Android 手機用系統投影連過來。預設關閉"), |ui| {
            if theme::toggle(ui, &mut s.miracast_enabled).changed() {
                out.restart = true;
                out.changed = true;
            }
        });
    });
    if s.miracast_enabled {
        let color = if env.miracast_ready { p.muted } else { p.warn };
        ui.label(egui::RichText::new(&env.miracast_probe).size(12.5).color(color));
        ui.add_space(4.0);
        ui.label(egui::RichText::new(t("Miracast 延遲由發送端決定，通常比 ZapCast 自家協議高。PIN 由 Windows 產生，不是上面那組 4 位數。")).size(12.5).color(p.muted));
        ui.add_space(4.0);
        ui.label(egui::RichText::new(t("需要支援 Wi-Fi Direct 的網卡。可用 netsh wlan show drivers 查看是否支援無線顯示。")).size(12.5).color(p.muted));
    }
    theme::group(ui, t("手機和瀏覽器"), |g| {
        g.row(t("允許手機或瀏覽器投影過來"), t("待機畫面會顯示 QR 碼，可以投螢幕或手機鏡頭。固定 PIN 會當作網頁代碼"), |ui| {
            if theme::toggle(ui, &mut s.web_receive_enabled).changed() {
                out.restart = true;
                out.changed = true;
            }
        });
    });
    theme::group(ui, t("顯示"), |g| {
        g.row(t("待機時保持螢幕開啟"), t("接收端待機時不讓螢幕關閉或進入睡眠"), |ui| out.changed |= theme::toggle(ui, &mut s.keep_awake_standby).changed());
    });
    theme::group(ui, t("常駐"), |g| {
        g.row(t("關閉視窗時保持接收"), t("接收模式關掉視窗會改成最小化，投影不會中斷"), |ui| {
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
            g.row(t("結束 ZapCast"), t("常駐時從這裡結束，接收才會停"), |ui| {
                if theme::ghost_button(ui, None, t("結束")).clicked() {
                    out.quit_app = true;
                }
            });
        }
    });
}

/// Buttons the UxPlay guide asked the app to handle.
#[derive(Debug, Default, Clone, Copy)]
pub struct GuideOut {
    pub recheck: bool,
}

/// UxPlay is missing: install steps. Also shown on the first-run checklist.
pub fn uxplay_guide(
    ui: &mut Ui,
    install: &std::sync::Arc<std::sync::Mutex<crate::uxplay_setup::InstallState>>,
) -> GuideOut {
    use crate::i18n::tf;
    use crate::uxplay_setup::{command_text, install_command, start_install, InstallState, GUIDE_URL, WINDOWS_DOWNLOAD_URL};
    let mut out = GuideOut::default();
    let p = pal(ui.ctx());
    let state = install.lock().unwrap().clone();
    let cmd = install_command();
    let note = |ui: &mut Ui, text: String, color: egui::Color32| {
        ui.add(egui::Label::new(egui::RichText::new(text).size(12.5).color(color)).wrap());
    };

    let windows_missing = cfg!(windows) && cmd.is_none();
    let action = match (&cmd, &state) {
        (Some(_), InstallState::Running) => None,
        (Some(_), _) => Some(t("自動安裝 UxPlay")),
        (None, _) if windows_missing => Some(t("打開下載頁")),
        (None, _) => None,
    };
    let missing = if windows_missing {
        t("找不到 UxPlay。Windows 請安裝 uxplay-windows，或把 uxplay.exe 放在 ZapCast 同一個資料夾，或加到 PATH。")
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
            note(ui, t("1. 下載並安裝 uxplaywindows-installer.msi，或解壓免安裝的 uxplay-windows.zip。").to_string(), p.muted);
            note(ui, t("2. 若 Windows SmartScreen 跳出警示，點「其他資訊」再點「仍要執行」。安裝檔目前沒有程式碼簽章。").to_string(), p.muted);
            note(ui, t("3. 若 Windows 防火牆詢問，請選擇允許。2.0 已內建 mDNSResponder，不必另外安裝 Apple Bonjour。").to_string(), p.muted);
            note(ui, t("4. 裝好後按「重新偵測」。ZapCast 會自動啟動 uxplay-windows，並套用裝置名稱與 PIN。").to_string(), p.muted);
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
    if windows_missing {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if theme::ghost_button(ui, Some(crate::icons::Icon::Download), t("打開下載頁")).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(WINDOWS_DOWNLOAD_URL));
            }
            if theme::ghost_button(ui, Some(crate::icons::Icon::Refresh), t("重新偵測")).clicked() {
                out.recheck = true;
            }
        });
        if theme::link(ui, t("打開 UxPlay 說明文件")).clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(GUIDE_URL));
        }
    } else if theme::link(ui, t("打開 UxPlay 說明文件")).clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(GUIDE_URL));
    }
    out
}

fn cast(ui: &mut Ui, s: &mut Settings, out: &mut Out) {
    theme::group(ui, "", |g| {
        g.row(t("顯示滑鼠游標"), t("對方看得到你的游標"), |ui| out.changed |= theme::toggle(ui, &mut s.show_cursor).changed());
        g.row(t("使用顯示卡硬體編碼"), t("NVIDIA、AMD、Intel 顯示卡可以更省電、更順"), |ui| out.changed |= theme::toggle(ui, &mut s.allow_hardware_encoding).changed());
    });
}

fn network(ui: &mut Ui, s: &mut Settings, env: &Env, out: &mut Out) {
    let p = pal(ui.ctx());
    let before = s.nic.clone();
    theme::group(ui, "", |g| {
        let mut auto = s.nic == NicChoice::Auto;
        g.row(t("自動選擇網卡"), t("用全部實體網卡，略過 VPN 和虛擬網卡"), |ui| {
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
    ui.label(egui::RichText::new(t("搜尋和接收只用選到的網卡。電腦開 Wi‑Fi 熱點時，熱點那張（常叫「區域連線* 數字」）也要選。")).size(12.5).color(p.muted));
    if before != s.nic {
        out.restart = true;
        out.changed = true;
    }
    theme::group(ui, t("找不到裝置？"), |g| {
        g.custom(|ui| {
            ui.add(egui::Label::new(egui::RichText::new(t("Windows 第一次開 ZapCast 會問要不要允許網路存取，私人網路要打勾。沒跳出來或按錯的話，到「Windows 安全性 → 防火牆與網路保護 → 允許應用程式通過防火牆」把 ZapCast 勾起來。")).size(13.5).color(p.text)).wrap());
        });
        g.custom(|ui| {
            ui.add(egui::Label::new(egui::RichText::new(t("兩台要在同一個網段。公司或飯店網路常會擋裝置互相發現，這時可以在投影頁直接輸入對方 IP。")).size(13.5).color(p.text)).wrap());
        });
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
                if theme::ghost_button(ui, None, t("撤銷")).clicked() {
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
