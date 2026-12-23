//! NVAPI- (I2C/DDC) und Windows-Aufrufe.
//!
//! Funktions-IDs, I2C-Struktur, Wartezeiten und Ablauf stammen aus dem
//! PowerShell-Prototyp. Die
//! I2C-Schreibfunktion sendet Get- und Set-VCP-Pakete aus [`crate::ddc`].

use std::ffi::{c_char, c_void, CString};
use std::time::Duration;

use crate::ddc::{
    build_get_vcp_request, build_set_vcp_request, parse_get_vcp_reply, DdcError, VcpValue,
    DDC_ADDRESS,
};
use crate::edid::parse_edid;
use crate::monitor::{MonitorAccess, MonitorError, MonitorHandle};

// Funktions-IDs aus dem Prototyp (nvapi_QueryInterface).
const FN_INITIALIZE: u32 = 0x0150_E828;
const FN_ENUM_PHYSICAL_GPUS: u32 = 0xE5AC_921F;
const FN_GPU_GET_CONNECTED_DISPLAY_IDS: u32 = 0x0078_DBA2;
const FN_GET_GPU_FROM_DISPLAY_ID: u32 = 0x112B_A1A5;
const FN_GPU_GET_EDID: u32 = 0x37D3_2E69;
const FN_I2C_READ: u32 = 0x2FDE_12C5;
const FN_I2C_WRITE: u32 = 0xE812_EB07;

const NVAPI_OK: i32 = 0;
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;

type FnInitialize = unsafe extern "C" fn() -> i32;
type FnEnumPhysicalGpus = unsafe extern "C" fn(*mut *mut c_void, *mut u32) -> i32;
type FnGetConnectedDisplayIds =
    unsafe extern "C" fn(*mut c_void, *mut GpuDisplayId, *mut u32, u32) -> i32;
type FnGetGpuFromDisplayId = unsafe extern "C" fn(u32, *mut *mut c_void, *mut u32) -> i32;
type FnGetEdid = unsafe extern "C" fn(*mut c_void, u32, *mut NvEdid) -> i32;
type FnI2c = unsafe extern "C" fn(*mut c_void, *mut NvI2cInfo) -> i32;
type FnQueryInterface = unsafe extern "C" fn(u32) -> *mut c_void;

#[repr(C)]
struct GpuDisplayId {
    version: u32,
    reserved: u32,
    display_id: u32,
    flags: u32,
}

#[repr(C)]
struct NvI2cInfo {
    version: u32,
    display_mask: u32,
    is_ddc: u8,
    i2c_dev_address: u8,
    i2c_reg_address: *const u8,
    reg_addr_size: u32,
    data: *mut u8,
    size: u32,
    speed: u32,
    speed_khz: u32,
    port_id: u8,
    is_port_id_set: u32,
}

const _: () = assert!(std::mem::size_of::<NvEdid>() == 272);

/// NVAPI-EDID-Struktur (272 Bytes, an der Hardware geprüft).
#[repr(C)]
struct NvEdid {
    version: u32,
    edid: [u8; 256],
    size: u32,
    edid_id: u32,
    offset: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    fn GetUserDefaultUILanguage() -> u16;
}

/// Windows-Sprache als `"de"` oder `"en"` (sonstige Sprachen fallen auf Englisch).
pub fn windows_language() -> &'static str {
    // SAFETY: Parameterloser Aufruf ohne Zeiger.
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    // Primäre Sprach-ID 0x07 ist Deutsch, 0x09 Englisch.
    if lang_id & 0x3FF == 0x07 {
        "de"
    } else {
        "en"
    }
}

fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Lädt `nvapi64.dll` nur aus dem Systemordner und liefert `nvapi_QueryInterface`.
fn query_interface_fn() -> Result<FnQueryInterface, MonitorError> {
    // SAFETY: Gültiger, nullterminierter UTF-16-Name; Rückgabe wird geprüft.
    // LOAD_LIBRARY_SEARCH_SYSTEM32 verhindert das Laden aus dem App-Ordner.
    let module = unsafe {
        LoadLibraryExW(
            wide_null("nvapi64.dll").as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    if module.is_null() {
        return Err(MonitorError::NoNvapi("nvapi64.dll not found".to_string()));
    }
    let name = CString::new("nvapi_QueryInterface").expect("static name");
    // SAFETY: Modul ist geladen, Name ist ein gültiger C-String.
    let proc = unsafe { GetProcAddress(module, name.as_ptr()) };
    if proc.is_null() {
        return Err(MonitorError::NoNvapi(
            "nvapi_QueryInterface not found".to_string(),
        ));
    }
    // SAFETY: QueryInterface hat die dokumentierte NVAPI-Signatur.
    Ok(unsafe { std::mem::transmute::<*mut c_void, FnQueryInterface>(proc) })
}

fn nv_fn<T: Copy>(qi: FnQueryInterface, id: u32) -> Result<T, MonitorError> {
    // SAFETY: QueryInterface liefert zur ID passende Funktionszeiger oder null.
    let ptr = unsafe { qi(id) };
    if ptr.is_null() {
        return Err(MonitorError::NoNvapi(format!(
            "NVAPI function 0x{id:08X} missing"
        )));
    }
    // SAFETY: Der Aufrufer wählt den zur ID passenden Signaturtyp.
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&ptr) })
}

