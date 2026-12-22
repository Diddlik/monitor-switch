//! Abschalten und Aktivieren von Monitoren im Windows-Desktop.
//!
//! Die Regeln stehen hier und sind ohne Windows testbar. Den echten Zugriff
//! liefert `windows_desktop`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::monitor::{Clock, MonitorError};

// Aufbau von DISPLAYCONFIG_PATH_INFO und DISPLAYCONFIG_MODE_INFO.
pub const PATH_SIZE: usize = 72;
pub const MODE_SIZE: usize = 64;
const PATH_SOURCE_MODE: usize = 12;
const PATH_TARGET_MODE: usize = 32;
const PATH_REFRESH_NUMERATOR: usize = 48;
const PATH_REFRESH_DENOMINATOR: usize = 52;
const PATH_FLAGS: usize = 68;
const PATH_ACTIVE: u32 = 1;
const MODE_X: usize = 28;
const MODE_Y: usize = 32;
const INVALID_MODE: u32 = u32::MAX;

const VERIFY_ATTEMPTS: u32 = 12;
const VERIFY_INTERVAL: Duration = Duration::from_millis(250);

fn get_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveDisplay {
    /// EDID-Kennung, z. B. `MSI3CD7`.
    pub id: String,
    /// Index des Pfads in `Layout::paths`.
    pub path: usize,
}

/// Anordnung der aktiven Monitore, so wie Windows sie liefert und annimmt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub paths: Vec<u8>,
    pub modes: Vec<u8>,
    pub displays: Vec<ActiveDisplay>,
}

impl Layout {
    pub fn contains(&self, id: &str) -> bool {
        self.displays.iter().any(|d| d.id == id)
    }

    /// Prüft die Längen, bevor Daten aus einer Datei an Windows gehen.
    fn is_valid(&self) -> bool {
        self.paths.len().is_multiple_of(PATH_SIZE)
            && self.modes.len().is_multiple_of(MODE_SIZE)
            && !self.displays.is_empty()
            && self
                .displays
                .iter()
                .all(|d| d.path < self.paths.len() / PATH_SIZE)
    }

    pub fn refresh_rate_hz(&self, id: &str) -> Option<f64> {
        let display = self.displays.iter().find(|d| d.id == id)?;
        let base = display.path * PATH_SIZE;
        let numerator = get_u32(&self.paths, base + PATH_REFRESH_NUMERATOR);
        let denominator = get_u32(&self.paths, base + PATH_REFRESH_DENOMINATOR);
        (denominator != 0).then(|| f64::from(numerator) / f64::from(denominator))
    }

    /// Byte-Position des Quellmodus, der Auflösung und Position enthält.
    fn source_mode(&self, path: usize) -> Option<usize> {
        let index = get_u32(&self.paths, path * PATH_SIZE + PATH_SOURCE_MODE) as usize;
        (index < self.modes.len() / MODE_SIZE).then_some(index * MODE_SIZE)
    }

    /// Dieselbe Anordnung ohne die genannten Monitore. Windows verlangt einen
    /// Hauptmonitor bei 0,0. Fehlt er danach, rückt der erste übrige dorthin.
    fn without(&self, ids: &[String]) -> Layout {
        let mut layout = self.clone();
        for display in self.displays.iter().filter(|d| ids.contains(&d.id)) {
            let base = display.path * PATH_SIZE;
            let flags = get_u32(&layout.paths, base + PATH_FLAGS) & !PATH_ACTIVE;
            put_u32(&mut layout.paths, base + PATH_FLAGS, flags);
            put_u32(&mut layout.paths, base + PATH_SOURCE_MODE, INVALID_MODE);
            put_u32(&mut layout.paths, base + PATH_TARGET_MODE, INVALID_MODE);
        }
        layout.displays.retain(|d| !ids.contains(&d.id));

        let mut sources: Vec<usize> = layout
            .displays
            .iter()
            .filter_map(|d| layout.source_mode(d.path))
            .collect();
        sources.sort_unstable();
        sources.dedup();
        let position = |layout: &Layout, at: usize| {
            (
                get_u32(&layout.modes, at + MODE_X) as i32,
                get_u32(&layout.modes, at + MODE_Y) as i32,
            )
        };
        let positions: Vec<_> = sources.iter().map(|at| position(&layout, *at)).collect();
        if let (Some((dx, dy)), false) = (positions.first(), positions.contains(&(0, 0))) {
            for (at, (x, y)) in sources.iter().zip(&positions) {
                put_u32(&mut layout.modes, at + MODE_X, x.wrapping_sub(*dx) as u32);
                put_u32(&mut layout.modes, at + MODE_Y, y.wrapping_sub(*dy) as u32);
            }
        }
        layout
    }
}

