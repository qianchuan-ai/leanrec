# LeanRec · 轻录

<div align="center">

**A 7 MB camera-style screen recorder for Windows.**

Pick a screen or a window. Press the shutter. Your MP4 lands in `Videos\LeanRec`.

[Download](#download) · [Build from source](#build-from-source) · [中文](#中文)

[![Windows 10/11](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D6?logo=windows&logoColor=white)](https://www.microsoft.com/windows)
[![Rust](https://img.shields.io/badge/built%20with-Rust-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Size](https://img.shields.io/badge/exe-7.0%20MB-6ee7a8)](#download)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)

</div>

![LeanRec demo: ready screen, target picker, recording state](README_assets/demo.gif)

## Point and shoot

OBS and ShareX ask you to set up a scene or a workflow before a quick capture. LeanRec uses a camera console: a viewfinder, one shutter button, and toggles for cursor, system audio, and microphone. Pick a target, press the shutter, then press it again to stop.

It ships as one 7.0 MB `LeanRec.exe` (7,335,424 bytes). Copy it anywhere and run it. No installer, no FFmpeg, no WebView2, no account.

| Ready | Pick a target | Recording |
| :---: | :---: | :---: |
| ![Ready screen](README_assets/ui.png) | ![Target picker](README_assets/targets.png) | ![Recording state](README_assets/recording.png) |

## Features

- **Camera console:** viewfinder, shutter, and three toggles for cursor, system audio, and microphone.
- **Screen or window:** capture the whole display or one open window from the target drawer.
- **1080p / 720p presets:** H.264 at 30 fps through Media Foundation (6 Mbps at 1080p, 3 Mbps at 720p).
- **Audio:** WASAPI loopback for system sound, plus an optional microphone track. Both encode to AAC.
- **Global hotkey:** press `Ctrl+Shift+R` to start or stop without switching windows.
- **Output folder:** defaults to `Videos\LeanRec`, remembers a custom folder, and names files `leanrec_YYYYMMDD_HHMMSS.mp4`.
- **Small build:** Rust and Slint compiled into one exe, with Windows recording APIs doing the capture and encoding.

## Download

1. Open [Releases](../../releases/latest) and download `LeanRec-v0.1.0-windows-x64.exe`.
2. Check the file against `SHA256.txt` from the same release.
3. Run the exe. Windows may show a SmartScreen warning because the build is unsigned. Choose **More info → Run anyway** after checking the hash.

The app writes to `%USERPROFILE%\Videos\LeanRec`. Use **更改...** in the app to pick another folder.

OBS fits streaming and multi-source productions. LeanRec fits short captures where you want one button and no project setup.

## How it works

```
Windows Graphics Capture ──▶ D3D11 GPU NV12 ──▶ Media Foundation H.264 ──▶ MP4 + AAC
WASAPI loopback / mic ────────────────────────────────────────────────────────▲
```

- **Capture:** Windows Graphics Capture, so recording does not fall back to slow GDI capture.
- **Encode:** Media Foundation sink writer handles H.264 and AAC. The binary has no FFmpeg dependency.
- **UI:** Slint with the software renderer and system fonts, compiled into the exe. No WebView2 runtime.
- **Process model:** the UI spawns `LeanRec.exe --core` as a child process, so recording keeps running if the UI thread stalls.

## Build from source

Tested toolchain: Rust stable `x86_64-pc-windows-gnu` with WinLibs MinGW-w64 on Windows 11.

```bash
git clone https://github.com/qianchuan-ai/leanrec.git
cd leanrec/app/src-tauri
cargo +stable-x86_64-pc-windows-gnu build --release
# binary: target/release/leanrec.exe
```

If Cargo cannot find the GNU linker, set `target.x86_64-pc-windows-gnu.linker` in `app/.cargo/config.toml` to the path of your `x86_64-w64-mingw32-gcc.exe`.

## Known limitations

- Windows 10/11 x64 only in v0.1.0.
- No region selection, pause/resume, webcam overlay, or editing yet.
- Microphone capture uses the default input device and has no device picker. It needs more real-device testing; open an issue with your mic model if it misbehaves.
- The exe is unsigned, so SmartScreen may warn on first launch.

## Roadmap

- [ ] Instant replay buffer: save the last 15–30 seconds after the fact
- [ ] Region selection
- [ ] Pause and resume
- [ ] Microphone device picker
- [ ] CLI mode for scripted recordings

Contributions are welcome. Open an issue before starting a large change.

---

## 中文

**LeanRec（轻录）：把 Windows 录屏做成一台相机。一个 7.0 MB 的 exe，按下快门就录。**

选屏幕或窗口，点一下红色快门开始，再点一下停止保存。默认存到 `Videos\LeanRec`，文件名带时间戳。界面里可以开关鼠标光标、系统声音、麦克风，也能切换 1080p / 720p 和更换保存目录。

- 无安装包：单个 `LeanRec.exe`，复制到任意目录直接运行
- 无 FFmpeg、无 WebView2、无账号
- 系统声音走 WASAPI loopback，麦克风可选
- `Ctrl+Shift+R` 全局快捷键开始 / 停止
- Rust + Slint 原生界面，录制核心调用 Windows Graphics Capture 和 Media Foundation

v0.1.0 支持 Windows 10/11 x64；还没有区域框选、暂停、麦克风设备选择。程序未签名，首次运行可能看到 SmartScreen 提示，核对 `SHA256.txt` 后选择「更多信息 → 仍要运行」。

下载见 Releases，构建方式见上方 Build from source。MIT 协议。