#[derive(Default)]
pub struct NvapiAccess;

impl NvapiAccess {
    pub fn new() -> Self {
        Self
    }

    fn initialize(&self) -> Result<FnQueryInterface, MonitorError> {
        let qi = query_interface_fn()?;
        let init: FnInitialize = nv_fn(qi, FN_INITIALIZE)?;
        // SAFETY: Initialisierung ohne Parameter, Status wird geprüft.
        let status = unsafe { init() };
        if status != NVAPI_OK {
            return Err(MonitorError::NoNvapi(format!(
                "NvAPI_Initialize returned {status}"
            )));
        }
        Ok(qi)
    }
}

fn i2c_transfer(
    qi: FnQueryInterface,
    gpu: *mut c_void,
    mask: u32,
    read: bool,
    register: Option<&[u8]>,
    data: &mut [u8],
) -> Result<(), DdcError> {
    let function_id = if read { FN_I2C_READ } else { FN_I2C_WRITE };
    let transfer: FnI2c =
        nv_fn(qi, function_id).map_err(|e| DdcError::Unavailable(e.to_string()))?;
    let mut info = NvI2cInfo {
        // Aufbau wie im Prototyp: Größe | (Version 3 << 16).
        version: (std::mem::size_of::<NvI2cInfo>() as u32) | (3 << 16),
        display_mask: mask,
        is_ddc: 1,
        i2c_dev_address: DDC_ADDRESS,
        i2c_reg_address: register.map_or(std::ptr::null(), |r| r.as_ptr()),
        reg_addr_size: register.map_or(0, |r| r.len() as u32),
        data: data.as_mut_ptr(),
        size: data.len() as u32,
        speed: 0xFFFF,
        speed_khz: 0,
        port_id: 0,
        is_port_id_set: 0,
    };
    // SAFETY: `info` und die Puffer dahinter leben bis zum Ende des Aufrufs,
    // Längen sind gesetzt und der Status wird geprüft.
    let status = unsafe { transfer(gpu, &mut info) };
    if status != NVAPI_OK {
        return Err(DdcError::Transport(format!("NVAPI I2C status {status}")));
    }
    Ok(())
}

/// Liest die EDID eines Ausgangs über NVAPI. So sind Kennung und Name auch
/// für in Windows abgeschaltete Monitore verfügbar.
fn read_edid(
    qi: FnQueryInterface,
    gpu: *mut c_void,
    output_id: u32,
) -> Option<crate::edid::EdidInfo> {
    let get_edid: FnGetEdid = nv_fn(qi, FN_GPU_GET_EDID).ok()?;
    let mut nv_edid = NvEdid {
        // Aufbau wie geprüft: Größe 272 | (Version 3 << 16).
        version: (std::mem::size_of::<NvEdid>() as u32) | (3 << 16),
        edid: [0u8; 256],
        size: 0,
        edid_id: 0,
        offset: 0,
    };
    // SAFETY: `nv_edid` lebt bis zum Ende des Aufrufs, Version/Größe sind
    // gesetzt und der Status wird geprüft.
    let status = unsafe { get_edid(gpu, output_id, &mut nv_edid) };
    if status != NVAPI_OK {
        return None;
    }
    let len = if (128..=256).contains(&nv_edid.size) {
        nv_edid.size as usize
    } else {
        256
    };
    parse_edid(&nv_edid.edid[..len])
}

impl MonitorAccess for NvapiAccess {
    fn read_input_usb(&self, edid_id: &str) -> Option<u8> {
        crate::msi_usb::read_input(edid_id)
    }

