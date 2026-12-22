//! Mitgelieferte Modellprofile und Standardnamen für Eingänge.

pub struct ModelProfile {
    pub edid_id: &'static str,
    pub display_name: &'static str,
    pub inputs: &'static [(u8, &'static str)],
}

const PROFILES: &[ModelProfile] = &[
    ModelProfile {
        edid_id: "MSI3CD7",
        display_name: "MPG271QX OLED",
        // Der MSI meldet USB-C mit 0x10 (im Standard DisplayPort 2), das Profil gewinnt.
        inputs: &[
            (0x0F, "DisplayPort"),
            (0x10, "USB-C"),
            (0x11, "HDMI 1"),
            (0x12, "HDMI 2"),
        ],
    },
    ModelProfile {
        edid_id: "GSM9E80",
        display_name: "UltraWide WK95U",
        inputs: &[
            (0x0F, "DisplayPort"),
            (0x10, "DisplayPort 2"),
            (0x11, "HDMI 1"),
            (0x12, "HDMI 2"),
        ],
    },
];

pub fn profile_for(edid_id: &str) -> Option<&'static ModelProfile> {
    PROFILES.iter().find(|p| p.edid_id == edid_id)
}

/// Eingangsnamen nach MCCS-Standard, wenn kein Modellprofil greift.
fn standard_input_name(code: u8) -> Option<&'static str> {
    Some(match code {
        0x01 => "VGA 1",
        0x02 => "VGA 2",
        0x03 => "DVI 1",
        0x04 => "DVI 2",
        0x05 => "Composite 1",
        0x06 => "Composite 2",
        0x07 => "S-Video 1",
        0x08 => "S-Video 2",
        0x09 => "Tuner 1",
        0x0A => "Tuner 2",
        0x0B => "Tuner 3",
        0x0C => "Component 1",
        0x0D => "Component 2",
        0x0E => "Component 3",
        0x0F => "DisplayPort",
        0x10 => "DisplayPort 2",
        0x11 => "HDMI 1",
        0x12 => "HDMI 2",
        _ => return None,
    })
}

pub fn input_name(edid_id: &str, code: u8) -> String {
    if let Some(profile) = profile_for(edid_id) {
        if let Some((_, name)) = profile.inputs.iter().find(|(c, _)| *c == code) {
            return (*name).to_string();
        }
    }
    standard_input_name(code)
        .map(str::to_string)
        .unwrap_or_else(|| format!("0x{code:02X}"))
}

/// Bekannte Farbmodi. `0xFF` und unbekannte Werte sind kein Name und
/// werden von der Oberfläche ausgeblendet (`None`).
pub fn color_preset_name(current: u16) -> Option<String> {
    Some(match current {
        0x01 => "sRGB".to_string(),
        0x02 => "Native".to_string(),
        0x03 => "4000 K".to_string(),
        0x04 => "5000 K".to_string(),
        0x05 => "6500 K".to_string(),
        0x06 => "7500 K".to_string(),
        0x07 => "8200 K".to_string(),
        0x08 => "9300 K".to_string(),
        0x09 => "10000 K".to_string(),
        0x0A => "11500 K".to_string(),
        0x0B => "User 1".to_string(),
        0x0C => "User 2".to_string(),
        0x0D => "User 3".to_string(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msi_usb_c_wins_over_standard() {
        assert_eq!(input_name("MSI3CD7", 0x10), "USB-C");
        assert_eq!(input_name("MSI3CD7", 0x0F), "DisplayPort");
    }

    #[test]
    fn lg_and_msi_profiles_have_all_inputs() {
        let lg = profile_for("GSM9E80").unwrap();
        let codes: Vec<u8> = lg.inputs.iter().map(|(c, _)| *c).collect();
        assert_eq!(codes, vec![0x0F, 0x10, 0x11, 0x12]);
        assert_eq!(input_name("GSM9E80", 0x10), "DisplayPort 2");
        assert_eq!(input_name("GSM9E80", 0x11), "HDMI 1");
        assert_eq!(input_name("GSM9E80", 0x12), "HDMI 2");
        assert_eq!(input_name("MSI3CD7", 0x11), "HDMI 1");
        assert_eq!(input_name("MSI3CD7", 0x12), "HDMI 2");
    }

    #[test]
    fn color_preset_ff_and_unknown_are_hidden() {
        assert_eq!(color_preset_name(0x06).as_deref(), Some("7500 K"));
        assert_eq!(color_preset_name(0xFF), None);
        assert_eq!(color_preset_name(0x0E), None);
        assert_eq!(color_preset_name(0x00), None);
    }

    #[test]
    fn standard_names_for_unknown_monitor() {
        assert_eq!(input_name("UNKNOWN", 0x10), "DisplayPort 2");
        assert_eq!(input_name("UNKNOWN", 0x11), "HDMI 1");
        assert_eq!(input_name("UNKNOWN", 0x7F), "0x7F");
    }
}
