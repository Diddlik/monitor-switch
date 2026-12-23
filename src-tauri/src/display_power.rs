//! Meldet, ob Windows die Bildschirme ausgeschaltet hat (Standby der Monitore).

use std::ffi::c_void;

const DEVICE_NOTIFY_CALLBACK: u32 = 2;
const PBT_POWERSETTINGCHANGE: u32 = 0x8013;
const DISPLAY_OFF: u32 = 0;

#[repr(C)]
#[derive(PartialEq)]
struct Guid(u32, u16, u16, [u8; 8]);

const GUID_CONSOLE_DISPLAY_STATE: Guid = Guid(
    0x6fe6_9556,
    0x704a,
    0x47a0,
    [0x8f, 0x24, 0xc2, 0x8d, 0x93, 0x6f, 0xda, 0x47],
);

/// POWERBROADCAST_SETTING mit einem DWORD als Wert.
#[repr(C)]
struct PowerSetting {
    setting: Guid,
    length: u32,
    value: u32,
}

type Listener = Box<dyn Fn(bool) + Send + Sync>;

/// DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS
#[repr(C)]
struct Subscription {
    callback: unsafe extern "system" fn(*const c_void, u32, *const PowerSetting) -> u32,
    context: *const c_void,
}

#[link(name = "powrprof")]
extern "system" {
    fn PowerSettingRegisterNotification(
        setting: *const Guid,
        flags: u32,
        recipient: *const Subscription,
        handle: *mut *mut c_void,
    ) -> u32;
}

unsafe extern "system" fn on_change(
    context: *const c_void,
    event: u32,
    data: *const PowerSetting,
) -> u32 {
    if event == PBT_POWERSETTINGCHANGE && !data.is_null() {
        // SAFETY: Windows übergibt bei diesem Ereignis ein gültiges
        // POWERBROADCAST_SETTING. Der Wert wird erst nach Prüfung von Kennung
        // und Länge gelesen. `context` ist der nie freigegebene Listener.
        unsafe {
            if (*data).setting == GUID_CONSOLE_DISPLAY_STATE && (*data).length >= 4 {
                // Gedimmt zählt als an.
                (*context.cast::<Listener>())((*data).value == DISPLAY_OFF);
            }
        }
    }
    0
}

/// Ruft `listener` mit `true` auf, wenn die Bildschirme ausgehen, sonst mit
/// `false`. Windows meldet auch gleich den aktuellen Zustand. Gilt bis zum Ende
/// der App.
pub fn watch(listener: impl Fn(bool) + Send + Sync + 'static) -> Result<(), String> {
    let listener: Listener = Box::new(listener);
    let listener: &'static Listener = Box::leak(Box::new(listener));
    let subscription = Subscription {
        callback: on_change,
        context: std::ptr::from_ref(listener).cast(),
    };
    let mut handle = std::ptr::null_mut();
    // SAFETY: Alle Zeiger gelten während des Aufrufs, der Listener für immer.
    let status = unsafe {
        PowerSettingRegisterNotification(
            &GUID_CONSOLE_DISPLAY_STATE,
            DEVICE_NOTIFY_CALLBACK,
            &subscription,
            &mut handle,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(format!(
            "PowerSettingRegisterNotification returned {status}"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn send(setting: Guid, value: u32) -> Option<bool> {
        let (sender, receiver) = mpsc::channel();
        let listener: Listener = Box::new(move |off| sender.send(off).unwrap());
        let data = PowerSetting {
            setting,
            length: 4,
            value,
        };
        // SAFETY: Listener und Daten leben bis nach dem Aufruf.
        unsafe {
            on_change(
                std::ptr::from_ref(&listener).cast(),
                PBT_POWERSETTINGCHANGE,
                &data,
            )
        };
        receiver.try_recv().ok()
    }

    #[test]
    fn only_off_counts_as_off() {
        assert_eq!(send(GUID_CONSOLE_DISPLAY_STATE, 0), Some(true));
        assert_eq!(send(GUID_CONSOLE_DISPLAY_STATE, 1), Some(false));
        assert_eq!(send(GUID_CONSOLE_DISPLAY_STATE, 2), Some(false));
        assert_eq!(send(Guid(0, 0, 0, [0; 8]), 0), None);
    }

    /// Liest nur den Zustand, schaltet nichts. Braucht eine Windows-Sitzung.
    #[test]
    #[ignore = "needs an interactive Windows session"]
    fn windows_reports_the_current_state() {
        let (sender, receiver) = mpsc::channel();
        watch(move |off| {
            let _ = sender.send(off);
        })
        .unwrap();
        receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}
