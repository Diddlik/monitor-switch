//! Liest den Eingang des MSI per USB (HID). Anders als eine Abfrage über DDC/CI
//! schließt das sein Menü nicht.
//!
//! Die App sendet nur [`READ_INPUT`]. Andere Befehle können den Monitor
//! verstellen oder aufhängen.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::{Duration, Instant};

/// Nur für dieses Modell ist der Befehl geprüft.
const EDID_ID: &str = "MSI3CD7";
/// Ohne `&mi_`: In einem anderen Modus meldet sich das Gerät mit Teilgeräten.
const PATH_PREFIX: &str = r"\\?\hid#vid_1462&pid_3fa4#";

const REPORT_LENGTH: usize = 64;
type Report = [u8; REPORT_LENGTH];

/// Report-ID 1, dann `58` (lesen) und `00500` (Eingang). `5b` würde schreiben.
const READ_INPUT: Report = report(b"\x015800500\r");
const REPLY_PREFIX: &[u8] = b"\x015b00500";

/// So lange darf eine Antwort insgesamt dauern.
const REPLY_TIMEOUT: Duration = Duration::from_millis(500);
/// Diese Sperre nutzt auch Gaming Intelligence.
const LOCK_NAME: &str = r"Global\MSIMonitorMacroKeyDetectorRunningFlag";
const LOCK_TIMEOUT: Duration = Duration::from_millis(200);
const LOCK_RETRY: Duration = Duration::from_millis(10);

const fn report(command: &[u8]) -> Report {
    let mut report = [0; REPORT_LENGTH];
    let mut i = 0;
    while i < command.len() {
        report[i] = command[i];
        i += 1;
    }
    report
}

/// VCP-Code des Eingangs. DisplayPort und USB-C sind am Gerät geprüft, die
/// HDMI-Werte stammen von verwandten Modellen.
fn parse_reply(reply: &Report) -> Option<u8> {
    match reply.strip_prefix(REPLY_PREFIX)?.get(..4)? {
        b"000\r" => Some(0x11),
        b"001\r" => Some(0x12),
        b"002\r" => Some(0x0F),
        b"003\r" => Some(0x10),
        _ => None,
    }
}

trait Port {
    fn send(&mut self, report: &Report) -> io::Result<()>;
    fn receive(&mut self) -> io::Result<Report>;
}

fn query(port: &mut impl Port) -> Option<u8> {
    port.send(&READ_INPUT).ok()?;
    loop {
        let reply = port.receive().ok()?;
        // Gaming Intelligence liest über dasselbe Gerät: Fremdes überspringen.
        if reply.starts_with(REPLY_PREFIX) {
            return parse_reply(&reply);
        }
    }
}

/// Aktueller Eingang als VCP-Code. `None`, wenn der Monitor nicht per USB
/// erreichbar ist oder nicht verständlich antwortet.
pub fn read_input(edid_id: &str) -> Option<u8> {
    if edid_id != EDID_ID {
        return None;
    }
    let path = device_path()?;
    let _lock = lock()?;
    query(&mut Device::open(&path).ok()?)
}

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const GUID_DEVINTERFACE_HID: Guid = Guid(
    0x4d1e_55b2,
    0xf16f,
    0x11cf,
    [0x88, 0xcb, 0x00, 0x11, 0x11, 0x00, 0x00, 0x30],
);

/// OVERLAPPED
#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u64,
    event: *mut c_void,
}

const CR_SUCCESS: u32 = 0;
const ERROR_ALREADY_EXISTS: i32 = 183;
const ERROR_IO_PENDING: i32 = 997;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const WAIT_OBJECT_0: u32 = 0;

