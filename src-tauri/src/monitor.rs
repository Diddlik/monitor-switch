//! Kern: liest und stellt Monitorwerte über die austauschbare Schnittstelle
//! [`MonitorAccess`]. Gestellt werden nur Eingang, Helligkeit, Kontrast und
//! Lautstärke; jeder Schreibzugriff wird zurückgelesen.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;

use crate::ddc::{
    DdcError, VcpValue, VCP_BRIGHTNESS, VCP_COLOR_PRESET, VCP_CONTRAST, VCP_INPUT, VCP_USAGE_HOURS,
    VCP_VOLUME,
};
use crate::profile::{color_preset_name, input_name, profile_for};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MonitorError {
    /// Keine NVIDIA-Karte oder kein NVAPI vorhanden.
    NoNvapi(String),
    Enumeration(String),
    /// Monitor-ID (auch mit Zusatz `-2`) ist nicht bekannt.
    NotFound(String),
    /// Wert außerhalb von 0 bis 100 oder unbekannter Eingang.
    InvalidValue(String),
    /// Monitor kann diesen Wert nicht.
    NotSupported(String),
    /// Monitor antwortet beim Schreiben oder Zurücklesen nicht.
    MonitorUnreachable(String),
    /// Der letzte aktive Monitor darf nicht abgeschaltet werden.
    LastActiveMonitor,
    /// Einstellungen ließen sich nicht speichern.
    Settings(String),
    /// Windows hat die Anordnung nicht angenommen.
    Desktop(String),
    /// Eingang war nach dem Wechsel nicht bestätigt.
    InputNotConfirmed {
        expected: u8,
        actual: Option<u8>,
    },
}

impl MonitorError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoNvapi(_) => "no_nvidia",
            Self::Enumeration(_) => "enumeration_failed",
            Self::NotFound(_) => "not_found",
            Self::InvalidValue(_) => "invalid_value",
            Self::NotSupported(_) => "not_supported",
            Self::MonitorUnreachable(_) => "monitor_unreachable",
            Self::LastActiveMonitor => "last_active_monitor",
            Self::Desktop(_) => "desktop_failed",
            Self::Settings(_) => "settings_failed",
            Self::InputNotConfirmed { .. } => "input_not_confirmed",
        }
    }
}

impl fmt::Display for MonitorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoNvapi(m) => write!(f, "no NVIDIA GPU / NVAPI available: {m}"),
            Self::Enumeration(m) => write!(f, "monitor enumeration failed: {m}"),
            Self::NotFound(m) => write!(f, "monitor not found: {m}"),
            Self::InvalidValue(m) => write!(f, "invalid value: {m}"),
            Self::NotSupported(m) => write!(f, "not supported: {m}"),
            Self::MonitorUnreachable(m) => write!(f, "monitor unreachable: {m}"),
            Self::LastActiveMonitor => write!(f, "the last active monitor stays on"),
            Self::Settings(m) => write!(f, "settings not saved: {m}"),
            Self::Desktop(m) => write!(f, "desktop change failed: {m}"),
            Self::InputNotConfirmed { expected, actual } => match actual {
                Some(actual) => write!(
                    f,
                    "input not confirmed: expected 0x{expected:02X}, read 0x{actual:02X}"
                ),
                None => write!(f, "input not confirmed: expected 0x{expected:02X}"),
            },
        }
    }
}

impl std::error::Error for MonitorError {}

/// Griff auf einen Monitor. `nv_gpu`/`nv_output` sind nur für den NVAPI-Zugriff
/// gefüllt und für Tests ohne Bedeutung.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorHandle {
    /// EDID-Kennung, z. B. `MSI3CD7`.
    pub id: String,
    pub name: String,
    pub nv_gpu: usize,
    pub nv_output: u32,
}

impl MonitorHandle {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            nv_gpu: 0,
            nv_output: 0,
        }
    }
}

/// Austauschbarer Monitorzugriff. Die echte Umsetzung nutzt NVAPI, Tests
/// bauen den Zugriff nach.
pub trait MonitorAccess: Send + Sync {
    fn list_monitors(&self) -> Result<Vec<MonitorHandle>, MonitorError>;
    fn read_vcp(&self, monitor: &MonitorHandle, code: u8) -> Result<VcpValue, DdcError>;
    fn write_vcp(&self, monitor: &MonitorHandle, code: u8, value: u16) -> Result<(), DdcError>;
    /// Eingang per USB, ohne DDC/CI. `None`, wenn das nicht geht.
    fn read_input_usb(&self, _edid_id: &str) -> Option<u8> {
        None
    }
}

