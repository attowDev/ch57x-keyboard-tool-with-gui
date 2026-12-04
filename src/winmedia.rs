//! Windows only: receives media keys (HID "consumer control": play/pause,
//! mute, volume, …) from the keyboard through the Raw Input API.
//!
//! GUI toolkits don't report media keys, so the key tester can't see them in
//! its window. Raw Input delivers the keyboard's consumer-control reports to
//! a hidden message-only window, even when the app isn't focused, without any
//! driver or admin rights and without taking the keyboard away from Windows.
//!
//! Plain FFI to user32/kernel32, no extra dependencies.

#![allow(clippy::upper_case_acronyms)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use anyhow::{Result, bail};

use crate::config::KeyboardModel;
use crate::monitor::{Decoder, Monitor, MonitorMessage, Report};
use crate::options::DevelOptions;

type HWND = isize;
type HANDLE = isize;

const HWND_MESSAGE: HWND = -3;
const WM_INPUT: u32 = 0x00ff;
const PM_REMOVE: u32 = 0x0001;
const RIDEV_REMOVE: u32 = 0x0000_0001;
const RIDEV_INPUTSINK: u32 = 0x0000_0100;
const RID_INPUT: u32 = 0x1000_0003;
const RIDI_DEVICENAME: u32 = 0x2000_0007;
const RIM_TYPEHID: u32 = 2;