#[link(name = "cfgmgr32")]
extern "system" {
    fn CM_Get_Device_Interface_List_SizeW(
        length: *mut u32,
        class: *const Guid,
        device: *const u16,
        flags: u32,
    ) -> u32;
    fn CM_Get_Device_Interface_ListW(
        class: *const Guid,
        device: *const u16,
        buffer: *mut u16,
        length: u32,
        flags: u32,
    ) -> u32;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(security: *const c_void, owner: i32, name: *const u16) -> *mut c_void;
    fn CreateEventW(
        security: *const c_void,
        manual: i32,
        signaled: i32,
        name: *const u16,
    ) -> *mut c_void;
    fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
    fn ReadFile(
        file: *mut c_void,
        buffer: *mut u8,
        length: u32,
        done: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn WriteFile(
        file: *mut c_void,
        buffer: *const u8,
        length: u32,
        done: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn CancelIoEx(file: *mut c_void, overlapped: *const Overlapped) -> i32;
    fn GetOverlappedResult(
        file: *mut c_void,
        overlapped: *const Overlapped,
        done: *mut u32,
        wait: i32,
    ) -> i32;
}

/// Pfad des MSI. Bei mehreren Geräten ist unklar, welches gemeint ist.
fn device_path() -> Option<String> {
    let mut length = 0;
    // SAFETY: Alle Zeiger gelten während des Aufrufs. Flag 0 heißt: nur
    // angeschlossene Geräte.
    let status = unsafe {
        CM_Get_Device_Interface_List_SizeW(&mut length, &GUID_DEVINTERFACE_HID, std::ptr::null(), 0)
    };
    if status != CR_SUCCESS {
        return None;
    }
    let mut buffer = vec![0u16; length as usize];
    // SAFETY: Der Puffer hat genau die angegebene Länge.
    let status = unsafe {
        CM_Get_Device_Interface_ListW(
            &GUID_DEVINTERFACE_HID,
            std::ptr::null(),
            buffer.as_mut_ptr(),
            length,
            0,
        )
    };
    if status != CR_SUCCESS {
        return None;
    }
    single_msi(&String::from_utf16_lossy(&buffer))
}

/// `list`: Pfade, jeweils mit einer Null am Ende.
fn single_msi(list: &str) -> Option<String> {
    let mut paths = list
        .split('\0')
        .filter(|path| path.to_ascii_lowercase().starts_with(PATH_PREFIX));
    let path = paths.next()?;
    paths.next().is_none().then(|| path.to_string())
}

/// Belegt ist die Sperre, solange es den Mutex gibt. Schließen gibt sie frei.
fn lock() -> Option<OwnedHandle> {
    let name: Vec<u16> = LOCK_NAME.encode_utf16().chain([0]).collect();
    let deadline = Instant::now() + LOCK_TIMEOUT;
    loop {
        // SAFETY: Der Name ist nullterminiert und gilt während des Aufrufs.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        let exists = io::Error::last_os_error().raw_os_error() == Some(ERROR_ALREADY_EXISTS);
        if !handle.is_null() {
            // SAFETY: Das gültige Handle gehört nur uns.
            let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
            if !exists {
                return Some(handle);
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(LOCK_RETRY);
    }
}

struct Device {
    file: File,
    event: OwnedHandle,
    deadline: Instant,
}

impl Device {
    fn open(path: &str) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(path)?;
        // SAFETY: Ohne Namen und Sicherheitsangaben, das Ergebnis wird geprüft.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            file,
            // SAFETY: Das gültige Handle gehört nur uns.
            event: unsafe { OwnedHandle::from_raw_handle(event) },
            deadline: Instant::now() + REPLY_TIMEOUT,
        })
    }

    /// Startet eine Übertragung und wartet höchstens bis zur Frist.
    fn transfer(&self, start: impl FnOnce(*mut c_void, *mut Overlapped) -> i32) -> io::Result<()> {
        let file = self.file.as_raw_handle();
        let mut overlapped = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            event: self.event.as_raw_handle(),
        };
        let overlapped = &raw mut overlapped;
        if start(file, overlapped) == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING) {
                return Err(error);
            }
        }
        let left = self.deadline.saturating_duration_since(Instant::now());
        let mut done = 0;
        // SAFETY: Handles und `overlapped` sind gültig. GetOverlappedResult
        // wartet, bis Windows fertig ist oder abgebrochen hat. Erst danach
        // werden `overlapped` und der Puffer des Aufrufers frei.
        let ok = unsafe {
            if WaitForSingleObject(self.event.as_raw_handle(), left.as_millis() as u32)
                != WAIT_OBJECT_0
            {
                CancelIoEx(file, overlapped);
            }
            GetOverlappedResult(file, overlapped, &mut done, 1)
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if done as usize != REPORT_LENGTH {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }
}

