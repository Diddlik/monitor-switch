//! Verbindet Monitorzugriff und Desktop. Oberfläche, Hotkey und API nutzen
//! dieselben Befehle.

use std::sync::Mutex;
use std::time::SystemTime;

use crate::automation::Automation;
use crate::desktop::{DesktopAccess, DesktopService};
use crate::monitor::{InputOption, MonitorAccess, MonitorError, MonitorInfo, MonitorService};
use crate::settings::{checked, MonitorSettings, Settings, SettingsStore};

pub struct Core<A: MonitorAccess, D: DesktopAccess> {
    pub monitors: MonitorService<A>,
    pub desktop: DesktopService<D>,
    pub automation: Automation,
    pub settings: SettingsStore,
    /// Zugriffe auf Monitore und Desktop laufen immer nacheinander.
    gate: Mutex<()>,
}

impl<A: MonitorAccess, D: DesktopAccess> Core<A, D> {
    pub fn new(
        monitors: MonitorService<A>,
        desktop: DesktopService<D>,
        settings: SettingsStore,
    ) -> Self {
        let automation = Automation::new(settings.get().rules());
        Self {
            monitors,
            desktop,
            automation,
            settings,
            gate: Mutex::new(()),
        }
    }

    /// Führt eine Aktion aus, während keine andere auf die Monitore zugreift.
    pub fn run<T>(&self, action: impl FnOnce(&Self) -> T) -> T {
        let _guard = self.gate.lock().unwrap_or_else(|p| p.into_inner());
        action(self)
    }

    /// Ändert die Einstellungen eines Monitors. Wirkt sofort: Fällt die Regel weg,
    /// kommt ein abgeschalteter Monitor zurück.
    pub fn update_monitor(
        &self,
        id: &str,
        monitor: MonitorSettings,
    ) -> Result<Settings, MonitorError> {
        let monitor = checked(monitor)?;
        let settings = self.settings.update(|s| {
            s.monitors.insert(id.to_string(), monitor);
        })?;
        self.automation.set_rules(settings.rules());
        if self.automation.rule_for(id).is_none() && self.desktop.is_detached(id) {
            self.desktop.activate(id)?;
        }
        Ok(settings)
    }

    /// Wechselt zwischen diesem PC und dem anderen Rechner.
    pub fn toggle_input(&self, id: &str) -> Result<InputOption, MonitorError> {
        let settings = self.settings.get();
        let inputs = settings.monitors.get(id);
        let (Some(pc), Some(other)) = (
            inputs.and_then(|m| m.pc_input),
            inputs.and_then(|m| m.other_input),
        ) else {
            return Err(MonitorError::InvalidValue(format!(
                "{id} needs an input for both computers"
            )));
        };
        let target = if self.monitors.read_input(id)? == pc {
            other
        } else {
            pc
        };
        self.set_input(id, target)
    }

    pub fn read_monitors(&self) -> Result<Vec<MonitorInfo>, MonitorError> {
        let mut monitors = self.monitors.read_monitors()?;
        let layout = self.desktop.active()?;
        let edid_ids: Vec<String> = monitors.iter().map(|m| m.edid_id.clone()).collect();
        let settings = self.settings.get();
        for monitor in &mut monitors {
            let own = settings.monitors.get(&monitor.edid_id);
            for input in &mut monitor.inputs {
                input.is_pc = Some(own.and_then(|m| m.pc_input) == Some(input.code));
            }
            for input in monitor.inputs.iter_mut().chain(&mut monitor.input) {
                if let Some(name) = own.and_then(|m| m.input_names.get(&input.code)) {
                    input.name.clone_from(name);
                }
            }
            // Zwei gleiche Modelle lassen sich in Windows nicht sicher zuordnen.
            if edid_ids.iter().filter(|id| **id == monitor.edid_id).count() == 1 {
                monitor.desktop_active = Some(layout.contains(&monitor.edid_id));
                monitor.refresh_rate_hz = layout.refresh_rate_hz(&monitor.edid_id);
            }
        }
        Ok(monitors)
    }

