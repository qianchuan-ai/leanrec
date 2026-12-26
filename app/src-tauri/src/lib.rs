// LeanRec Slint 版：现代原生 UI（无 WebView2），录制核心仍在独立子进程。
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};

mod core;
mod recorder;
mod targets;

use crate::core::{encode_command, CoreState, RecordOptions};

static CORE_STATE: OnceLock<Mutex<CoreState>> = OnceLock::new();
static CORE_STDIN: OnceLock<Mutex<Option<ChildStdin>>> = OnceLock::new();
static CORE_CHILD: Mutex<Option<Child>> = Mutex::new(None);
static LAST_TARGETS: Mutex<Vec<targets::Target>> = Mutex::new(Vec::new());
static USER_PICKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn state() -> &'static Mutex<CoreState> {
    CORE_STATE.get_or_init(|| Mutex::new(CoreState::default()))
}

fn core_stdin() -> &'static Mutex<Option<ChildStdin>> {
    CORE_STDIN.get_or_init(|| Mutex::new(None))
}

fn send_core(value: serde_json::Value) -> Result<(), String> {
    eprintln!("[pipe] {}", value);
    let line = encode_command(&value);
    let mut guard = core_stdin().lock().map_err(|e| e.to_string())?;
    let stdin = guard.as_mut().ok_or("录制核心未运行")?;
    stdin.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    stdin.flush().map_err(|e| e.to_string())
}

/// 启动 core 子进程（自身可执行文件 + --core）
fn spawn_core_process() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = Command::new(exe)
        .arg("--core")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .spawn()
        .map_err(|e| format!("启动录制核心失败：{e}"))?;

    let stdout = child.stdout.take().ok_or("无法读取核心输出")?;
    let stdin = child.stdin.take().ok_or("无法写入核心命令")?;
    if let Ok(mut g) = core_stdin().lock() {
        *g = Some(stdin);
    }
    if let Ok(mut g) = CORE_CHILD.lock() {
        *g = Some(child);
    }

    // 后台线程读取核心状态（每行一个 JSON）
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(st) = serde_json::from_str::<CoreState>(&line) {
                if let Ok(mut g) = state().lock() {
                    *g = st;
                }
            }
        }
    });
    Ok(())
}

// ---------------------------------------------------------------- 录制控制

pub(crate) fn start_recording(options: RecordOptions) -> Result<(), String> {
    send_core(serde_json::json!({ "cmd": "start", "options": options }))
}

pub(crate) fn stop_recording() -> Result<(), String> {
    send_core(serde_json::json!({ "cmd": "stop" }))
}

/// 父进程视角的录制状态（由 core 子进程 stdout 驱动更新）
pub(crate) fn ui_state() -> CoreState {
    state().lock().map(|g| g.clone()).unwrap_or_default()
}

// ---------------------------------------------------------------- 全局快捷键

/// 独立线程注册 Ctrl+Shift+R（绑线程消息队列，无需窗口），通过通道通知主循环。
fn start_hotkey_thread() -> mpsc::Receiver<()> {
    let (tx, rx) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, MOD_CONTROL, MOD_SHIFT};
        use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

        unsafe {
            // hwnd = NULL：热键绑定本线程消息队列，GetMessage 即可收到 WM_HOTKEY
            let _ = RegisterHotKey(None, 1, MOD_CONTROL | MOD_SHIFT, 0x52);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if msg.message == WM_HOTKEY && msg.wParam.0 == 1 {
                    let _ = tx.send(());
                }
            }
        }
    });
    rx
}

// ---------------------------------------------------------------- 输出目录

/// 配置文件位置：%APPDATA%\LeanRec\output.txt（存自定义输出目录）
fn config_file() -> Option<std::path::PathBuf> {
    let base = std::env::var("APPDATA").ok()?;
    Some(std::path::PathBuf::from(base).join("LeanRec").join("output.txt"))
}

fn load_output_dir() -> Option<String> {
    config_file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn save_output_dir(dir: &str) {
    if let Some(p) = config_file() {
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(p, dir);
    }
}

/// 原生文件夹选择对话框（SHBrowseForFolderW），返回选中的目录路径
fn pick_folder(parent_hwnd: windows::Win32::Foundation::HWND) -> Option<String> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListW};

    unsafe {
        let mut display = [0u16; 260];
        let title: Vec<u16> = "选择录屏保存目录\0".encode_utf16().collect();
        let mut bi = BROWSEINFOW {
            hwndOwner: parent_hwnd,
            pidlRoot: std::ptr::null_mut(),
            pszDisplayName: windows::core::PWSTR(display.as_mut_ptr()),
            lpszTitle: windows::core::PCWSTR(title.as_ptr()),
            ulFlags: 0x0000_0040, // BIF_NEWDIALOGSTYLE：带编辑框的现代界面
            lpfn: None,
            lParam: windows::Win32::Foundation::LPARAM(0),
            iImage: 0,
        };
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut path = [0u16; 260];
        let ok = SHGetPathFromIDListW(pidl, &mut path);
        let _ = CoTaskMemFree(Some(pidl.cast()));
        if ok.as_bool() {
            Some(String::from_utf16_lossy(&path).trim_end_matches('\0').to_string())
        } else {
            None
        }
    }
}

// ---------------------------------------------------------------- UI 选项采集