/// Austauschbarer Zugriff auf den Windows-Desktop.
pub trait DesktopAccess: Send + Sync {
    fn active(&self) -> Result<Layout, MonitorError>;
    /// Anzahl der angeschlossenen Monitore, auch der abgeschalteten.
    fn connected_count(&self) -> Result<usize, MonitorError>;
    /// Wendet eine Anordnung an, ohne sie dauerhaft in Windows zu speichern.
    fn apply(&self, layout: &Layout) -> Result<(), MonitorError>;
    /// Erweitert den Desktop auf alle angeschlossenen Monitore.
    fn extend_all(&self) -> Result<(), MonitorError>;
}

/// Anordnung vor dem Abschalten und die seitdem abgeschalteten Monitore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    layout: Layout,
    detached: Vec<String>,
}

pub struct DesktopService<D: DesktopAccess> {
    access: D,
    clock: Arc<dyn Clock>,
    file: PathBuf,
    saved: Mutex<Option<Saved>>,
}

impl<D: DesktopAccess> DesktopService<D> {
    pub fn new(access: D, clock: Arc<dyn Clock>, file: PathBuf) -> Self {
        Self {
            access,
            clock,
            file,
            saved: Mutex::new(None),
        }
    }

    pub fn active(&self) -> Result<Layout, MonitorError> {
        self.access.active()
    }

    pub fn deactivate(&self, id: &str) -> Result<(), MonitorError> {
        let mut saved = self.lock();
        let current = self.access.active()?;
        if !current.contains(id) {
            return Ok(());
        }
        if !current.displays.iter().any(|d| d.id != id) {
            return Err(MonitorError::LastActiveMonitor);
        }
        self.forget_reactivated(&mut saved, &current);

        let previous = saved.clone();
        let mut next = previous.clone().unwrap_or(Saved {
            layout: current.clone(),
            detached: Vec::new(),
        });
        // Kam ein Monitor erst später dazu, kennt ihn die alte Anordnung nicht.
        if !next.layout.contains(id) {
            next.layout = current.clone();
        }
        next.detached.push(id.to_string());
        // Erst sichern, dann abschalten: So bleibt nach einem Absturz der Weg zurück.
        self.store(&next)?;
        if let Err(error) = self.access.apply(&current.without(&[id.to_string()])) {
            match &previous {
                Some(previous) => self.store(previous)?,
                None => self.delete_file(),
            }
            return Err(error);
        }
        *saved = Some(next);
        Ok(())
    }

    pub fn activate(&self, id: &str) -> Result<(), MonitorError> {
        let mut saved = self.lock();
        let current = self.access.active()?;
        self.forget_reactivated(&mut saved, &current);
        if current.contains(id) {
            return Ok(());
        }
        let restored = saved
            .as_ref()
            .filter(|s| s.layout.contains(id))
            .is_some_and(|s| {
                let others: Vec<String> = s.detached.iter().filter(|d| *d != id).cloned().collect();
                self.access.apply(&s.layout.without(&others)).is_ok()
                    && self.wait_for(|layout| layout.contains(id))
            });
        if !restored {
            self.access.extend_all()?;
            if !self.wait_for(|layout| layout.contains(id)) {
                return Err(MonitorError::Desktop(format!("{id} did not become active")));
            }
        }
        let current = self.access.active()?;
        self.forget_reactivated(&mut saved, &current);
        Ok(())
    }

    /// Hat die App diesen Monitor abgeschaltet?
    pub fn is_detached(&self, id: &str) -> bool {
        self.lock()
            .as_ref()
            .is_some_and(|s| s.detached.iter().any(|d| d == id))
    }

    pub fn activate_all(&self) -> Result<(), MonitorError> {
        let mut saved = self.lock();
        self.activate_all_locked(&mut saved)
    }

    /// Beim Beenden: aktiviert nur, was die App selbst abgeschaltet hat.
    pub fn restore(&self) -> Result<(), MonitorError> {
        self.restore_locked(&mut self.lock())
    }