    /// Wechselt den Eingang und wendet danach sofort die Regel an.
    pub fn set_input(&self, monitor_id: &str, code: u8) -> Result<InputOption, MonitorError> {
        let input = self.monitors.set_input(monitor_id, code)?;
        let rule = self.automation.rule_for(monitor_id);
        if let (Some(rule), true) = (rule, self.automation.is_running()) {
            // Der Eingang ist schon gewechselt. Klappt die Regel nicht, versucht
            // es die nächste Abfrage erneut.
            self.apply_rule(monitor_id, input.code, rule.pc_input == input.code);
        }
        Ok(input)
    }

    /// Eine Abfrage der Automatik. Liefert `true`, wenn sich in Windows etwas
    /// ändern sollte und die Anzeige neu geladen werden muss.
    pub fn poll(&self, now: SystemTime) -> bool {
        if !self.automation.is_running() {
            return false;
        }
        self.automation.begin_poll(now);
        if !self.automation.displays_ready() {
            return false;
        }
        let mut changed = false;
        for rule in self.automation.rules() {
            // Antwortet der Monitor nicht, bleibt alles, wie es ist.
            let Some(input) = self.measure(&rule.monitor) else {
                continue;
            };
            // Während des Lesens in den Standby gegangen: Messung verwerfen.
            if self.automation.displays_off() {
                return changed;
            }
            let Some(active) = self.automation.measured(&rule.monitor, input) else {
                continue;
            };
            if self.automation.is_running() {
                self.apply_rule(&rule.monitor, input, active);
                changed = true;
            }
        }
        changed
    }

    /// Eingang per USB. Ohne USB über DDC/CI, aber nur nach einem Ereignis, denn
    /// das schließt das Menü des Monitors.
    fn measure(&self, monitor: &str) -> Option<u8> {
        if let Some(input) = self.monitors.read_input_usb(monitor) {
            return Some(input);
        }
        if !self.automation.take_ddc_read(monitor) {
            return None;
        }
        self.monitors.read_input(monitor).ok()
    }

    fn apply_rule(&self, monitor: &str, input: u8, active: bool) {
        let success = match self.set_desktop_active(monitor, active) {
            // Hier hilft auch kein neuer Versuch.
            Ok(()) | Err(MonitorError::LastActiveMonitor) => true,
            Err(error) => {
                eprintln!("{monitor}: {error}");
                false
            }
        };
        self.automation.applied(monitor, input, success);
    }

