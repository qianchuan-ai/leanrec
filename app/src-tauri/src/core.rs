// 录制核心：独立进程模式（LeanRec.exe --core）
//
// 设计要点（都是踩坑换来的，勿轻易改动）：
// 1. 录制必须放在**独立进程**里跑：Tauri 宿主进程内嵌 WebView2 后，WASAPI loopback
//    设备探测会阻塞，导致录制消费者线程卡死（视频能编码但不落盘）。
// 2. 录制消费循环由本 crate 自己实现（recorder.rs），**不用** win_native_media 的
//    Pipeline：那个 Pipeline 把音视频写进同一个 IMFSinkWriter，系统无声时音频轨
//    时间戳不推进，Finalize 永久等待（产物只有 79 字节，无 moov）。
// 3. start / stop 用原子标志 + join，不跨异步上下文传递可变状态。
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::recorder::{self, RecordHandle, RecordSpec};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordOptions {
    pub target_kind: String,
    pub target_id: isize,
    pub capture_cursor: bool,
    pub system_audio: bool,
    pub microphone: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    /// 自定义输出目录；None/空 = 默认 Videos\LeanRec
    #[serde(default)]
    pub output_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreState {
    pub recording: bool,
    pub saving: bool,
    pub started_at: u64,
    pub output: String,
    pub error: String,
}

impl Default for CoreState {
    fn default() -> Self {
        Self {
            recording: false,
            saving: false,
            started_at: 0,
            output: String::new(),
            error: String::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "camelCase")]
enum Command {
    Start { options: RecordOptions },
    Stop,
    Toggle { options: Option<RecordOptions> },
    Ping,
}

static STATE: OnceLock<Mutex<CoreState>> = OnceLock::new();
static HANDLE: OnceLock<Mutex<Option<RecordHandle>>> = OnceLock::new();

fn state() -> &'static Mutex<CoreState> {
    STATE.get_or_init(|| Mutex::new(CoreState::default()))
}

fn handle() -> &'static Mutex<Option<RecordHandle>> {
    HANDLE.get_or_init(|| Mutex::new(None))
}

fn emit() {
    let s = state().lock().map(|g| g.clone()).unwrap_or_default();
    let line = serde_json::to_string(&s).unwrap_or_default();
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn set_error(msg: &str) {
    if let Ok(mut s) = state().lock() {
        s.error = msg.to_string();
    }
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn timestamp_string(ts: u64) -> String {
    let shifted = ts + 8 * 3600;
    let days = shifted / 86400;
    let rem = shifted % 86400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let mut y = 1970i64;
    let mut d = days as i64;
    loop {
        let leap = if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 { 366 } else { 365 };
        if d < leap {
            break;
        }
        d -= leap;
        y += 1;
    }
    let mut mo = 1u32;
    for md in [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        let md = if mo == 2 && ((y % 4 == 0 && y % 100 != 0) || y % 400 == 0) { 29 } else { md };
        if d < md as i64 {
            break;
        }
        d -= md as i64;
        mo += 1;
    }
    format!("{:04}{:02}{:02}_{:02}{:02}{:02}", y, mo, d + 1, h, m, s)
}

fn default_output_dir() -> Result<PathBuf, String> {
    let home = std::env::var("USERPROFILE").map_err(|e| e.to_string())?;
    let dir = PathBuf::from(home).join("Videos").join("LeanRec");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// 启动一次录制。立即返回；真正的编码在后台线程。
fn start_session(opts: &RecordOptions) -> Result<(), String> {
    {
        let s = state().lock().map_err(|e| e.to_string())?;
        if s.recording || s.saving {
            return Err("已经在录制中".into());
        }
    }
    let ts = now_secs();
    let output = match opts.output_dir.as_deref().filter(|s| !s.is_empty()) {
        Some(dir) => {
            let p = PathBuf::from(dir);
            std::fs::create_dir_all(&p).map_err(|e| e.to_string())?;
            p.join(format!("leanrec_{}.mp4", timestamp_string(ts)))
        }
        None => default_output_dir()?.join(format!("leanrec_{}.mp4", timestamp_string(ts))),
    };

    let spec = RecordSpec {
        target_kind: opts.target_kind.clone(),
        target_id: opts.target_id,
        capture_cursor: opts.capture_cursor,
        system_audio: opts.system_audio,
        microphone: opts.microphone,
        width: opts.width,
        height: opts.height,
        fps: opts.fps,
        bitrate: opts.bitrate,
        output: output.to_string_lossy().into_owned(),
    };

    let h = recorder::start(spec).map_err(|e| e.to_string())?;
    if let Ok(mut g) = handle().lock() {
        *g = Some(h);
    }
    if let Ok(mut s) = state().lock() {
        s.recording = true;
        s.saving = false;
        s.started_at = ts;
        s.output = output.to_string_lossy().into_owned();
        s.error = String::new();
    }
    Ok(())
}

/// 停止：请求录制线程收尾并 join。join 完成后写 moov，产物可播放。
fn stop_session() -> Result<String, String> {
    let out = {
        let s = state().lock().map_err(|e| e.to_string())?;
        if !s.recording {
            return Err("当前没有录制任务".into());
        }
        s.output.clone()
    };
    if let Ok(mut s) = state().lock() {
        s.saving = true;
        s.recording = false;
    }
    let result = {
        let mut g = handle().lock().map_err(|e| e.to_string())?;
        match g.as_mut() {
            Some(h) => h.stop(),
            None => Err("当前没有录制任务".into()),
        }
    };
    if let Ok(mut s) = state().lock() {
        s.saving = false;
        s.output = out.clone();
    }
    result.map(|_| out)
}

fn default_options() -> RecordOptions {
    RecordOptions {
        target_kind: "monitor".into(),
        target_id: 0,
        capture_cursor: true,
        system_audio: true,
        microphone: false,
        width: 1920,
        height: 1080,
        fps: 30,
        bitrate: 6_000_000,
        output_dir: None,
    }
}

/// 核心进程主循环：stdin 读 JSON 命令，状态写 stdout
pub fn run_core() {
    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cmd: Command = match serde_json::from_str(trimmed) {
            Ok(c) => c,
            Err(e) => {
                set_error(&format!("命令解析失败：{e}"));
                emit();
                continue;
            }
        };
        match cmd {
            Command::Ping => emit(),
            Command::Start { options } => {
                if let Err(e) = start_session(&options) {
                    set_error(&e);
                }
                emit();
            }
            Command::Stop => {
                if let Err(e) = stop_session() {
                    set_error(&e);
                }
                emit();
            }
            Command::Toggle { options } => {
                let recording = state().lock().map(|s| s.recording).unwrap_or(false);
                if recording {
                    if let Err(e) = stop_session() {
                        set_error(&e);
                    }
                } else {
                    let opts = options.unwrap_or_else(default_options);
                    if let Err(e) = start_session(&opts) {
                        set_error(&e);
                    }
                }
                emit();
            }
        }
    }
    // 进程退出前若还在录制，先收尾，避免产物缺 moov。
    let _ = stop_session();
    let _ = Duration::from_millis(1);
}

/// GUI 侧读取核心状态
pub fn core_state() -> CoreState {
    state().lock().map(|g| g.clone()).unwrap_or_default()
}

/// GUI 侧写入核心命令
pub fn encode_command(cmd: &serde_json::Value) -> String {
    format!("{}\n", cmd)
}