    /// Beim Start: holt Monitore zurück, die vor einem Absturz abgeschaltet waren.
    pub fn recover(&self) -> Result<(), MonitorError> {
        let mut saved = self.lock();
        let Ok(text) = std::fs::read_to_string(&self.file) else {
            return Ok(());
        };
        match serde_json::from_str::<Saved>(&text) {
            Ok(stored) if stored.layout.is_valid() => *saved = Some(stored),
            _ => {
                // Unlesbare Datei: Lieber alles aktivieren als einen Monitor verlieren.
                self.activate_all_locked(&mut saved)?;
                self.delete_file();
                return Ok(());
            }
        }
        let current = self.access.active()?;
        self.forget_reactivated(&mut saved, &current);
        self.restore_locked(&mut saved)
    }

    fn activate_all_locked(&self, saved: &mut Option<Saved>) -> Result<(), MonitorError> {
        if saved.is_some() {
            self.restore_locked(saved)?;
        }
        let connected = self.access.connected_count()?;
        if self.access.active()?.displays.len() < connected {
            self.access.extend_all()?;
            if !self.wait_for(|layout| layout.displays.len() >= connected) {
                return Err(MonitorError::Desktop(
                    "not all monitors became active".to_string(),
                ));
            }
        }
        Ok(())
    }

    /// Aktiviert die von der App abgeschalteten Monitore. Andere, die der Nutzer
    /// in Windows selbst abgeschaltet hat, bleiben möglichst unberührt.
    fn restore_locked(&self, saved: &mut Option<Saved>) -> Result<(), MonitorError> {
        let Some(s) = saved.as_ref() else {
            return Ok(());
        };
        let all_back = |layout: &Layout| s.detached.iter().all(|id| layout.contains(id));
        if self.access.apply(&s.layout).is_err() || !self.wait_for(all_back) {
            self.access.extend_all()?;
            // Ein abgezogener Monitor kommt nicht zurück. Dann ist alles getan,
            // sobald jeder angeschlossene aktiv ist.
            let connected = self.access.connected_count()?;
            if !self.wait_for(|layout| all_back(layout) || layout.displays.len() >= connected) {
                return Err(MonitorError::Desktop(
                    "detached monitors did not become active".to_string(),
                ));
            }
        }
        *saved = None;
        self.delete_file();
        Ok(())
    }

    /// Vergisst Monitore, die inzwischen wieder aktiv sind, z. B. über die
    /// Windows-Einstellungen.
    fn forget_reactivated(&self, saved: &mut Option<Saved>, current: &Layout) {
        let Some(s) = saved.as_mut() else { return };
        let before = s.detached.len();
        s.detached.retain(|id| !current.contains(id));
        if s.detached.is_empty() {
            *saved = None;
            self.delete_file();
        } else if s.detached.len() != before {
            // Die alte Datei bliebe gültig, sie nennt höchstens zu viele Monitore.
            let _ = self.store(s);
        }
    }

    fn wait_for(&self, done: impl Fn(&Layout) -> bool) -> bool {
        for attempt in 0..=VERIFY_ATTEMPTS {
            if attempt > 0 {
                self.clock.sleep(VERIFY_INTERVAL);
            }
            if self.access.active().is_ok_and(|layout| done(&layout)) {
                return true;
            }
        }
        false
    }

    fn store(&self, saved: &Saved) -> Result<(), MonitorError> {
        let write = || -> std::io::Result<()> {
            if let Some(folder) = self.file.parent() {
                std::fs::create_dir_all(folder)?;
            }
            let temporary = self.file.with_extension("tmp");
            std::fs::write(&temporary, serde_json::to_vec(saved)?)?;
            std::fs::rename(&temporary, &self.file)
        };
        write().map_err(|e| MonitorError::Desktop(format!("cannot save layout: {e}")))
    }