    pub fn set_desktop_active(&self, monitor_id: &str, active: bool) -> Result<(), MonitorError> {
        let edid_id = self.monitors.unique_edid_id(monitor_id)?;
        if active {
            self.desktop.activate(&edid_id)
        } else {
            self.desktop.deactivate(&edid_id)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::automation::POLL_INTERVAL;
    use crate::ddc::{DdcError, VcpValue};
    use crate::desktop::tests::{layout, FakeDesktop, NoWait, TempFile};
    use crate::monitor::MonitorHandle;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct Silent(Vec<&'static str>);
    impl MonitorAccess for Silent {
        fn list_monitors(&self) -> Result<Vec<MonitorHandle>, MonitorError> {
            Ok(self
                .0
                .iter()
                .map(|id| MonitorHandle::new(*id, *id))
                .collect())
        }
        fn read_vcp(&self, _: &MonitorHandle, _: u8) -> Result<VcpValue, DdcError> {
            Err(DdcError::Unsupported)
        }
        fn write_vcp(&self, _: &MonitorHandle, _: u8, _: u16) -> Result<(), DdcError> {
            Err(DdcError::Unsupported)
        }
    }

    fn core(ids: &[&'static str], file: &TempFile) -> Core<Silent, Arc<FakeDesktop>> {
        let displays: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, i as i32 * 1000, 0, 72))
            .collect();
        Core::new(
            MonitorService::new(Silent(ids.to_vec())),
            DesktopService::new(
                FakeDesktop::new(layout(&displays)),
                Arc::new(NoWait),
                file.0.clone(),
            ),
            SettingsStore::load(file.0.with_file_name("settings.json")),
        )
    }

    #[test]
    fn shows_desktop_state_and_refresh_rate() {
        let file = TempFile::new();
        let core = core(&["GSM9E80", "MSI3CD7"], &file);
        core.set_desktop_active("MSI3CD7", false).unwrap();
        let monitors = core.read_monitors().unwrap();
        assert_eq!(monitors[0].desktop_active, Some(true));
        assert_eq!(monitors[0].refresh_rate_hz, Some(72.0));
        assert_eq!(monitors[1].desktop_active, Some(false));
        assert_eq!(monitors[1].refresh_rate_hz, None);
        core.set_desktop_active("MSI3CD7", true).unwrap();
        assert_eq!(core.read_monitors().unwrap()[1].desktop_active, Some(true));
    }

    #[test]
    fn identical_models_cannot_be_detached() {
        let file = TempFile::new();
        let core = core(&["MSI3CD7", "MSI3CD7"], &file);
        let error = core.set_desktop_active("MSI3CD7-2", false).unwrap_err();
        assert_eq!(error.code(), "not_supported");
        assert_eq!(core.read_monitors().unwrap()[0].desktop_active, None);
    }

    #[test]
    fn unknown_monitor_is_not_found() {
        let file = TempFile::new();
        let error = core(&["GSM9E80", "MSI3CD7"], &file)
            .set_desktop_active("XXX", false)
            .unwrap_err();
        assert_eq!(error.code(), "not_found");
    }

    // --- Automatik ---

    const PC: u8 = 0x0F;
    const LAPTOP: u8 = 0x10;

    /// Zwei Monitore. Eingang und Helligkeit des MSI gibt der Test vor.
    /// Ohne Eingang antwortet er nicht.
    pub struct Inputs {
        input: Mutex<Option<u8>>,
        brightness: Mutex<u16>,
        /// Ist der MSI per USB erreichbar?
        usb: AtomicBool,
        usb_reads: AtomicU32,
        /// Zugriffe ohne USB, auch das Auflisten.
        accesses: AtomicU32,
    }
    impl MonitorAccess for Arc<Inputs> {
        fn list_monitors(&self) -> Result<Vec<MonitorHandle>, MonitorError> {
            self.accesses.fetch_add(1, Ordering::SeqCst);
            Ok(["GSM9E80", "MSI3CD7"]
                .map(|id| MonitorHandle::new(id, id))
                .to_vec())
        }
        fn read_vcp(&self, monitor: &MonitorHandle, code: u8) -> Result<VcpValue, DdcError> {
            self.accesses.fetch_add(1, Ordering::SeqCst);
            let input = *self.input.lock().unwrap();
            let current = match (monitor.id.as_str(), code, input) {
                ("MSI3CD7", _, None) => return Err(DdcError::Transport("silent".to_string())),
                ("MSI3CD7", 0x60, Some(input)) => u16::from(input),
                ("MSI3CD7", 0x10, _) => *self.brightness.lock().unwrap(),
                ("GSM9E80", 0x60, _) => 0x0F,
                _ => return Err(DdcError::Unsupported),
            };
            Ok(VcpValue {
                code,
                type_code: 0,
                maximum: 100,
                current,
            })
        }
        fn write_vcp(&self, _: &MonitorHandle, code: u8, value: u16) -> Result<(), DdcError> {
            match code {
                0x60 => *self.input.lock().unwrap() = Some(value as u8),
                0x10 => *self.brightness.lock().unwrap() = value,
                _ => return Err(DdcError::Unsupported),
            }
            Ok(())
        }
        fn read_input_usb(&self, edid_id: &str) -> Option<u8> {
            self.usb_reads.fetch_add(1, Ordering::SeqCst);
            if edid_id != "MSI3CD7" || !self.usb.load(Ordering::SeqCst) {
                return None;
            }
            *self.input.lock().unwrap()
        }
    }

    pub struct Bench {
        pub core: Arc<Core<Arc<Inputs>, Arc<FakeDesktop>>>,
        inputs: Arc<Inputs>,
        desk: Arc<FakeDesktop>,
        now: SystemTime,
        _file: TempFile,
    }

    impl Bench {
        pub fn new(input: u8) -> Self {
            let file = TempFile::new();
            let desk = FakeDesktop::new(layout(&[
                ("GSM9E80", 0, 0, 72),
                ("MSI3CD7", 5120, 731, 360),
            ]));
            let inputs = Arc::new(Inputs {
                input: Mutex::new(Some(input)),
                brightness: Mutex::new(10),
                usb: AtomicBool::new(true),
                usb_reads: AtomicU32::new(0),
                accesses: AtomicU32::new(0),
            });
            Self {
                core: Arc::new(Core::new(
                    MonitorService::with_clock(Arc::clone(&inputs), Arc::new(NoWait)),
                    DesktopService::new(Arc::clone(&desk), Arc::new(NoWait), file.0.clone()),
                    SettingsStore::load(file.0.with_file_name("settings.json")),
                )),
                inputs,
                desk,
                now: SystemTime::UNIX_EPOCH,
                _file: file,
            }
        }
        pub fn show(&self, input: Option<u8>) {
            *self.inputs.input.lock().unwrap() = input;
        }
        fn without_usb(input: u8) -> Self {
            let bench = Self::new(input);
            bench.inputs.usb.store(false, Ordering::SeqCst);
            bench
        }
        fn accesses(&self) -> u32 {
            self.inputs.accesses.load(Ordering::SeqCst)
        }
        fn usb_reads(&self) -> u32 {
            self.inputs.usb_reads.load(Ordering::SeqCst)
        }
        fn poll(&mut self, times: u32) {
            for _ in 0..times {
                self.now += POLL_INTERVAL;
                self.core.poll(self.now);
            }
        }
        fn msi_active(&self) -> bool {
            self.desk.current.lock().unwrap().contains("MSI3CD7")
        }
    }

    #[test]
    fn follows_a_switch_made_on_the_monitor() {
        let mut bench = Bench::new(PC);
        bench.poll(3);
        assert!(bench.msi_active());
        bench.show(Some(LAPTOP));
        bench.poll(1);
        assert!(bench.msi_active(), "one reading is not enough");
        bench.poll(1);
        assert!(!bench.msi_active());
        bench.show(Some(PC));
        bench.poll(2);
        assert!(bench.msi_active());
    }

    #[test]
    fn rule_applies_at_start() {
        let mut bench = Bench::new(LAPTOP);
        bench.poll(2);
        assert!(!bench.msi_active());
    }

    #[test]
    fn single_odd_reading_changes_nothing() {
        let mut bench = Bench::new(PC);
        bench.poll(2);
        for _ in 0..3 {
            bench.show(Some(LAPTOP));
            bench.poll(1);
            bench.show(Some(PC));
            bench.poll(1);
        }
        assert!(bench.msi_active());
    }

    #[test]
    fn silent_monitor_and_unknown_input_change_nothing() {
        let mut bench = Bench::new(PC);
        bench.poll(2);
        for input in [None, Some(0x00), Some(0x7F)] {
            bench.show(input);
            bench.poll(4);
            assert!(bench.msi_active());
        }
        bench.show(Some(LAPTOP));
        bench.poll(2);
        bench.show(None);
        bench.poll(4);
        assert!(!bench.msi_active());
    }

    #[test]
    fn switching_in_the_app_works_at_once() {
        let bench = Bench::new(PC);
        bench.core.set_input("MSI3CD7", LAPTOP).unwrap();
        assert!(!bench.msi_active());
        bench.core.set_input("MSI3CD7", PC).unwrap();
        assert!(bench.msi_active());
    }

    #[test]
    fn manually_activated_monitor_stays_on_until_the_next_event() {
        let mut bench = Bench::new(LAPTOP);
        bench.poll(2);
        bench.core.set_desktop_active("MSI3CD7", true).unwrap();
        bench.poll(10);
        assert!(bench.msi_active());
        // Nächstes Ereignis: Der PC wacht auf.
        bench.now += Duration::from_secs(3600);
        bench.poll(2);
        assert!(!bench.msi_active());
    }

    #[test]
    fn pausing_works_at_once_and_resuming_applies_the_rule() {
        let mut bench = Bench::new(PC);
        bench.poll(2);
        bench.core.automation.set_paused(true);
        bench.show(Some(LAPTOP));
        bench.poll(5);
        assert!(bench.msi_active());
        bench.core.set_input("MSI3CD7", LAPTOP).unwrap();
        assert!(bench.msi_active());
        bench.core.automation.set_paused(false);
        bench.poll(2);
        assert!(!bench.msi_active());
    }

    #[test]
    fn monitors_are_left_alone_while_the_displays_are_off() {
        let mut bench = Bench::new(PC);
        bench.poll(2);
        bench.show(Some(LAPTOP));
        bench.poll(1);
        bench.core.automation.set_displays_off(true);
        let before = (bench.accesses(), bench.usb_reads());
        bench.poll(100);
        bench.core.automation.set_displays_off(false);
        bench.poll(3);
        let after = (bench.accesses(), bench.usb_reads());
        assert_eq!(after, before, "no access while off and settling");
        bench.poll(1);
        assert!(bench.msi_active(), "the old reading does not count");
        bench.poll(1);
        assert!(!bench.msi_active());
    }

    #[test]
    fn polling_over_usb_never_uses_ddc() {
        let mut bench = Bench::new(PC);
        bench.poll(2);
        let before = bench.accesses();
        bench.poll(100);
        // Fällt USB aus, bleibt der Monitor in Ruhe.
        bench.show(None);
        bench.poll(100);
        assert_eq!(bench.accesses(), before);
    }

    #[test]
    fn without_usb_the_monitor_is_only_asked_after_an_event() {
        let mut bench = Bench::without_usb(PC);
        bench.poll(3);
        let before = bench.accesses();
        bench.show(Some(LAPTOP));
        bench.poll(100);
        assert_eq!(bench.accesses(), before, "no access without an event");
        assert!(bench.msi_active());
        // Fenster geöffnet
        bench.core.automation.check_now();
        bench.poll(2);
        assert!(!bench.msi_active());
        let before = bench.accesses();
        bench.poll(100);
        assert_eq!(bench.accesses(), before);
        // Fortgesetzt
        bench.show(Some(PC));
        bench.core.automation.set_paused(false);
        bench.poll(2);
        assert!(bench.msi_active());
        // Aufgewacht
        bench.show(Some(LAPTOP));
        bench.now += Duration::from_secs(3600);
        bench.poll(2);
        assert!(!bench.msi_active());
        // Bildschirme waren aus
        bench.show(Some(PC));
        bench.core.automation.set_displays_off(true);
        bench.poll(100);
        bench.core.automation.set_displays_off(false);
        bench.poll(5);
        assert!(bench.msi_active());
    }

    #[test]
    fn silent_monitor_without_usb_is_not_asked_forever() {
        let mut bench = Bench::without_usb(PC);
        bench.show(None);
        bench.poll(20);
        let before = bench.accesses();
        bench.poll(100);
        assert_eq!(bench.accesses(), before);
    }

    #[test]
    fn opening_the_window_keeps_a_manual_choice() {
        let mut bench = Bench::without_usb(LAPTOP);
        bench.poll(2);
        bench.core.set_desktop_active("MSI3CD7", true).unwrap();
        bench.core.automation.check_now();
        bench.poll(10);
        assert!(bench.msi_active());
    }

    #[test]
    fn failed_rule_after_a_switch_in_the_app_is_retried_without_usb() {
        let mut bench = Bench::without_usb(PC);
        bench.poll(3);
        *bench.desk.fail_apply.lock().unwrap() = true;
        bench.core.set_input("MSI3CD7", LAPTOP).unwrap();
        *bench.desk.fail_apply.lock().unwrap() = false;
        assert!(bench.msi_active());
        bench.poll(1);
        assert!(!bench.msi_active());
    }

    #[test]
    fn display_standby_keeps_a_manual_choice() {
        let mut bench = Bench::new(LAPTOP);
        bench.poll(2);
        bench.core.set_desktop_active("MSI3CD7", true).unwrap();
        bench.core.automation.set_displays_off(true);
        bench.poll(100);
        bench.core.automation.set_displays_off(false);
        bench.poll(10);
        assert!(bench.msi_active());
    }

    #[test]
    fn nothing_is_turned_off_while_quitting() {
        let mut bench = Bench::new(LAPTOP);
        bench.poll(2);
        bench.core.automation.stop();
        bench.core.desktop.restore().unwrap();
        bench.poll(5);
        assert!(bench.msi_active());
    }

    #[test]
    fn failed_change_is_retried_only_a_few_times() {
        let mut bench = Bench::new(LAPTOP);
        *bench.desk.fail_apply.lock().unwrap() = true;
        bench.poll(3);
        *bench.desk.fail_apply.lock().unwrap() = false;
        bench.poll(1);
        assert!(!bench.msi_active(), "third attempt succeeds");

        let mut bench = Bench::new(LAPTOP);
        *bench.desk.fail_apply.lock().unwrap() = true;
        bench.poll(10);
        *bench.desk.fail_apply.lock().unwrap() = false;
        bench.poll(5);
        assert!(bench.msi_active(), "gives up after three attempts");
    }

    fn msi_settings(change: impl FnOnce(&mut MonitorSettings)) -> MonitorSettings {
        let mut settings = Settings::default().monitors["MSI3CD7"].clone();
        change(&mut settings);
        settings
    }

    #[test]
    fn turning_the_rule_off_brings_the_monitor_back() {
        let mut bench = Bench::new(LAPTOP);
        bench.poll(2);
        assert!(!bench.msi_active());
        let off = msi_settings(|m| m.rule = false);
        bench.core.update_monitor("MSI3CD7", off).unwrap();
        assert!(bench.msi_active());
        bench.poll(5);
        assert!(bench.msi_active());
        let on = msi_settings(|_| {});
        bench.core.update_monitor("MSI3CD7", on).unwrap();
        bench.poll(2);
        assert!(!bench.msi_active());
    }

    #[test]
    fn changed_pc_input_applies_without_restart() {
        let mut bench = Bench::new(LAPTOP);
        bench.poll(2);
        let swapped = msi_settings(|m| {
            m.pc_input = Some(LAPTOP);
            m.other_input = Some(PC);
        });
        bench.core.update_monitor("MSI3CD7", swapped).unwrap();
        bench.poll(2);
        assert!(bench.msi_active());
    }

    #[test]
    fn own_input_names_and_pc_input_are_shown() {
        let bench = Bench::new(LAPTOP);
        let named = msi_settings(|m| {
            m.input_names.insert(LAPTOP, "Laptop".to_string());
        });
        bench.core.update_monitor("MSI3CD7", named).unwrap();
        let msi = bench.core.read_monitors().unwrap().remove(1);
        assert_eq!(msi.input.unwrap().name, "Laptop");
        assert_eq!(msi.inputs[1].name, "Laptop");
        assert_eq!(msi.inputs[0].is_pc, Some(true));
        assert_eq!(msi.inputs[1].is_pc, Some(false));
    }

    #[test]
    fn hotkey_switches_back_and_forth_even_while_detached() {
        let bench = Bench::new(PC);
        assert_eq!(bench.core.toggle_input("MSI3CD7").unwrap().code, LAPTOP);
        assert!(!bench.msi_active());
        assert_eq!(bench.core.toggle_input("MSI3CD7").unwrap().code, PC);
        assert!(bench.msi_active());
        let error = bench.core.toggle_input("GSM9E80").unwrap_err();
        assert_eq!(error.code(), "invalid_value");
    }
}