impl Port for Device {
    fn send(&mut self, report: &Report) -> io::Result<()> {
        // SAFETY: `transfer` kehrt erst zurück, wenn der Puffer frei ist.
        self.transfer(|file, overlapped| unsafe {
            WriteFile(
                file,
                report.as_ptr(),
                REPORT_LENGTH as u32,
                std::ptr::null_mut(),
                overlapped,
            )
        })
    }

    fn receive(&mut self) -> io::Result<Report> {
        let mut reply = [0; REPORT_LENGTH];
        let buffer = reply.as_mut_ptr();
        // SAFETY: Wie bei `send`.
        self.transfer(|file, overlapped| unsafe {
            ReadFile(
                file,
                buffer,
                REPORT_LENGTH as u32,
                std::ptr::null_mut(),
                overlapped,
            )
        })?;
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct FakePort {
        sent: Vec<Report>,
        replies: VecDeque<Report>,
    }

    impl Port for FakePort {
        fn send(&mut self, report: &Report) -> io::Result<()> {
            self.sent.push(*report);
            Ok(())
        }
        fn receive(&mut self) -> io::Result<Report> {
            self.replies
                .pop_front()
                .ok_or_else(|| io::ErrorKind::TimedOut.into())
        }
    }

    fn ask(replies: &[&[u8]]) -> (Option<u8>, Vec<Report>) {
        let mut port = FakePort {
            sent: Vec::new(),
            replies: replies.iter().map(|r| report(r)).collect(),
        };
        (query(&mut port), port.sent)
    }

    #[test]
    fn sends_only_the_one_read_command() {
        let mut expected = [0u8; 64];
        expected[..9].copy_from_slice(&[1, b'5', b'8', b'0', b'0', b'5', b'0', b'0', b'\r']);
        for replies in [&[b"\x015b00500003\r".as_slice()][..], &[]] {
            assert_eq!(ask(replies).1, vec![expected]);
        }
    }

    #[test]
    fn translates_inputs_to_vcp_codes() {
        assert_eq!(ask(&[b"\x015b00500002\r"]).0, Some(0x0F));
        assert_eq!(ask(&[b"\x015b00500003\r"]).0, Some(0x10));
        assert_eq!(ask(&[b"\x015b00500000\r"]).0, Some(0x11));
        assert_eq!(ask(&[b"\x015b00500001\r"]).0, Some(0x12));
    }

    #[test]
    fn skips_foreign_replies_and_rejects_unknown_values() {
        let foreign = b"\x015b00400020\r".as_slice();
        assert_eq!(ask(&[foreign, b"\x015b00500003\r"]).0, Some(0x10));
        assert_eq!(ask(&[foreign]).0, None);
        assert_eq!(ask(&[b"\x015b00500009\r"]).0, None);
        assert_eq!(ask(&[b"\x015b005000030"]).0, None);
    }

    #[test]
    fn needs_exactly_one_matching_device() {
        let msi = r"\\?\HID#VID_1462&PID_3FA4#8&1&0&0000#{4d1e55b2}";
        let part = r"\\?\HID#VID_1462&PID_3FA4&MI_00#9&1&0&0000#{4d1e55b2}";
        let other = r"\\?\HID#VID_046D&PID_C547#8&1&0&0000#{4d1e55b2}";
        assert_eq!(
            single_msi(&format!("{other}\0{part}\0{msi}\0\0")).as_deref(),
            Some(msi)
        );
        assert_eq!(single_msi(&format!("{msi}\0{msi}\0\0")), None);
        assert_eq!(single_msi(&format!("{other}\0{part}\0\0")), None);
    }

    #[test]
    fn other_monitors_are_never_asked() {
        assert_eq!(read_input("GSM9E80"), None);
    }
}