    fn delete_file(&self) {
        let _ = std::fs::remove_file(&self.file);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Saved>> {
        self.saved.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    pub struct NoWait;
    impl Clock for NoWait {
        fn sleep(&self, _: Duration) {}
    }

    /// Baut eine Anordnung aus (Kennung, x, y, Hz).
    pub fn layout(displays: &[(&str, i32, i32, u32)]) -> Layout {
        let mut paths = vec![0u8; displays.len() * PATH_SIZE];
        let mut modes = vec![0u8; displays.len() * MODE_SIZE];
        for (i, (_, x, y, hz)) in displays.iter().enumerate() {
            let base = i * PATH_SIZE;
            put_u32(&mut paths, base + PATH_SOURCE_MODE, i as u32);
            put_u32(&mut paths, base + PATH_REFRESH_NUMERATOR, hz * 1000);
            put_u32(&mut paths, base + PATH_REFRESH_DENOMINATOR, 1000);
            put_u32(&mut paths, base + PATH_FLAGS, PATH_ACTIVE);
            put_u32(&mut modes, i * MODE_SIZE + MODE_X, *x as u32);
            put_u32(&mut modes, i * MODE_SIZE + MODE_Y, *y as u32);
        }
        Layout {
            paths,
            modes,
            displays: displays
                .iter()
                .enumerate()
                .map(|(path, d)| ActiveDisplay {
                    id: d.0.to_string(),
                    path,
                })
                .collect(),
        }
    }

    pub struct FakeDesktop {
        pub current: Mutex<Layout>,
        full: Layout,
        pub fail_apply: Mutex<bool>,
        extends: AtomicU32,
    }

    impl FakeDesktop {
        pub fn new(full: Layout) -> Arc<Self> {
            Arc::new(Self {
                current: Mutex::new(full.clone()),
                full,
                fail_apply: Mutex::new(false),
                extends: AtomicU32::new(0),
            })
        }
        fn ids(&self) -> Vec<String> {
            let current = self.current.lock().unwrap();
            current.displays.iter().map(|d| d.id.clone()).collect()
        }
    }

    impl DesktopAccess for Arc<FakeDesktop> {
        fn active(&self) -> Result<Layout, MonitorError> {
            Ok(self.current.lock().unwrap().clone())
        }
        fn connected_count(&self) -> Result<usize, MonitorError> {
            Ok(self.full.displays.len())
        }
        fn apply(&self, layout: &Layout) -> Result<(), MonitorError> {
            if *self.fail_apply.lock().unwrap() {
                return Err(MonitorError::Desktop("rejected".to_string()));
            }
            assert!(!layout.displays.is_empty(), "desktop without monitor");
            for display in &layout.displays {
                let flags = get_u32(&layout.paths, display.path * PATH_SIZE + PATH_FLAGS);
                assert_eq!(flags & PATH_ACTIVE, PATH_ACTIVE);
            }
            *self.current.lock().unwrap() = layout.clone();
            Ok(())
        }
        fn extend_all(&self) -> Result<(), MonitorError> {
            self.extends.fetch_add(1, Ordering::SeqCst);
            *self.current.lock().unwrap() = self.full.clone();
            Ok(())
        }
    }

    /// Eigener Ordner pro Test, wird am Ende gelöscht.
    pub struct TempFile(pub PathBuf);
    impl TempFile {
        pub fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let n = NEXT.fetch_add(1, Ordering::SeqCst);
            let name = format!("monitor-switch-test-{}-{n}", std::process::id());
            Self(std::env::temp_dir().join(name).join("layout.json"))
        }
    }
    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
        }
    }

    fn desk() -> Arc<FakeDesktop> {
        FakeDesktop::new(layout(&[
            ("GSM9E80", 0, 0, 72),
            ("MSI3CD7", 5120, 731, 360),
        ]))
    }

    fn service(desk: &Arc<FakeDesktop>, file: &TempFile) -> DesktopService<Arc<FakeDesktop>> {
        DesktopService::new(Arc::clone(desk), Arc::new(NoWait), file.0.clone())
    }

    #[test]
    fn monitor_comes_back_with_the_old_layout() {
        let (desk, file) = (desk(), TempFile::new());
        let service = service(&desk, &file);
        let before = desk.active().unwrap();
        service.deactivate("MSI3CD7").unwrap();
        assert_eq!(desk.ids(), ["GSM9E80"]);
        assert!(file.0.exists());
        service.activate("MSI3CD7").unwrap();
        assert_eq!(desk.active().unwrap(), before);
        assert_eq!(desk.extends.load(Ordering::SeqCst), 0);
        assert!(!file.0.exists());
    }

    #[test]
    fn last_active_monitor_stays_on() {
        let (desk, file) = (desk(), TempFile::new());
        let service = service(&desk, &file);
        service.deactivate("MSI3CD7").unwrap();
        let error = service.deactivate("GSM9E80").unwrap_err();
        assert_eq!(error.code(), "last_active_monitor");
        assert_eq!(desk.ids(), ["GSM9E80"]);
    }

    #[test]
    fn remaining_monitor_becomes_primary() {
        let (desk, file) = (desk(), TempFile::new());
        let service = service(&desk, &file);
        service.deactivate("GSM9E80").unwrap();
        let current = desk.active().unwrap();
        let at = current.source_mode(current.displays[0].path).unwrap();
        assert_eq!(get_u32(&current.modes, at + MODE_X), 0);
        assert_eq!(get_u32(&current.modes, at + MODE_Y), 0);
        // Danach stimmen die alten Positionen wieder.
        service.activate("GSM9E80").unwrap();
        assert_eq!(desk.active().unwrap(), desk.full);
    }

    #[test]
    fn monitors_come_back_one_by_one() {
        let desk = FakeDesktop::new(layout(&[
            ("A", 0, 0, 60),
            ("B", 100, 0, 60),
            ("C", 200, 0, 60),
        ]));
        let file = TempFile::new();
        let service = service(&desk, &file);
        service.deactivate("B").unwrap();
        service.deactivate("C").unwrap();
        service.activate("B").unwrap();
        assert_eq!(desk.ids(), ["A", "B"]);
        assert!(file.0.exists());
        service.activate("C").unwrap();
        assert_eq!(desk.active().unwrap(), desk.full);
        assert!(!file.0.exists());
    }

    #[test]
    fn falls_back_to_extending_when_the_layout_no_longer_fits() {
        let (desk, file) = (desk(), TempFile::new());
        let service = service(&desk, &file);
        service.deactivate("MSI3CD7").unwrap();
        *desk.fail_apply.lock().unwrap() = true;
        service.activate_all().unwrap();
        assert_eq!(desk.extends.load(Ordering::SeqCst), 1);
        assert_eq!(desk.ids().len(), 2);
        assert!(!file.0.exists());
    }

    #[test]
    fn failed_detach_leaves_nothing_behind() {
        let (desk, file) = (desk(), TempFile::new());
        let service = service(&desk, &file);
        *desk.fail_apply.lock().unwrap() = true;
        assert!(service.deactivate("MSI3CD7").is_err());
        assert_eq!(desk.ids().len(), 2);
        assert!(!file.0.exists());
    }

    #[test]
    fn restores_after_a_crash() {
        let (desk, file) = (desk(), TempFile::new());
        let before = desk.active().unwrap();
        service(&desk, &file).deactivate("MSI3CD7").unwrap();
        // Neue Instanz ohne Beenden der alten, wie nach einem Absturz.
        service(&desk, &file).recover().unwrap();
        assert_eq!(desk.active().unwrap(), before);
        assert!(!file.0.exists());
    }

    #[test]
    fn damaged_file_activates_all_monitors() {
        let (desk, file) = (desk(), TempFile::new());
        service(&desk, &file).deactivate("MSI3CD7").unwrap();
        std::fs::write(&file.0, "{ broken").unwrap();
        service(&desk, &file).recover().unwrap();
        assert_eq!(desk.ids().len(), 2);
        assert!(!file.0.exists());
    }

    #[test]
    fn nothing_happens_when_all_monitors_are_active() {
        let (desk, file) = (desk(), TempFile::new());
        let service = service(&desk, &file);
        service.recover().unwrap();
        service.restore().unwrap();
        service.activate_all().unwrap();
        assert_eq!(desk.extends.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn monitor_reactivated_in_windows_is_forgotten() {
        let (desk, file) = (desk(), TempFile::new());
        let service = service(&desk, &file);
        service.deactivate("MSI3CD7").unwrap();
        // Der Nutzer aktiviert ihn in Windows an anderer Stelle.
        let moved = layout(&[("GSM9E80", 0, 0, 72), ("MSI3CD7", -2560, 0, 360)]);
        *desk.current.lock().unwrap() = moved.clone();
        service.deactivate("MSI3CD7").unwrap();
        service.activate("MSI3CD7").unwrap();
        assert_eq!(desk.active().unwrap(), moved);
    }

    #[test]
    fn restore_leaves_monitors_alone_that_the_user_disabled() {
        let desk = FakeDesktop::new(layout(&[
            ("A", 0, 0, 60),
            ("B", 100, 0, 60),
            ("TV", 200, 0, 60),
        ]));
        let file = TempFile::new();
        let without_tv = desk.full.without(&["TV".to_string()]);
        *desk.current.lock().unwrap() = without_tv;
        let service = service(&desk, &file);
        service.deactivate("B").unwrap();
        service.restore().unwrap();
        assert_eq!(desk.ids(), ["A", "B"]);
        // Nur der ausdrückliche Befehl holt auch den Fernseher dazu.
        service.activate_all().unwrap();
        assert_eq!(desk.ids(), ["A", "B", "TV"]);
    }

    #[test]
    fn refresh_rate_comes_from_the_layout() {
        let layout = layout(&[("GSM9E80", 0, 0, 72)]);
        assert_eq!(layout.refresh_rate_hz("GSM9E80"), Some(72.0));
        assert_eq!(layout.refresh_rate_hz("MSI3CD7"), None);
    }
}
