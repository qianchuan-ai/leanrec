// 录制执行端：自建消费循环，不使用 win_native_media::Pipeline。
//
// 为什么不用 crate 的 Pipeline：
// crate 的 record_consumer 把视频/音频写进同一个 IMFSinkWriter。系统无声时
// WASAPI loopback 可能一包都不产出，音频轨时间戳永远不推进，sink writer 的
// 交错写与 Finalize 就会永久等待 —— 表现为 stop() 不返回、产物只有 79 字节
// （ftyp + 空 mdat，没有 moov）。本机实测：无音频轨时 5 秒产出 1.1MB 正常，
// 带系统声必挂死。
//
// 这里改成自己控制写入节奏：
// 1. 视频时间轴以 WGC 首帧为 0（crate 的 CapturedFrame.timestamp 已是相对值）。
// 2. 音频时间轴与视频共用同一个 0 点；每写一帧视频，就把音频推进到「视频时间
//    + 一点余量」，缺口用静音 PCM 补齐 —— 保证音频轨永远有连续、单调递增的
//    样本时间戳，不会出现「一轨静止」的交错死锁。
// 3. 真实采集到的 PCM 按到达顺序填进音频帧位，所以有声音时就是真声音，
//    没声音时填静音。两者在时间轴上的偏差就是回环延迟（几十毫秒量级）。
//
// 停止流程全部自己掌控，因此 stop() 一定返回。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use win_native_media::audio::aac::AacEncoder;
use win_native_media::audio::capture as acap;
use win_native_media::capture::{self, CaptureConfig};
use win_native_media::encoder::mf_h264::MfH264Encoder;
use win_native_media::mux::{AudioTrack, Mp4Recorder};
use win_native_media::{AudioSource, CaptureTarget, VideoConfig};

/// AAC 一帧的采样数（MPEG-4 AAC-LC 固定 1024）。
const AAC_FRAME_SAMPLES: u64 = 1024;
/// 视频比音频多推进的余量（秒）。留一点给回环采集延迟。
const AUDIO_LEAD: Duration = Duration::from_millis(60);

pub struct RecordSpec {
    pub target_kind: String,
    pub target_id: isize,
    pub capture_cursor: bool,
    pub system_audio: bool,
    pub microphone: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    pub output: String,
}

pub struct RecordHandle {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<Result<String, String>>>,
    done: Arc<Mutex<Option<Result<String, String>>>>,
}

impl RecordHandle {
    /// 请求停止并等待录制收尾。**一定返回**。
    pub fn stop(&mut self) -> Result<String, String> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(w) = self.worker.take() {
            match w.join() {
                Ok(r) => return r,
                Err(_) => return Err("录制线程异常退出".into()),
            }
        }
        let done = self.done.lock().map(|g| g.clone()).unwrap_or(None);
        done.unwrap_or_else(|| Err("录制未启动".into()))
    }
}

/// 主屏尺寸（用于钳制录制分辨率）
fn primary_screen_size() -> (u32, u32) {
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
        (
            GetSystemMetrics(SM_CXSCREEN).max(16) as u32,
            GetSystemMetrics(SM_CYSCREEN).max(16) as u32,
        )
    }
}

/// 启动一次录制。立即返回句柄，编码/写入在后台线程进行。
pub fn start(spec: RecordSpec) -> Result<RecordHandle, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let done: Arc<Mutex<Option<Result<String, String>>>> = Arc::new(Mutex::new(None));
    let stop_c = stop.clone();
    let done_c = done.clone();

    let worker = std::thread::spawn(move || {
        let r = run_recording(&spec, &stop_c);
        if let Ok(mut g) = done_c.lock() {
            *g = Some(r.clone());
        }
        r
    });

    Ok(RecordHandle {
        stop,
        worker: Some(worker),
        done,
    })
}