/// Austauschbare Uhr für Wartezeiten, damit Tests nicht wirklich warten.
pub trait Clock: Send + Sync {
    fn sleep(&self, duration: Duration);
}

/// Uhr mit echter Wartezeit.
pub struct SystemClock;

impl Clock for SystemClock {
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// Wie lange der Eingang nach dem Wechsel bestätigt werden muss.
const INPUT_CONFIRM_TIMEOUT: Duration = Duration::from_secs(6);
/// Abstand zwischen zwei Bestätigungs-Lesezugriffen.
const INPUT_CONFIRM_INTERVAL: Duration = Duration::from_millis(500);

/// Die einzigen Bildwerte, die gestellt werden dürfen. Der Eingang hat mit
/// `set_input` einen eigenen Weg.
fn is_picture_value(code: u8) -> bool {
    matches!(code, VCP_BRIGHTNESS | VCP_CONTRAST | VCP_VOLUME)
}

fn is_known_input(edid_id: &str, code: u8) -> bool {
    code != 0 && profile_for(edid_id).is_none_or(|p| p.inputs.iter().any(|(c, _)| *c == code))
}

fn map_ddc_error(error: DdcError) -> MonitorError {
    match error {
        DdcError::Unsupported => {
            MonitorError::NotSupported("VCP code not supported by monitor".to_string())
        }
        other => MonitorError::MonitorUnreachable(other.to_string()),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputOption {
    pub code: u8,
    pub name: String,
    /// Hängt dieser PC an dem Eingang? Fehlt beim aktuellen Eingang.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_pc: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorInfo {
    /// Kennung ohne Zusatz, zum Zuordnen in Windows.
    #[serde(skip)]
    pub edid_id: String,
    /// In Windows aktiv? `None`, wenn sich das nicht zuordnen lässt.
    pub desktop_active: Option<bool>,
    pub id: String,
    pub name: String,
    pub reachable: bool,
    pub input: Option<InputOption>,
    pub inputs: Vec<InputOption>,
    pub brightness: Option<u16>,
    pub contrast: Option<u16>,
    pub volume: Option<u16>,
    /// Aus Windows, denn die Monitore melden hier falsche Werte.
    pub refresh_rate_hz: Option<f64>,
    pub color_preset: Option<String>,
    pub usage_hours: Option<u32>,
}

pub struct MonitorService<A: MonitorAccess> {
    access: A,
    clock: Arc<dyn Clock>,
}

impl<A: MonitorAccess> MonitorService<A> {
    pub fn new(access: A) -> Self {
        Self {
            access,
            clock: Arc::new(SystemClock),
        }
    }

    pub fn with_clock(access: A, clock: Arc<dyn Clock>) -> Self {
        Self { access, clock }
    }

    pub fn access(&self) -> &A {
        &self.access
    }

    /// Liest alle Monitore nacheinander. Werte, die ein Monitor nicht liefert
    /// (`Unsupported`), bleiben `None` und werden in der Oberfläche ausgeblendet.
    pub fn read_monitors(&self) -> Result<Vec<MonitorInfo>, MonitorError> {
        let handles = self.access.list_monitors()?;
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut result = Vec::with_capacity(handles.len());
        for handle in &handles {
            result.push(self.read_one(handle, &mut seen));
        }
        Ok(result)
    }

    /// Findet den Griff zur öffentlichen Monitor-ID (mit Zusatz `-2`, `-3`, …)
    /// und liefert dazu die EDID-Kennung.
    fn resolve(&self, monitor_id: &str) -> Result<(MonitorHandle, String), MonitorError> {
        let handles = self.access.list_monitors()?;
        let mut seen: HashMap<String, usize> = HashMap::new();
        for handle in handles {
            let count = {
                let entry = seen.entry(handle.id.clone()).or_insert(0);
                *entry += 1;
                *entry
            };
            let public_id = if count > 1 {
                format!("{}-{count}", handle.id)
            } else {
                handle.id.clone()
            };
            if public_id == monitor_id {
                let edid_id = handle.id.clone();
                return Ok((handle, edid_id));
            }
        }
        Err(MonitorError::NotFound(monitor_id.to_string()))
    }

    /// Liest nur den Eingang. Codes, die der Monitor laut Modellprofil nicht
    /// hat, gelten als Lesefehler.
    pub fn read_input(&self, monitor_id: &str) -> Result<u8, MonitorError> {
        let (handle, edid_id) = self.resolve(monitor_id)?;
        let value = self
            .access
            .read_vcp(&handle, VCP_INPUT)
            .map_err(map_ddc_error)?;
        let code = value.current as u8;
        if !is_known_input(&edid_id, code) {
            return Err(MonitorError::InvalidValue(format!(
                "monitor reported unknown input 0x{code:02X}"
            )));
        }
        Ok(code)
    }

    /// Liest den Eingang per USB. Fragt dabei keinen Monitor über DDC/CI, auch
    /// nicht nach seiner EDID.
    pub fn read_input_usb(&self, edid_id: &str) -> Option<u8> {
        self.access
            .read_input_usb(edid_id)
            .filter(|code| is_known_input(edid_id, *code))
    }

    /// EDID-Kennung eines Monitors, sofern kein zweiter dasselbe Modell ist.
    pub fn unique_edid_id(&self, monitor_id: &str) -> Result<String, MonitorError> {
        let (_, edid_id) = self.resolve(monitor_id)?;
        let handles = self.access.list_monitors()?;
        if handles.iter().filter(|h| h.id == edid_id).count() > 1 {
            return Err(MonitorError::NotSupported(
                "two identical monitors cannot be told apart in Windows".to_string(),
            ));
        }
        Ok(edid_id)
    }

    /// Stellt einen Bildwert (Helligkeit, Kontrast oder Lautstärke) und liest
    /// ihn genau einmal zurück. Der zurückgegebene Wert ist der gelesene.
    pub fn set_brightness(&self, monitor_id: &str, value: u16) -> Result<u16, MonitorError> {
        self.set_picture_value(monitor_id, VCP_BRIGHTNESS, value)
    }

    pub fn set_contrast(&self, monitor_id: &str, value: u16) -> Result<u16, MonitorError> {
        self.set_picture_value(monitor_id, VCP_CONTRAST, value)
    }

    pub fn set_volume(&self, monitor_id: &str, value: u16) -> Result<u16, MonitorError> {
        self.set_picture_value(monitor_id, VCP_VOLUME, value)
    }

    fn set_picture_value(
        &self,
        monitor_id: &str,
        code: u8,
        value: u16,
    ) -> Result<u16, MonitorError> {
        if !is_picture_value(code) {
            return Err(MonitorError::NotSupported(format!(
                "VCP code 0x{code:02X} cannot be set as picture value"
            )));
        }
        if value > 100 {
            return Err(MonitorError::InvalidValue(format!(
                "value {value} outside 0 to 100"
            )));
        }
        let (handle, _) = self.resolve(monitor_id)?;
        // Genau einmal schreiben, nie wiederholen: Es ist unklar, ob ein
        // fehlgeschlagenes Schreiben ankam. Stattdessen einmal zurücklesen.
        self.access
            .write_vcp(&handle, code, value)
            .map_err(map_ddc_error)?;
        let read_back = self.access.read_vcp(&handle, code).map_err(map_ddc_error)?;
        Ok(read_back.current)
    }

    /// Prüft ohne zu schreiben, ob der Monitor erreichbar ist und den Eingang hat.
    pub fn check_input(
        &self,
        monitor_id: &str,
        input_code: u8,
    ) -> Result<(MonitorHandle, String), MonitorError> {
        let (handle, edid_id) = self.resolve(monitor_id)?;
        let current = self
            .access
            .read_vcp(&handle, VCP_INPUT)
            .map_err(map_ddc_error)?;
        let inputs = known_inputs(&edid_id, Some(current.current));
        if !inputs.iter().any(|i| i.code == input_code) {
            return Err(MonitorError::InvalidValue(format!(
                "input 0x{input_code:02X} not in monitor inputs"
            )));
        }
        Ok((handle, edid_id))
    }

    /// Kennung, Name und Eingänge aller Monitore, ohne sie über DDC zu fragen.
    pub fn describe(&self) -> Result<Vec<(String, String, Vec<InputOption>)>, MonitorError> {
        let mut result: Vec<(String, String, Vec<InputOption>)> = Vec::new();
        for handle in self.access.list_monitors()? {
            if result.iter().all(|(id, _, _)| *id != handle.id) {
                let name = display_name(&handle);
                let inputs = known_inputs(&handle.id, None);
                result.push((handle.id, name, inputs));
            }
        }
        Ok(result)
    }

    /// Wechselt den Eingang und liest ihn bis zu 6 Sekunden lang alle
    /// 500 ms zurück, bis er bestätigt ist.
    pub fn set_input(&self, monitor_id: &str, input_code: u8) -> Result<InputOption, MonitorError> {
        let (handle, edid_id) = self.check_input(monitor_id, input_code)?;
        // Genau einmal schreiben, nie wiederholen, stattdessen zurücklesen.
        self.access
            .write_vcp(&handle, VCP_INPUT, u16::from(input_code))
            .map_err(map_ddc_error)?;
        let max_sleeps =
            (INPUT_CONFIRM_TIMEOUT.as_millis() / INPUT_CONFIRM_INTERVAL.as_millis()) as u32;
        let mut last_actual: Option<u8> = None;
        for attempt in 0..=max_sleeps {
            if attempt > 0 {
                self.clock.sleep(INPUT_CONFIRM_INTERVAL);
            }
            match self.access.read_vcp(&handle, VCP_INPUT) {
                Ok(value) => {
                    let actual = value.current as u8;
                    last_actual = Some(actual);
                    if actual == input_code {
                        return Ok(input_option(&edid_id, input_code));
                    }
                }
                Err(_) => {
                    // Noch nicht bestätigt, bis zur Frist weiterlesen.
                }
            }
        }
        Err(MonitorError::InputNotConfirmed {
            expected: input_code,
            actual: last_actual,
        })
    }

    fn read_one(&self, handle: &MonitorHandle, seen: &mut HashMap<String, usize>) -> MonitorInfo {
        let edid_id = handle.id.clone();
        // Bei zwei gleichen Modellen hängt die App `-2`, `-3`, ... an (siehe docs/api.md).
        let count = {
            let entry = seen.entry(edid_id.clone()).or_insert(0);
            *entry += 1;
            *entry
        };
        let id = if count > 1 {
            format!("{edid_id}-{count}")
        } else {
            edid_id.clone()
        };
        let name = display_name(handle);

        // Nacheinander lesen, nie parallel: alle Zugriffe laufen über diese Schleife.
        let input_vcp = self.read_optional(handle, VCP_INPUT);
        let brightness = self.read_optional(handle, VCP_BRIGHTNESS);
        let contrast = self.read_optional(handle, VCP_CONTRAST);
        let volume = self.read_optional(handle, VCP_VOLUME);
        let color = self.read_optional(handle, VCP_COLOR_PRESET);
        let usage = self.read_optional(handle, VCP_USAGE_HOURS);

        let reachable = input_vcp.is_some()
            || brightness.is_some()
            || contrast.is_some()
            || volume.is_some()
            || color.is_some()
            || usage.is_some();

        let inputs = known_inputs(&edid_id, input_vcp.map(|v| v.current));
        let input = input_vcp.map(|v| input_option(&edid_id, v.current as u8));

        MonitorInfo {
            edid_id,
            desktop_active: None,
            id,
            name,
            reachable,
            input,
            inputs,
            brightness: brightness.map(|v| v.current),
            contrast: contrast.map(|v| v.current),
            volume: volume.map(|v| v.current),
            refresh_rate_hz: None,
            color_preset: color.and_then(|v| color_preset_name(v.current)),
            usage_hours: usage.map(|v| u32::from(v.current)),
        }
    }

    fn read_optional(&self, handle: &MonitorHandle, code: u8) -> Option<VcpValue> {
        // Nicht gelieferte Werte und nicht antwortende Monitore führen zu `None`.
        self.access.read_vcp(handle, code).ok()
    }
}

fn display_name(handle: &MonitorHandle) -> String {
    profile_for(&handle.id).map_or_else(|| handle.name.clone(), |p| p.display_name.to_string())
}

fn input_option(edid_id: &str, code: u8) -> InputOption {
    InputOption {
        code,
        name: input_name(edid_id, code),
        is_pc: None,
    }
}

/// Wählbare Eingänge: aus dem Modellprofil, sonst die üblichen. Der aktuelle ist
/// immer dabei.
fn known_inputs(edid_id: &str, current: Option<u16>) -> Vec<InputOption> {
    let mut codes: Vec<u8> = match profile_for(edid_id) {
        Some(profile) => profile.inputs.iter().map(|(code, _)| *code).collect(),
        None => vec![0x0F, 0x10, 0x11, 0x12],
    };
    if let Some(code) = current.map(|c| c as u8) {
        if !codes.contains(&code) {
            codes.push(code);
        }
    }
    codes
        .into_iter()
        .map(|c| input_option(edid_id, c))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap as Map;
    use std::sync::Mutex;

    struct FakeAccess {
        monitors: Vec<MonitorHandle>,
        // (monitor id, VCP code) -> Ergebnis
        values: Mutex<Map<(String, u8), Result<VcpValue, DdcError>>>,
        calls: Mutex<Vec<(String, u8)>>,
        writes: Mutex<Vec<(String, u8, u16)>>,
        // Vorgegebene Leseergebnisse, die vor den gespeicherten Werten dran sind.
        read_queue: Mutex<Vec<Result<VcpValue, DdcError>>>,
        write_error: Mutex<Option<DdcError>>,
        apply_writes: bool,
        list_error: Option<MonitorError>,
    }

    struct FakeClock {
        sleeps: Mutex<Vec<Duration>>,
    }

    impl Clock for FakeClock {
        fn sleep(&self, duration: Duration) {
            self.sleeps.lock().unwrap().push(duration);
        }
    }

    impl FakeAccess {
        fn new(monitors: Vec<MonitorHandle>) -> Self {
            Self {
                monitors,
                values: Mutex::new(Map::new()),
                calls: Mutex::new(Vec::new()),
                writes: Mutex::new(Vec::new()),
                read_queue: Mutex::new(Vec::new()),
                write_error: Mutex::new(None),
                apply_writes: true,
                list_error: None,
            }
        }
        fn set(&mut self, id: &str, code: u8, current: u16, maximum: u16) {
            self.values.lock().unwrap().insert(
                (id.to_string(), code),
                Ok(VcpValue {
                    code,
                    type_code: 0,
                    maximum,
                    current,
                }),
            );
        }
        fn set_err(&mut self, id: &str, code: u8, err: DdcError) {
            self.values
                .lock()
                .unwrap()
                .insert((id.to_string(), code), Err(err));
        }
        fn queue_read(&mut self, code: u8, current: u16) {
            self.read_queue.lock().unwrap().push(Ok(VcpValue {
                code,
                type_code: 0,
                maximum: 100,
                current,
            }));
        }
    }

    impl MonitorAccess for FakeAccess {
        fn list_monitors(&self) -> Result<Vec<MonitorHandle>, MonitorError> {
            match &self.list_error {
                Some(e) => Err(e.clone()),
                None => Ok(self.monitors.clone()),
            }
        }
        fn read_vcp(&self, monitor: &MonitorHandle, code: u8) -> Result<VcpValue, DdcError> {
            self.calls.lock().unwrap().push((monitor.id.clone(), code));
            {
                let mut queue = self.read_queue.lock().unwrap();
                if !queue.is_empty() {
                    return queue.remove(0);
                }
            }
            self.values
                .lock()
                .unwrap()
                .get(&(monitor.id.clone(), code))
                .cloned()
                .unwrap_or(Err(DdcError::Unsupported))
        }
        fn write_vcp(&self, monitor: &MonitorHandle, code: u8, value: u16) -> Result<(), DdcError> {
            self.writes
                .lock()
                .unwrap()
                .push((monitor.id.clone(), code, value));
            if let Some(err) = self.write_error.lock().unwrap().clone() {
                return Err(err);
            }
            if self.apply_writes {
                let mut values = self.values.lock().unwrap();
                let maximum = values
                    .get(&(monitor.id.clone(), code))
                    .and_then(|r| r.as_ref().ok())
                    .map(|v| v.maximum)
                    .unwrap_or(100);
                values.insert(
                    (monitor.id.clone(), code),
                    Ok(VcpValue {
                        code,
                        type_code: 0,
                        maximum,
                        current: value,
                    }),
                );
            }
            Ok(())
        }
    }

    fn two_monitors() -> FakeAccess {
        let mut fake = FakeAccess::new(vec![
            MonitorHandle::new("MSI3CD7", "Generic"),
            MonitorHandle::new("GSM9E80", "Generic"),
        ]);
        // MSI: alle Werte, USB-C aktiv. Rohwerte wie in der Spezifikation.
        fake.set("MSI3CD7", VCP_INPUT, 0x10, 0x12);
        fake.set("MSI3CD7", VCP_BRIGHTNESS, 10, 100);
        fake.set("MSI3CD7", VCP_CONTRAST, 70, 100);
        fake.set("MSI3CD7", VCP_VOLUME, 50, 100);
        fake.set("MSI3CD7", VCP_COLOR_PRESET, 0x06, 0x0D);
        fake.set_err("MSI3CD7", VCP_USAGE_HOURS, DdcError::Unsupported);
        // LG: kein Ton, keine Betriebsstunden.
        fake.set("GSM9E80", VCP_INPUT, 0x0F, 0x12);
        fake.set("GSM9E80", VCP_BRIGHTNESS, 80, 100);
        fake.set("GSM9E80", VCP_CONTRAST, 75, 100);
        fake.set_err("GSM9E80", VCP_VOLUME, DdcError::Unsupported);
        fake.set("GSM9E80", VCP_COLOR_PRESET, 0x05, 0x0D);
        fake.set_err("GSM9E80", VCP_USAGE_HOURS, DdcError::Unsupported);
        fake
    }

    #[test]
    fn shows_both_monitors_with_values() {
        let service = MonitorService::new(two_monitors());
        let monitors = service.read_monitors().unwrap();
        assert_eq!(monitors.len(), 2);
        let msi = &monitors[0];
        assert_eq!(msi.id, "MSI3CD7");
        assert_eq!(msi.name, "MPG271QX OLED");
        assert!(msi.reachable);
        assert_eq!(msi.input.as_ref().unwrap().code, 0x10);
        assert_eq!(msi.input.as_ref().unwrap().name, "USB-C");
        assert_eq!(msi.brightness, Some(10));
        assert_eq!(msi.contrast, Some(70));
        assert_eq!(msi.volume, Some(50));
        assert_eq!(msi.color_preset.as_deref(), Some("7500 K"));
        // Nicht gelieferte Werte bleiben None und werden ausgeblendet.
        assert_eq!(msi.usage_hours, None);
        let lg = &monitors[1];
        assert_eq!(lg.volume, None);
        assert_eq!(lg.input.as_ref().unwrap().name, "DisplayPort");
    }

    #[test]
    fn inputs_always_contain_current_input() {
        // Aktiver Eingang (0x11) steht im GSM-Profil und darf nicht doppelt vorkommen.
        let mut fake = FakeAccess::new(vec![MonitorHandle::new("GSM9E80", "Generic")]);
        fake.set("GSM9E80", VCP_INPUT, 0x11, 0x12);
        let monitors = MonitorService::new(fake).read_monitors().unwrap();
        let inputs = &monitors[0].inputs;
        assert!(inputs.iter().any(|i| i.code == 0x0F));
        assert!(
            inputs.iter().any(|i| i.code == 0x11 && i.name == "HDMI 1"),
            "aktueller Eingang fehlt in {inputs:?}"
        );
        assert_eq!(
            inputs.iter().filter(|i| i.code == 0x11).count(),
            1,
            "aktueller Eingang darf nur einmal vorkommen"
        );
        // Ist der aktuelle Eingang schon im Profil, kommt er nicht doppelt vor.
        let mut fake = FakeAccess::new(vec![MonitorHandle::new("MSI3CD7", "Generic")]);
        fake.set("MSI3CD7", VCP_INPUT, 0x10, 0x12);
        let monitors = MonitorService::new(fake).read_monitors().unwrap();
        assert_eq!(
            monitors[0].inputs.iter().filter(|i| i.code == 0x10).count(),
            1
        );
    }

    #[test]
    fn unreachable_monitor_stays_listed_without_values() {
        let mut fake = FakeAccess::new(vec![MonitorHandle::new("MSI3CD7", "MSI")]);
        for code in [
            VCP_INPUT,
            VCP_BRIGHTNESS,
            VCP_CONTRAST,
            VCP_VOLUME,
            VCP_COLOR_PRESET,
            VCP_USAGE_HOURS,
        ] {
            fake.set_err(
                "MSI3CD7",
                code,
                DdcError::Transport("status -1".to_string()),
            );
        }
        let monitors = MonitorService::new(fake).read_monitors().unwrap();
        assert_eq!(monitors.len(), 1);
        assert!(!monitors[0].reachable);
        assert_eq!(monitors[0].input, None);
        assert_eq!(monitors[0].brightness, None);
    }

    #[test]
    fn reads_sequentially_in_fixed_order() {
        let fake = two_monitors();
        let service = MonitorService::new(fake);
        let _ = service.read_monitors().unwrap();
        let calls = service.access().calls.lock().unwrap().clone();
        // Pro Monitor genau die sechs Lesezugriffe in fester Reihenfolge.
        let expected_codes = [
            VCP_INPUT,
            VCP_BRIGHTNESS,
            VCP_CONTRAST,
            VCP_VOLUME,
            VCP_COLOR_PRESET,
            VCP_USAGE_HOURS,
        ];
        assert_eq!(calls.len(), 12);
        for (index, (_, code)) in calls.iter().enumerate() {
            assert_eq!(*code, expected_codes[index % expected_codes.len()]);
        }
        assert!(calls[..6].iter().all(|(id, _)| id == "MSI3CD7"));
        assert!(calls[6..].iter().all(|(id, _)| id == "GSM9E80"));
    }

    #[test]
    fn duplicate_edid_ids_get_suffix() {
        let mut fake = FakeAccess::new(vec![
            MonitorHandle::new("MSI3CD7", "A"),
            MonitorHandle::new("MSI3CD7", "B"),
        ]);
        fake.set("MSI3CD7", VCP_INPUT, 0x0F, 0x12);
        let monitors = MonitorService::new(fake).read_monitors().unwrap();
        assert_eq!(monitors[0].id, "MSI3CD7");
        assert_eq!(monitors[1].id, "MSI3CD7-2");
    }

    fn one_msi() -> FakeAccess {
        let mut fake = FakeAccess::new(vec![MonitorHandle::new("MSI3CD7", "Generic")]);
        fake.set("MSI3CD7", VCP_INPUT, 0x0F, 0x12);
        fake.set("MSI3CD7", VCP_BRIGHTNESS, 10, 100);
        fake.set("MSI3CD7", VCP_CONTRAST, 70, 100);
        fake.set("MSI3CD7", VCP_VOLUME, 50, 100);
        fake
    }

    #[test]
    fn set_brightness_writes_once_and_returns_read_back() {
        let service = MonitorService::new(one_msi());
        assert_eq!(service.set_brightness("MSI3CD7", 42).unwrap(), 42);
        let writes = service.access().writes.lock().unwrap().clone();
        assert_eq!(writes, vec![("MSI3CD7".to_string(), VCP_BRIGHTNESS, 42)]);
    }

    #[test]
    fn set_value_returns_read_back_not_requested_when_they_differ() {
        // Nach dem Schreiben meldet der Monitor 33 statt der gestellten 42:
        // Kein zweites Schreiben, der gelesene Wert gewinnt.
        let mut fake = one_msi();
        fake.queue_read(VCP_BRIGHTNESS, 33);
        let service = MonitorService::new(fake);
        assert_eq!(service.set_contrast("MSI3CD7", 42).unwrap(), 33);
        assert_eq!(service.access().writes.lock().unwrap().len(), 1);
    }

    #[test]
    fn rejects_unsupported_code_without_writing() {
        let service = MonitorService::new(one_msi());
        for code in [VCP_COLOR_PRESET, VCP_INPUT, 0x04] {
            let err = service.set_picture_value("MSI3CD7", code, 5).unwrap_err();
            assert_eq!(err.code(), "not_supported");
        }
        assert!(service.access().writes.lock().unwrap().is_empty());
    }

    #[test]
    fn rejects_value_over_100_without_writing() {
        let service = MonitorService::new(one_msi());
        let err = service.set_brightness("MSI3CD7", 101).unwrap_err();
        assert_eq!(err.code(), "invalid_value");
        let err = service.set_volume("MSI3CD7", 1000).unwrap_err();
        assert_eq!(err.code(), "invalid_value");
        assert!(service.access().writes.lock().unwrap().is_empty());
        // 0 und 100 sind erlaubt.
        assert_eq!(service.set_brightness("MSI3CD7", 0).unwrap(), 0);
        assert_eq!(service.set_brightness("MSI3CD7", 100).unwrap(), 100);
    }

    #[test]
    fn rejects_unknown_monitor_and_resolves_suffix() {
        let mut fake = FakeAccess::new(vec![
            MonitorHandle::new("MSI3CD7", "A"),
            MonitorHandle::new("MSI3CD7", "B"),
        ]);
        fake.set("MSI3CD7", VCP_BRIGHTNESS, 10, 100);
        let service = MonitorService::new(fake);
        let err = service.set_brightness("UNKNOWN", 10).unwrap_err();
        assert_eq!(err.code(), "not_found");
        assert!(service.access().writes.lock().unwrap().is_empty());
        assert_eq!(service.set_brightness("MSI3CD7-2", 20).unwrap(), 20);
        assert_eq!(service.access().writes.lock().unwrap().len(), 1);
    }

    #[test]
    fn set_input_confirms_immediately() {
        let clock = Arc::new(FakeClock {
            sleeps: Mutex::new(Vec::new()),
        });
        let service = MonitorService::with_clock(one_msi(), clock.clone());
        let input = service.set_input("MSI3CD7", 0x11).unwrap();
        assert_eq!(input.code, 0x11);
        assert_eq!(input.name, "HDMI 1");
        assert_eq!(service.access().writes.lock().unwrap().len(), 1);
        assert!(clock.sleeps.lock().unwrap().is_empty());
    }

    #[test]
    fn set_input_polls_every_500ms_until_confirmed() {
        // Validierung liest 0x0F, danach meldet der Monitor noch zweimal
        // den alten Eingang, erst dann den neuen.
        let mut fake = one_msi();
        fake.queue_read(VCP_INPUT, 0x0F);
        fake.queue_read(VCP_INPUT, 0x0F);
        fake.queue_read(VCP_INPUT, 0x0F);
        let clock = Arc::new(FakeClock {
            sleeps: Mutex::new(Vec::new()),
        });
        let service = MonitorService::with_clock(fake, clock.clone());
        let input = service.set_input("MSI3CD7", 0x11).unwrap();
        assert_eq!(input.code, 0x11);
        assert_eq!(
            *clock.sleeps.lock().unwrap(),
            vec![Duration::from_millis(500), Duration::from_millis(500)]
        );
        assert_eq!(service.access().writes.lock().unwrap().len(), 1);
    }

    #[test]
    fn set_input_not_confirmed_after_six_seconds() {
        let mut fake = one_msi();
        fake.apply_writes = false;
        let clock = Arc::new(FakeClock {
            sleeps: Mutex::new(Vec::new()),
        });
        let service = MonitorService::with_clock(fake, clock.clone());
        let err = service.set_input("MSI3CD7", 0x11).unwrap_err();
        assert_eq!(err.code(), "input_not_confirmed");
        assert_eq!(service.access().writes.lock().unwrap().len(), 1);
        let sleeps = clock.sleeps.lock().unwrap().clone();
        assert_eq!(sleeps.len(), 12);
        assert!(sleeps.iter().all(|d| *d == Duration::from_millis(500)));
        assert_eq!(sleeps.iter().sum::<Duration>(), Duration::from_secs(6));
    }

    #[test]
    fn rejects_unknown_input_without_writing() {
        let service = MonitorService::new(one_msi());
        let err = service.set_input("MSI3CD7", 0x01).unwrap_err();
        assert_eq!(err.code(), "invalid_value");
        assert!(service.access().writes.lock().unwrap().is_empty());
    }

    #[test]
    fn write_failure_is_monitor_unreachable_and_not_retried() {
        let fake = one_msi();
        *fake.write_error.lock().unwrap() = Some(DdcError::Transport("status -1".to_string()));
        let service = MonitorService::new(fake);
        let err = service.set_brightness("MSI3CD7", 10).unwrap_err();
        assert_eq!(err.code(), "monitor_unreachable");
        assert_eq!(service.access().writes.lock().unwrap().len(), 1);
    }

    #[test]
    fn unsupported_write_is_not_supported() {
        let fake = one_msi();
        *fake.write_error.lock().unwrap() = Some(DdcError::Unsupported);
        let service = MonitorService::new(fake);
        let err = service.set_brightness("MSI3CD7", 10).unwrap_err();
        assert_eq!(err.code(), "not_supported");
    }

    #[test]
    fn color_preset_ff_is_hidden_in_monitor_info() {
        let mut fake = one_msi();
        fake.set("MSI3CD7", VCP_COLOR_PRESET, 0xFF, 0xFF);
        let monitors = MonitorService::new(fake).read_monitors().unwrap();
        assert_eq!(monitors[0].color_preset, None);
    }

    #[test]
    fn no_nvidia_is_reported_as_error() {
        let mut fake = FakeAccess::new(vec![]);
        fake.list_error = Some(MonitorError::NoNvapi("nvapi64.dll not found".to_string()));
        let err = MonitorService::new(fake).read_monitors().unwrap_err();
        assert_eq!(err.code(), "no_nvidia");
    }
}