    fn list_monitors(&self) -> Result<Vec<MonitorHandle>, MonitorError> {
        let qi = self.initialize()?;
        let enum_gpus: FnEnumPhysicalGpus = nv_fn(qi, FN_ENUM_PHYSICAL_GPUS)?;
        let get_display_ids: FnGetConnectedDisplayIds =
            nv_fn(qi, FN_GPU_GET_CONNECTED_DISPLAY_IDS)?;
        let get_gpu: FnGetGpuFromDisplayId = nv_fn(qi, FN_GET_GPU_FROM_DISPLAY_ID)?;

        let mut handles: Vec<MonitorHandle> = Vec::new();
        // SAFETY: Ausgabepuffer mit fester Größe, Anzahl wird von NVAPI gesetzt
        // und vor jedem Zugriff geprüft.
        unsafe {
            let mut gpus: [*mut c_void; 64] = [std::ptr::null_mut(); 64];
            let mut gpu_count = 0u32;
            if enum_gpus(gpus.as_mut_ptr(), &mut gpu_count) != NVAPI_OK {
                return Err(MonitorError::NoNvapi(
                    "NvAPI_EnumPhysicalGPUs failed".to_string(),
                ));
            }
            if gpu_count == 0 {
                return Err(MonitorError::NoNvapi("no NVIDIA GPU found".to_string()));
            }
            for gpu in gpus.iter().take(gpu_count as usize) {
                let mut count = 0u32;
                let status = get_display_ids(*gpu, std::ptr::null_mut(), &mut count, 0);
                if status != NVAPI_OK || count == 0 {
                    continue;
                }
                let mut ids: Vec<GpuDisplayId> = (0..count)
                    .map(|_| GpuDisplayId {
                        version: 16 | (3 << 16),
                        reserved: 0,
                        display_id: 0,
                        flags: 0,
                    })
                    .collect();
                if get_display_ids(*gpu, ids.as_mut_ptr(), &mut count, 0) != NVAPI_OK {
                    continue;
                }
                for entry in ids.iter().take(count as usize) {
                    let (mut gpu_for_display, mut output_id) =
                        (std::ptr::null_mut::<c_void>(), 0u32);
                    if get_gpu(entry.display_id, &mut gpu_for_display, &mut output_id) != NVAPI_OK {
                        continue;
                    }
                    // GPU und output_id nur gemeinsam: Zwei Karten können
                    // dieselbe output_id haben.
                    if handles.iter().any(|h: &MonitorHandle| {
                        h.nv_gpu == gpu_for_display as usize && h.nv_output == output_id
                    }) {
                        continue;
                    }
                    let (id, name) = match read_edid(qi, gpu_for_display, output_id) {
                        Some(info) => {
                            let name = info.name.clone().unwrap_or_else(|| info.id.clone());
                            (info.id, name)
                        }
                        None => (
                            format!("NV-{:08X}", entry.display_id),
                            format!("Monitor {:08X}", entry.display_id),
                        ),
                    };
                    handles.push(MonitorHandle {
                        id,
                        name,
                        nv_gpu: gpu_for_display as usize,
                        nv_output: output_id,
                    });
                }
            }
        }
        Ok(handles)
    }

    fn read_vcp(&self, monitor: &MonitorHandle, code: u8) -> Result<VcpValue, DdcError> {
        let qi = self
            .initialize()
            .map_err(|e| DdcError::Unavailable(e.to_string()))?;
        let gpu = monitor.nv_gpu as *mut c_void;
        if gpu.is_null() {
            return Err(DdcError::Unavailable("missing GPU handle".to_string()));
        }
        let request = build_get_vcp_request(code);
        let mut last_error = DdcError::Unavailable("no attempt made".to_string());
        // Bis zu vier Versuche wie im Prototyp, 60 ms nach dem Schreiben und
        // 80 ms zwischen den Versuchen warten.
        for attempt in 0..4 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(80));
            }
            let mut write_data = request[1..].to_vec();
            match i2c_transfer(
                qi,
                gpu,
                monitor.nv_output,
                false,
                Some(&request[..1]),
                &mut write_data,
            ) {
                Ok(()) => {}
                Err(e) => {
                    last_error = e;
                    continue;
                }
            }
            std::thread::sleep(Duration::from_millis(60));
            let mut reply = vec![0u8; crate::ddc::REPLY_LENGTH];
            match i2c_transfer(qi, gpu, monitor.nv_output, true, None, &mut reply) {
                Ok(()) => {}
                Err(e) => {
                    last_error = e;
                    continue;
                }
            }
            match parse_get_vcp_reply(&reply, code) {
                Ok(value) => return Ok(value),
                Err(DdcError::Unsupported) => return Err(DdcError::Unsupported),
                Err(e) => last_error = e,
            }
        }
        Err(last_error)
    }

    fn write_vcp(&self, monitor: &MonitorHandle, code: u8, value: u16) -> Result<(), DdcError> {
        let qi = self
            .initialize()
            .map_err(|e| DdcError::Unavailable(e.to_string()))?;
        let gpu = monitor.nv_gpu as *mut c_void;
        if gpu.is_null() {
            return Err(DdcError::Unavailable("missing GPU handle".to_string()));
        }
        let packet = build_set_vcp_request(code, value);
        let mut write_data = packet[1..].to_vec();
        // Genau ein Schreibversuch über dieselbe I2C-Schreibfunktion wie
        // beim Lesen, danach 60 ms warten. Kein Wiederholen: Ob ein
        // fehlgeschlagenes Schreiben ankam, klärt das Zurücklesen im Kern.
        i2c_transfer(
            qi,
            gpu,
            monitor.nv_output,
            false,
            Some(&packet[..1]),
            &mut write_data,
        )?;
        std::thread::sleep(Duration::from_millis(60));
        Ok(())
    }
}
