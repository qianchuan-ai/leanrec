// 录制目标枚举：显示器在前、窗口在后（供 Slint 下拉框使用）
use windows::Win32::Foundation::LPARAM;
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, MONITORINFO};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsWindowVisible};

#[derive(Clone)]
pub struct Target {
    pub kind: String,
    pub id: isize,
    pub label: String,
}

pub fn build_all_targets() -> Vec<Target> {
    let mut v: Vec<Target> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(mon_cb), LPARAM(&mut v as *mut Vec<Target> as isize));
        let _ = EnumWindows(Some(win_cb), LPARAM(&mut v as *mut Vec<Target> as isize));
    }
    if !v.iter().any(|t| t.kind == "monitor") {
        v.insert(0, Target {
            kind: "monitor".into(),
            id: 0,
            label: "整个屏幕 1".into(),
        });
    }
    v
}

unsafe extern "system" fn mon_cb(
    monitor: windows::Win32::Graphics::Gdi::HMONITOR,
    _hdc: windows::Win32::Graphics::Gdi::HDC,
    _rect: *mut windows::Win32::Foundation::RECT,
    data: LPARAM,
) -> windows::core::BOOL {

    let out = &mut *(data.0 as *mut Vec<Target>);
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(monitor, &mut info).0 != 0 {
        let w = (info.rcMonitor.right - info.rcMonitor.left).max(0) as u32;
        let h = (info.rcMonitor.bottom - info.rcMonitor.top).max(0) as u32;
        let idx = out.iter().filter(|t| t.kind == "monitor").count();
        out.push(Target {
            kind: "monitor".into(),
            id: idx as isize,
            label: format!("整个屏幕 {} ({}×{})", idx + 1, w, h),
        });
    }
    windows::core::BOOL(1)
}

unsafe extern "system" fn win_cb(hwnd: windows::Win32::Foundation::HWND, data: LPARAM) -> windows::core::BOOL {
    use windows::Win32::Foundation::{RECT};
    let out = &mut *(data.0 as *mut Vec<Target>);
    if !IsWindowVisible(hwnd).as_bool() {
        return windows::core::BOOL(1);
    }
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return windows::core::BOOL(1);
    }
    let mut buf = vec![0u16; len as usize + 1];
    let n = GetWindowTextW(hwnd, &mut buf);
    let title = String::from_utf16_lossy(&buf[..n as usize]);
    if title.trim().is_empty() {
        return windows::core::BOOL(1);
    }
    let mut r = RECT::default();
    if GetWindowRect(hwnd, &mut r).is_err() {
        return windows::core::BOOL(1);
    }
    let (w, h) = ((r.right - r.left).max(0) as u32, (r.bottom - r.top).max(0) as u32);
    if w < 200 || h < 120 {
        return windows::core::BOOL(1);
    }
    out.push(Target {
        kind: "window".into(),
        id: hwnd.0 as isize,
        label: title,
    });
    windows::core::BOOL(1)
}