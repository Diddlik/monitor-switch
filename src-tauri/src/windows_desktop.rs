//! Zugriff auf den Windows-Desktop über `QueryDisplayConfig` und
//! `SetDisplayConfig`. `unsafe` gibt es nur hier, in `nvapi`,
//! `display_power`, `msi_usb` und `window`.

use std::collections::HashSet;
use std::ffi::c_void;

use crate::desktop::{ActiveDisplay, DesktopAccess, Layout, MODE_SIZE, PATH_SIZE};
use crate::monitor::MonitorError;

const QDC_ALL_PATHS: u32 = 1;
const QDC_ONLY_ACTIVE_PATHS: u32 = 2;
const ERROR_INSUFFICIENT_BUFFER: i32 = 122;

const SDC_TOPOLOGY_EXTEND: u32 = 0x04;
const SDC_USE_SUPPLIED_DISPLAY_CONFIG: u32 = 0x20;
const SDC_VALIDATE: u32 = 0x40;
const SDC_APPLY: u32 = 0x80;
// Ohne SDC_SAVE_TO_DATABASE: Windows soll die Änderung nicht dauerhaft behalten.
const SDC_ALLOW_CHANGES: u32 = 0x400;

/// Größe von DISPLAYCONFIG_TARGET_DEVICE_NAME.
const TARGET_NAME_SIZE: usize = 420;
const TARGET_NAME_DEVICE_PATH: usize = 164;
const PATH_TARGET: usize = 20;
const PATH_TARGET_AVAILABLE: usize = 60;

#[link(name = "user32")]
extern "system" {
    fn GetDisplayConfigBufferSizes(flags: u32, num_paths: *mut u32, num_modes: *mut u32) -> i32;
    fn QueryDisplayConfig(
        flags: u32,
        num_paths: *mut u32,
        paths: *mut u8,
        num_modes: *mut u32,
        modes: *mut u8,
        topology_id: *mut c_void,
    ) -> i32;
    fn SetDisplayConfig(
        num_paths: u32,
        paths: *const u8,
        num_modes: u32,
        modes: *const u8,
        flags: u32,
    ) -> i32;
    fn DisplayConfigGetDeviceInfo(packet: *mut u8) -> i32;
}

fn check(call: &str, status: i32) -> Result<(), MonitorError> {
    if status == 0 {
        Ok(())
    } else {
        Err(MonitorError::Desktop(format!("{call} returned {status}")))
    }
}

fn query(flags: u32) -> Result<(Vec<u8>, Vec<u8>), MonitorError> {
    // Ändert sich die Anordnung zwischen beiden Aufrufen, passt der Puffer nicht.
    for _ in 0..3 {
        let (mut num_paths, mut num_modes) = (0u32, 0u32);
        // SAFETY: Beide Zeiger zeigen auf gültige Zähler.
        let status = unsafe { GetDisplayConfigBufferSizes(flags, &mut num_paths, &mut num_modes) };
        check("GetDisplayConfigBufferSizes", status)?;
        let mut paths = vec![0u8; num_paths as usize * PATH_SIZE];
        let mut modes = vec![0u8; num_modes as usize * MODE_SIZE];
        // SAFETY: Die Puffer haben genau die angegebene Zahl an Einträgen.
        let status = unsafe {
            QueryDisplayConfig(
                flags,
                &mut num_paths,
                paths.as_mut_ptr(),
                &mut num_modes,
                modes.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        check("QueryDisplayConfig", status)?;
        paths.truncate(num_paths as usize * PATH_SIZE);
        modes.truncate(num_modes as usize * MODE_SIZE);
        return Ok((paths, modes));
    }
    check("QueryDisplayConfig", ERROR_INSUFFICIENT_BUFFER).map(|()| (Vec::new(), Vec::new()))
}

/// EDID-Kennung aus dem Gerätepfad, z. B. `\\?\DISPLAY#MSI3CD7#...`.
fn edid_id(path: &[u8]) -> Result<String, MonitorError> {
    let mut packet = vec![0u8; TARGET_NAME_SIZE];
    packet[0..4].copy_from_slice(&2u32.to_le_bytes());
    packet[4..8].copy_from_slice(&(TARGET_NAME_SIZE as u32).to_le_bytes());
    packet[8..20].copy_from_slice(&path[PATH_TARGET..PATH_TARGET + 12]);
    // SAFETY: Typ, Größe und Ziel stehen im Kopf, der Puffer hat diese Größe.
    let status = unsafe { DisplayConfigGetDeviceInfo(packet.as_mut_ptr()) };
    check("DisplayConfigGetDeviceInfo", status)?;
    let wide: Vec<u16> = packet[TARGET_NAME_DEVICE_PATH..]
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .take_while(|c| *c != 0)
        .collect();
    let device_path = String::from_utf16_lossy(&wide);
    Ok(device_path
        .split('#')
        .nth(1)
        .unwrap_or_default()
        .to_string())
}

fn set(layout: &Layout, action: u32) -> Result<(), MonitorError> {
    // SAFETY: Die Anzahlen ergeben sich aus den Puffern selbst.
    let status = unsafe {
        SetDisplayConfig(
            (layout.paths.len() / PATH_SIZE) as u32,
            layout.paths.as_ptr(),
            (layout.modes.len() / MODE_SIZE) as u32,
            layout.modes.as_ptr(),
            action | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES,
        )
    };
    check("SetDisplayConfig", status)
}

pub struct WindowsDesktop;

impl DesktopAccess for WindowsDesktop {
    fn active(&self) -> Result<Layout, MonitorError> {
        let (paths, modes) = query(QDC_ONLY_ACTIVE_PATHS)?;
        let displays = paths
            .chunks_exact(PATH_SIZE)
            .enumerate()
            .map(|(path, bytes)| edid_id(bytes).map(|id| ActiveDisplay { id, path }))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Layout {
            paths,
            modes,
            displays,
        })
    }

    fn connected_count(&self) -> Result<usize, MonitorError> {
        let (paths, _) = query(QDC_ALL_PATHS)?;
        let targets: HashSet<&[u8]> = paths
            .chunks_exact(PATH_SIZE)
            .filter(|p| p[PATH_TARGET_AVAILABLE..PATH_TARGET_AVAILABLE + 4] != [0; 4])
            .map(|p| &p[PATH_TARGET..PATH_TARGET + 12])
            .collect();
        Ok(targets.len())
    }

    fn apply(&self, layout: &Layout) -> Result<(), MonitorError> {
        set(layout, SDC_VALIDATE)?;
        set(layout, SDC_APPLY)
    }

    fn extend_all(&self) -> Result<(), MonitorError> {
        // SAFETY: Bei einer reinen Topologie-Anforderung sind leere Puffer vorgesehen.
        let status = unsafe {
            SetDisplayConfig(
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                SDC_APPLY | SDC_TOPOLOGY_EXTEND,
            )
        };
        check("SetDisplayConfig", status)
    }
}
