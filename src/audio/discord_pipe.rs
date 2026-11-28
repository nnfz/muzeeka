//! Discord IPC over the Windows named pipe, with a hard timeout.
//!
//! The `discord-rich-presence` client blocks the caller on read and never
//! reads command replies. A stuck handshake or a full pipe buffer then blocks
//! whatever thread called it. Settings and quit run on the UI thread, so the
//! window stops pumping messages and Windows kills the process.

use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

const FILE_READ_DATA: u32 = 1;
const FILE_WRITE_DATA: u32 = 2;
const FILE_SHARE_ALL: u32 = 1 | 2 | 4;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const ERROR_IO_PENDING: u32 = 997;
const ERROR_MORE_DATA: u32 = 234;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 258;
const IO_TIMEOUT_MS: u32 = 1200;
const MAX_FRAME: usize = 64 * 1024;

#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: *mut c_void,
}

extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *mut c_void,
        disposition: u32,
        flags: u32,
        template: *mut c_void,
    ) -> *mut c_void;
    fn ReadFile(
        handle: *mut c_void,
        buf: *mut u8,
        len: u32,
        read: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn WriteFile(
        handle: *mut c_void,
        buf: *const u8,
        len: u32,
        written: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn GetOverlappedResult(
        handle: *mut c_void,
        overlapped: *mut Overlapped,
        transferred: *mut u32,
        wait: i32,
    ) -> i32;
    fn CreateEventW(
        security: *mut c_void,
        manual_reset: i32,
        initial: i32,
        name: *const u16,
    ) -> *mut c_void;
    fn ResetEvent(handle: *mut c_void) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
    fn CancelIoEx(handle: *mut c_void, overlapped: *mut Overlapped) -> i32;
    fn GetLastError() -> u32;
}

pub struct DiscordPipe {
    handle: OwnedHandle,
    event: OwnedHandle,
}

impl DiscordPipe {
    /// Handshake with the first `discord-ipc-N` pipe that answers READY.
    pub fn connect(client_id: &str) -> Result<Self, String> {
        let hello = serde_json::json!({ "v": 1, "client_id": client_id }).to_string();
        let mut last = "Discord is not running".to_string();
        for index in 0..10 {
            let path = format!(r"\\?\pipe\discord-ipc-{index}");
            let Some(pipe) = Self::open(&path) else {
                continue;
            };
            match pipe.exchange(0, &hello) {
                Ok(body) if body.contains("READY") => return Ok(pipe),
                Ok(body) => last = format!("discord handshake was not READY: {}", clip(&body)),
                Err(error) => last = error,
            }
        }
        Err(last)
    }

    /// Write one frame and read one reply. The reply is the JSON body, without the 8-byte header.
    pub fn exchange(&self, opcode: u32, body: &str) -> Result<String, String> {
        let mut frame = Vec::with_capacity(8 + body.len());
        frame.extend_from_slice(&opcode.to_le_bytes());
        frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
        frame.extend_from_slice(body.as_bytes());
        self.write_frame(&frame)?;
        self.read_frame()
    }

    fn open(path: &str) -> Option<Self> {
        let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_DATA | FILE_WRITE_DATA,
                FILE_SHARE_ALL,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            )
        };
        if raw.is_null() || raw == (-1isize as *mut c_void) {
            return None;
        }
        let event = unsafe { CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            unsafe { drop(OwnedHandle::from_raw_handle(raw)) };
            return None;
        }
        Some(Self {
            handle: unsafe { OwnedHandle::from_raw_handle(raw) },
            event: unsafe { OwnedHandle::from_raw_handle(event) },
        })
    }

    fn blank(&self) -> Overlapped {
        Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            event: self.event.as_raw_handle(),
        }
    }

    fn finish(&self, overlapped: &mut Overlapped, pending: bool) -> Result<u32, String> {
        if pending {
            let wait =
                unsafe { WaitForSingleObject(self.event.as_raw_handle(), IO_TIMEOUT_MS) };
            if wait == WAIT_TIMEOUT {
                unsafe { CancelIoEx(self.handle.as_raw_handle(), overlapped) };
                unsafe { WaitForSingleObject(self.event.as_raw_handle(), 200) };
                let mut ignored = 0u32;
                unsafe {
                    GetOverlappedResult(
                        self.handle.as_raw_handle(),
                        overlapped,
                        &mut ignored,
                        0,
                    )
                };
                return Err("discord pipe timed out".into());
            }
            if wait != WAIT_OBJECT_0 {
                return Err(format!("discord wait failed ({wait})"));
            }
        }
        let mut transferred = 0u32;
        let ok = unsafe {
            GetOverlappedResult(
                self.handle.as_raw_handle(),
                overlapped,
                &mut transferred,
                0,
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_MORE_DATA && transferred > 0 {
                return Ok(transferred);
            }
            return Err(format!("discord io error {err}"));
        }
        Ok(transferred)
    }

    fn write_frame(&self, frame: &[u8]) -> Result<(), String> {
        unsafe { ResetEvent(self.event.as_raw_handle()) };
        let mut overlapped = self.blank();
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                self.handle.as_raw_handle(),
                frame.as_ptr(),
                frame.len() as u32,
                &mut written,
                &mut overlapped,
            )
        };
        let err = if ok == 0 { unsafe { GetLastError() } } else { 0 };
        let pending = ok == 0 && err == ERROR_IO_PENDING;
        if ok == 0 && !pending {
            return Err(format!("discord write failed ({err})"));
        }
        let n = if pending {
            self.finish(&mut overlapped, true)?
        } else {
            written
        };
        if n as usize != frame.len() {
            return Err(format!("discord write was short ({n})"));
        }
        Ok(())
    }

    fn read_frame(&self) -> Result<String, String> {
        let mut buf = vec![0u8; MAX_FRAME];
        unsafe { ResetEvent(self.event.as_raw_handle()) };
        let mut overlapped = self.blank();
        let mut got = 0u32;
        let ok = unsafe {
            ReadFile(
                self.handle.as_raw_handle(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut got,
                &mut overlapped,
            )
        };
        let err = if ok == 0 { unsafe { GetLastError() } } else { 0 };
        let pending = ok == 0 && err == ERROR_IO_PENDING;
        if ok == 0 && !pending && err != ERROR_MORE_DATA {
            return Err(format!("discord read failed ({err})"));
        }
        let n = if pending || ok == 0 {
            self.finish(&mut overlapped, pending)?
        } else {
            got
        } as usize;
        if n < 8 {
            return Err(format!("discord frame was short ({n})"));
        }
        let len = u32::from_le_bytes(buf[4..8].try_into().unwrap()) as usize;
        if len > MAX_FRAME.saturating_sub(8) || n < 8 + len {
            return Err("discord frame was truncated".into());
        }
        String::from_utf8(buf[8..8 + len].to_vec()).map_err(|_| "discord frame was not utf-8".into())
    }
}

fn clip(text: &str) -> String {
    text.chars().take(180).collect()
}