fn run_recording(spec: &RecordSpec, stop: &AtomicBool) -> Result<String, String> {
    let target = if spec.target_kind == "window" {
        CaptureTarget::Window(spec.target_id)
    } else {
        CaptureTarget::Monitor(spec.target_id.max(0) as usize)
    };
    // 按主屏实际尺寸钳制分辨率：请求超过屏幕大小时 WGC 帧池与编码器尺寸不匹配，
    // 编码器拿不到合法帧（SPS/PPS 出不来）。宁可降档也不失败。
    let (sw, sh) = primary_screen_size();
    let vcfg = VideoConfig {
        width: (spec.width.max(16) & !1).min(sw.max(16) & !1),
        height: (spec.height.max(16) & !1).min(sh.max(16) & !1),
        fps: spec.fps.clamp(10, 60),
        bitrate: spec.bitrate.clamp(500_000, 20_000_000),
        keyframe_interval: spec.fps.clamp(10, 60) * 2,
    };

    // ---- 画面采集 ----
    let (session, frame_rx) = capture::start(
        CaptureConfig {
            target,
            capture_cursor: spec.capture_cursor,
        },
        8,
    )
    .map_err(|e| format!("屏幕采集失败：{e}"))?;

    let mut encoder =
        MfH264Encoder::new(session.device(), vcfg).map_err(|e| format!("编码器启动失败：{e}"))?;

    // 预热：编码到拿到 SPS/PPS 为止（MP4 需要 avcC）。
    let mut warmup: Vec<win_native_media::encoder::EncodedSample> = Vec::new();
    let mut fed = 0usize;
    while encoder.parameter_sets().sps.is_empty() && fed < 120 {
        if stop.load(Ordering::SeqCst) {
            return Err("录制已取消".into());
        }
        match frame_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(frame) => {
                let mut out = Vec::new();
                encoder
                    .encode(&frame.texture, frame.timestamp, &mut out)
                    .map_err(|e| format!("编码失败：{e}"))?;
                fed += 1;
                warmup.extend(out);
            }
            Err(_) => break,
        }
    }
    if encoder.parameter_sets().sps.is_empty() {
        return Err("编码器未产生 SPS/PPS".into());
    }
    let params = encoder.parameter_sets().clone();

    // ---- 音频采集 ----
    // loopback / 麦克风各自独立。任一失败都只是少一条轨，不影响出片。
    let mut feeders: Vec<AudioFeeder> = Vec::new();
    let mut tracks: Vec<AudioTrack> = Vec::new();

    for (source, want) in [
        (AudioSource::SystemLoopback, spec.system_audio),
        (AudioSource::Microphone, spec.microphone),
    ] {
        if !want {
            continue;
        }
        let Ok((cap, rx)) = acap::start(source, 64) else {
            continue;
        };
        let Ok(enc) = AacEncoder::new(cap.sample_rate, cap.channels, 128_000) else {
            continue;
        };
        let index = tracks.len();
        tracks.push(AudioTrack {
            sample_rate: cap.sample_rate,
            channels: cap.channels,
            asc: enc.audio_specific_config().to_vec(),
            bitrate: 128_000,
        });
        feeders.push(AudioFeeder::new(index, cap, rx, enc));
    }

    let mut recorder = Mp4Recorder::with_audio(&spec.output, &vcfg, &params, &tracks)
        .map_err(|e| format!("打开输出文件失败：{e}"))?;

    // ---- 写入预热帧 ----
    // 视频样本时间戳必须严格递增：编码器偶尔会对同一输入帧产出多个样本
    // （共享同一 pts），MP4 的 DTS 就不单调了。写入前统一做单调化。
    let mut last_video_ns: i64 = -1;
    let mut write_video = |rec: &mut Mp4Recorder, s: &win_native_media::encoder::EncodedSample| {
        let mut ts = s.timestamp;
        let ns = ts.as_nanos() as i64;
        if ns <= last_video_ns {
            // 重复/回退的时间戳：向前推到上一帧之后 1 纳秒量级。
            ts = Duration::from_nanos((last_video_ns + 1).max(0) as u64);
        }
        last_video_ns = ts.as_nanos() as i64;
        let mono = win_native_media::encoder::EncodedSample {
            data: s.data.clone(),
            timestamp: ts,
            is_keyframe: s.is_keyframe,
        };
        rec.write(&mono).map_err(|e| format!("写入失败：{e}"))
    };
    for s in &warmup {
        write_video(&mut recorder, s).map_err(|e| e)?;
    }

    // ---- 主循环 ----
    let frame_dur = Duration::from_nanos(1_000_000_000 / vcfg.fps.max(1) as u64);
    let mut last_video_pts = Duration::ZERO;
    let mut encode_failed = false;

    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let frame = match frame_rx.recv_timeout(Duration::from_millis(200)) {
            Ok(f) => f,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        let pts = frame.timestamp;
        let mut out = Vec::new();
        if encoder.encode(&frame.texture, pts, &mut out).is_err() {
            encode_failed = true;
            break;
        }
        last_video_pts = pts;

        // 先把音频推进到视频时间（+ 余量），再写这一帧视频 —— 保证两轨时间轴
        // 始终交错前进，sink writer 不会被「一轨静止」卡住。
        let target = pts + AUDIO_LEAD;
        for f in feeders.iter_mut() {
            let _ = f.advance_to(target, &mut recorder);
        }

        for s in &out {
            write_video(&mut recorder, s).map_err(|e| e)?;
        }
    }

    // ---- 收尾 ----
    let mut tail = Vec::new();
    let _ = encoder.drain(&mut tail);
    for s in &tail {
        write_video(&mut recorder, s).map_err(|e| e)?;
    }

    // 音频补齐到视频结束时刻，让音轨时长和视频对齐。
    let end_pts = last_video_pts + frame_dur;
    for f in feeders.iter_mut() {
        let _ = f.advance_to(end_pts, &mut recorder);
        let _ = f.finish(&mut recorder);
    }

    recorder
        .finalize()
        .map_err(|e| format!("收尾失败：{e}"))?;

    if encode_failed {
        return Err("编码过程中出错，已保存可播放的部分文件".into());
    }
    Ok(spec.output.clone())
}