#[repr(C)]
struct RAWINPUTDEVICE {
    usage_page: u16,
    usage: u16,
    flags: u32,
    target: HWND,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RAWINPUTHEADER {
    kind: u32,
    size: u32,
    device: HANDLE,
    wparam: usize,
}

#[repr(C)]
struct POINT {
    x: i32,
    y: i32,
}

#[repr(C)]
struct MSG {
    hwnd: HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: POINT,
    private: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: HWND,
        menu: isize,
        instance: isize,
        param: *mut c_void,
    ) -> HWND;
    fn DestroyWindow(hwnd: HWND) -> i32;
    fn PeekMessageW(msg: *mut MSG, hwnd: HWND, filter_min: u32, filter_max: u32, remove: u32) -> i32;
    fn DispatchMessageW(msg: *const MSG) -> isize;
    fn RegisterRawInputDevices(devices: *const RAWINPUTDEVICE, count: u32, size: u32) -> i32;
    fn GetRawInputData(raw_input: isize, command: u32, data: *mut c_void, size: *mut u32, header_size: u32) -> u32;
    fn GetRawInputDeviceInfoW(device: HANDLE, command: u32, data: *mut c_void, size: *mut u32) -> u32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(module_name: *const u16) -> isize;
    fn GetLastError() -> u32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn start(devel_options: DevelOptions, tx: Sender<MonitorMessage>) -> Monitor {
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let thread = std::thread::spawn(move || {
        let result = run(&devel_options, &tx, &thread_stop);
        let _ = tx.send(MonitorMessage::Stopped(result.err().map(|e| format!("{e:#}"))));
    });
    Monitor::from_thread(stop, thread)
}

struct DeviceInfo {
    accepted: bool,
    label: String,
    decoder: Decoder,
}

fn run(devel: &DevelOptions, tx: &Sender<MonitorMessage>, stop: &AtomicBool) -> Result<()> {
    // The window must be created on the thread that pumps its messages.
    let class = wide("STATIC");
    let title = wide("");
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            0,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null_mut(),
        )
    };
    if hwnd == 0 {
        bail!("CreateWindowExW failed (error {})", unsafe { GetLastError() });
    }

    // Consumer Control collection (usage page 0x0C, usage 0x01).
    let device = RAWINPUTDEVICE { usage_page: 0x0c, usage: 0x01, flags: RIDEV_INPUTSINK, target: hwnd };
    let ok = unsafe { RegisterRawInputDevices(&device, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        unsafe { DestroyWindow(hwnd) };
        bail!("RegisterRawInputDevices failed (error {err})");
    }
    let _ = tx.send(MonitorMessage::Started(vec![
        "Listening for media keys from the keyboard (Windows Raw Input).".to_string(),
    ]));

    let mut devices: HashMap<HANDLE, DeviceInfo> = HashMap::new();
    let mut msg = MSG { hwnd: 0, message: 0, wparam: 0, lparam: 0, time: 0, pt: POINT { x: 0, y: 0 }, private: 0 };
    'outer: while !stop.load(Ordering::Relaxed) {
        let mut idle = true;
        while unsafe { PeekMessageW(&mut msg, 0, 0, 0, PM_REMOVE) } != 0 {
            idle = false;
            if msg.message == WM_INPUT {
                for report in read_input(msg.lparam, devel, &mut devices) {
                    if tx.send(MonitorMessage::Report(report)).is_err() {
                        break 'outer;
                    }
                }
            }
            // Lets the system clean up the raw input buffer.
            unsafe { DispatchMessageW(&msg) };
        }
        if idle {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    let remove = RAWINPUTDEVICE { usage_page: 0x0c, usage: 0x01, flags: RIDEV_REMOVE, target: 0 };
    unsafe {
        RegisterRawInputDevices(&remove, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32);
        DestroyWindow(hwnd);
    }
    Ok(())
}

/// Reads one WM_INPUT message and returns the reports of the keyboard.
fn read_input(handle: isize, devel: &DevelOptions, devices: &mut HashMap<HANDLE, DeviceInfo>) -> Vec<Report> {
    let header_size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
    let mut size = 0u32;
    if unsafe { GetRawInputData(handle, RID_INPUT, std::ptr::null_mut(), &mut size, header_size) } != 0 || size == 0 {
        return Vec::new();
    }
    // u64 storage keeps the buffer suitably aligned for RAWINPUT.
    let mut storage = vec![0u64; (size as usize).div_ceil(8)];
    let buf = storage.as_mut_ptr() as *mut u8;
    let got = unsafe { GetRawInputData(handle, RID_INPUT, buf as *mut c_void, &mut size, header_size) };
    if got == u32::MAX || (got as usize) < header_size as usize + 8 {
        return Vec::new();
    }
    let bytes = unsafe { std::slice::from_raw_parts(buf, got as usize) };
    let header = unsafe { std::ptr::read_unaligned(buf as *const RAWINPUTHEADER) };
    if header.kind != RIM_TYPEHID {
        return Vec::new();
    }

    let info = devices.entry(header.device).or_insert_with(|| describe_device(header.device, devel));
    if !info.accepted {
        return Vec::new();
    }

    // RAWHID: dwSizeHid, dwCount, then dwCount reports of dwSizeHid bytes.
    let off = header_size as usize;
    let report_size = u32::from_ne_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
    let count = u32::from_ne_bytes(bytes[off + 4..off + 8].try_into().unwrap()) as usize;
    let data = &bytes[off + 8..];
    if report_size == 0 {
        return Vec::new();
    }
    data.chunks_exact(report_size)
        .take(count)
        .map(|report| {
            let (kind, events) = info.decoder.decode(report);
            Report {
                interface: 0,
                endpoint: 0,
                data: report.to_vec(),
                kind,
                events,
                device: Some(info.label.clone()),
            }
        })
        .collect()
}

fn describe_device(device: HANDLE, devel: &DevelOptions) -> DeviceInfo {
    let name = device_name(device).unwrap_or_default();
    let ids = parse_vid_pid(&name);
    let accepted = match ids {
        Some((vid, pid)) => match (devel.vendor_id, devel.product_id) {
            (None, None) => !KeyboardModel::from_vid_pid(vid, pid).is_empty(),
            (v, p) => v.is_none_or(|v| v == vid) && p.is_none_or(|p| p == pid),
        },
        // Unknown name format: rather show too much than nothing.
        None => true,
    };
    let label = match ids {
        Some((vid, pid)) => format!("media {vid:04x}:{pid:04x}"),
        None => "media (unknown device)".to_string(),
    };
    DeviceInfo { accepted, label, decoder: Decoder::consumer() }
}

fn device_name(device: HANDLE) -> Option<String> {
    let mut chars = 0u32;
    unsafe { GetRawInputDeviceInfoW(device, RIDI_DEVICENAME, std::ptr::null_mut(), &mut chars) };
    if chars == 0 {
        return None;
    }
    let mut buf = vec![0u16; chars as usize];
    let n = unsafe { GetRawInputDeviceInfoW(device, RIDI_DEVICENAME, buf.as_mut_ptr() as *mut c_void, &mut chars) };
    if n == u32::MAX {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

/// Extracts USB IDs from a device path like
/// `\\?\HID#VID_1189&PID_8890&MI_02&Col02#…` or the Bluetooth form
/// `…_VID&021189_PID&8890…`.
fn parse_vid_pid(name: &str) -> Option<(u16, u16)> {
    let upper = name.to_ascii_uppercase();
    let hex_after = |tag: &str| -> Option<u16> {
        let start = upper.find(tag)? + tag.len();
        let digits: String = upper[start..].chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        // Bluetooth vendor ids carry a 2-digit source prefix; keep the last 4.
        let digits = &digits[digits.len().saturating_sub(4)..];
        u16::from_str_radix(digits, 16).ok()
    };
    let vid = hex_after("VID_").or_else(|| hex_after("VID&"))?;
    let pid = hex_after("PID_").or_else(|| hex_after("PID&"))?;
    Some((vid, pid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_device_paths() {
        assert_eq!(
            parse_vid_pid(r"\\?\HID#VID_1189&PID_8890&MI_02&Col02#8&1a2b3c&0&0001#{4d1e55b2-f16f-11cf-88cb-001111000030}"),
            Some((0x1189, 0x8890))
        );
        assert_eq!(
            parse_vid_pid(r"\\?\HID#{00001124-0000-1000-8000-00805f9b34fb}_VID&021189_PID&8840&Col02#9&1&0"),
            Some((0x1189, 0x8840))
        );
        assert_eq!(parse_vid_pid("something else"), None);
    }
}