fn current_options(app: &App) -> RecordOptions {
    let targets = LAST_TARGETS.lock().map(|g| g.clone()).unwrap_or_default();
    let picked = USER_PICKED.load(std::sync::atomic::Ordering::SeqCst);
    let sel = app.get_target_index();
    let t = if picked {
        targets.get(sel.max(0) as usize).cloned()
    } else {
        targets.iter().find(|t| t.kind == "monitor").cloned()
    }
    .or_else(|| targets.first().cloned())
    .unwrap_or_else(|| targets::Target {
        kind: "monitor".into(),
        id: 0,
        label: "整个屏幕 1".into(),
    });

    let q = app.get_quality();
    RecordOptions {
        target_kind: t.kind.clone(),
        target_id: t.id,
        capture_cursor: app.get_opt_cursor(),
        system_audio: app.get_opt_sysaudio(),
        microphone: app.get_opt_mic(),
        width: if q == 0 { 1920 } else { 1280 },
        height: if q == 0 { 1080 } else { 720 },
        fps: 30,
        bitrate: if q == 0 { 6_000_000 } else { 3_000_000 },
        output_dir: {
            let d = app.get_output_dir();
            if d.is_empty() { None } else { Some(d.as_str().to_string()) }
        },
    }
}

// ---------------------------------------------------------------- 入口

slint::include_modules!();

pub fn run() {
    if let Err(e) = spawn_core_process() {
        eprintln!("[LeanRec] core spawn failed: {e}");
    }
    let targets = targets::build_all_targets();
    if let Ok(mut g) = LAST_TARGETS.lock() {
        *g = targets.clone();
    }

    let app = App::new().expect("UI 初始化失败");

    // 恢复上次的自定义输出目录（空 = 用默认 Videos\LeanRec）
    if let Some(dir) = load_output_dir() {
        app.set_output_dir(dir.as_str().into());
    }

    // 下拉目标列表（显示器在前、窗口在后）
    let labels: Vec<slint::SharedString> =
        targets.iter().map(|t| t.label.as_str().into()).collect();
    app.set_targets(slint::ModelRc::from(labels.as_slice()));

    // 开始录制
    let app_weak = app.as_weak();
    let app_weak_browse = app_weak.clone();
    app.on_start_requested(move || {
        let app = app_weak.upgrade().expect("app gone");
        if let Err(e) = start_recording(current_options(&app)) {
            eprintln!("[LeanRec] start failed: {e}");
        }
    });

    // 停止录制
    app.on_stop_requested(move || {
        if let Err(e) = stop_recording() {
            eprintln!("[LeanRec] stop failed: {e}");
        }
    });

    // 打开输出文件夹（优先自定义目录）
    app.on_open_folder_requested(move || {
        let st = ui_state();
        let path = if !st.output.is_empty() {
            st.output.clone()
        } else if let Some(dir) = load_output_dir() {
            dir
        } else {
            std::env::var("USERPROFILE")
                .map(|h| format!("{}\\Videos\\LeanRec", h))
                .unwrap_or_else(|_| "Videos\\LeanRec".into())
        };
        if let Some(dir) = std::path::Path::new(&path).parent() {
            let _ = std::process::Command::new("explorer").arg(dir).spawn();
        }
    });

    // 浏览选择输出目录：原生对话框 → 更新 UI + 持久化
    app.on_browse_folder_requested(move || {
        if let Some(dir) = pick_folder(windows::Win32::Foundation::HWND(std::ptr::null_mut())) {
            save_output_dir(&dir);
            let app = app_weak_browse.upgrade().expect("app gone");
            app.set_output_dir(dir.as_str().into());
        }
    });

    // 下拉选择：标记用户手动选过目标（未选则强制整个屏幕）
    app.on_target_selected(|_index| {
        USER_PICKED.store(true, std::sync::atomic::Ordering::SeqCst);
    });

    // 状态轮询定时器（300ms）：刷新 UI + 处理快捷键通知
    let rx = start_hotkey_thread();
    let app_weak = app.as_weak();
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(300),
        move || {
            // 快捷键：与按钮同一逻辑
            if rx.try_recv().is_ok() {
                let st = ui_state();
                if st.recording || st.saving {
                    let _ = stop_recording();
                } else if let Some(app) = app_weak.upgrade() {
                    let _ = start_recording(current_options(&app));
                }
            }

            // 刷新状态 UI
            let st = ui_state();
            let Some(app) = app_weak.upgrade() else { return };
            let status = if st.saving {
                "状态：正在保存…".to_string()
            } else if st.recording {
                format!(
                    "状态：● 录制中 · {}",
                    fmt_dur(elapsed(st.started_at))
                )
            } else if !st.error.is_empty() {
                format!("状态：出错 — {}", st.error)
            } else if st.output.is_empty() {
                    "状态：就绪".to_string()
            } else {
                "状态：已保存 ✓".to_string()
            };
            app.set_recording(st.recording);
            app.set_rec_pulse(!app.get_rec_pulse()); // 录制中按钮呼吸闪烁
            app.set_status_text(status.as_str().into());
            app.set_output_path(st.output.as_str().into());
        },
    );

    app.run();
}

pub(crate) fn elapsed(started: u64) -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        .saturating_sub(started)
}

pub(crate) fn fmt_dur(sec: u64) -> String {
    format!("{:02}:{:02}:{:02}", sec / 3600, (sec % 3600) / 60, sec % 60)
}

/// 核心模式入口（LeanRec.exe --core）
pub fn run_core() {
    core::run_core();
}