/// 一路音频源：PCM 缓冲 → AAC 帧 → 时间轴对齐写入。
struct AudioFeeder {
    index: usize,
    _cap: acap::AudioCapture,
    rx: std::sync::mpsc::Receiver<win_native_media::AudioBuffer>,
    enc: AacEncoder,
    /// 真实采集到的 PCM 字节缓冲（跨块保留没凑齐的尾巴，不丢弃）。
    pcm: Vec<u8>,
    /// 已喂给编码器的 AAC 块数 —— 每个块 1024 采样，决定输入 pts。
    fed_blocks: u64,
    sample_rate: u32,
    channels: u16,
}

impl AudioFeeder {
    fn new(
        index: usize,
        cap: acap::AudioCapture,
        rx: std::sync::mpsc::Receiver<win_native_media::AudioBuffer>,
        enc: AacEncoder,
    ) -> Self {
        let sample_rate = cap.sample_rate;
        let channels = cap.channels;
        Self {
            index,
            _cap: cap,
            rx,
            enc,
            pcm: Vec::new(),
            fed_blocks: 0,
            sample_rate,
            channels,
        }
    }

    fn bytes_per_frame(&self) -> usize {
        AAC_FRAME_SAMPLES as usize * self.channels as usize * 2
    }

    /// 把音频时间轴推进到 `target`（与视频共用的时间轴）。
    fn advance_to(&mut self, target: Duration, recorder: &mut Mp4Recorder) -> Result<(), String> {
        let target_samples = (target.as_secs_f64() * self.sample_rate as f64) as u64;
        let fed_samples = self.fed_blocks * AAC_FRAME_SAMPLES;
        if target_samples <= fed_samples {
            return Ok(());
        }
        let want_blocks = ((target_samples - fed_samples) / AAC_FRAME_SAMPLES).min(2000);

        // 把当前能拿到的真实 PCM 全部收进来。
        loop {
            match self.rx.try_recv() {
                Ok(buf) => {
                    if !buf.data.is_empty() {
                        self.pcm.extend_from_slice(&buf.data);
                    }
                }
                Err(_) => break,
            }
        }

        let need = self.bytes_per_frame();
        for _ in 0..want_blocks {
            // 凑一块 1024 采样：优先用真实采集，不足则补静音。
            let take = need.min(self.pcm.len());
            let mut block: Vec<u8> = Vec::with_capacity(need);
            block.extend_from_slice(&self.pcm[..take]);
            self.pcm.drain(..take);
            if block.len() < need {
                block.resize(need, 0);
            }

            // 输入块 pts 按已喂块数单调递增；编码器把输入时间戳传给输出帧。
            let pts = Duration::from_secs_f64(
                (self.fed_blocks * AAC_FRAME_SAMPLES) as f64 / self.sample_rate as f64,
            );
            self.fed_blocks += 1;

            let mut out = Vec::new();
            self.enc
                .encode(&block, pts, &mut out)
                .map_err(|e| format!("音频编码失败：{e}"))?;
            // 用编码器输出的时间戳写回（随输入单调递增），保证 DTS 递增。
            for f in &out {
                recorder
                    .write_audio(self.index, &f.data, f.timestamp)
                    .map_err(|e| format!("音频写入失败：{e}"))?;
            }
        }
        Ok(())
    }

    /// 结束前把编码器里剩下的音频吐出来。
    fn finish(&mut self, recorder: &mut Mp4Recorder) -> Result<(), String> {
        let mut out = Vec::new();
        self.enc
            .drain(&mut out)
            .map_err(|e| format!("音频收尾失败：{e}"))?;
        for f in &out {
            recorder
                .write_audio(self.index, &f.data, f.timestamp)
                .map_err(|e| format!("音频写入失败：{e}"))?;
        }
        Ok(())
    }
}
