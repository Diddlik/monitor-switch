//! Reine, sichere Auswertung eines EDID-Blocks (erster Block, 128 Bytes).
//!
//! Kennung und Name kommen hierher, nicht aus Windows, damit sie auch für
//! in Windows abgeschaltete Monitore verfügbar sind.

/// Aus der EDID gelesene Kennung und — falls vorhanden — der Modellname.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdidInfo {
    /// Hersteller- und Produktkennung, z. B. `MSI3CD7`.
    pub id: String,
    /// Name aus dem Deskriptor mit Typ `0xFC`, z. B. `MPG271QX OLED`.
    pub name: Option<String>,
}

const EDID_HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
const DESCRIPTOR_OFFSETS: [usize; 4] = [54, 72, 90, 108];
const NAME_DESCRIPTOR_TYPE: u8 = 0xFC;

/// Wertet die ersten 128 Bytes einer EDID aus.
///
/// Gibt `None` zurück bei zu kurzen Daten, falschem Kopf, falscher
/// Prüfsumme oder ungültiger Herstellerkennung.
pub fn parse_edid(data: &[u8]) -> Option<EdidInfo> {
    if data.len() < 128 {
        return None;
    }
    let block = &data[..128];
    if block[..8] != EDID_HEADER {
        return None;
    }
    if block.iter().map(|b| u32::from(*b)).sum::<u32>() % 256 != 0 {
        return None;
    }

    let manufacturer = u16::from_be_bytes([block[8], block[9]]);
    let letters = [
        (manufacturer >> 10) & 0x1F,
        (manufacturer >> 5) & 0x1F,
        manufacturer & 0x1F,
    ];
    if letters.iter().any(|l| !(1..=26).contains(l)) {
        return None;
    }
    let manufacturer_code: String = letters
        .iter()
        .map(|l| char::from(b'A' + (*l as u8) - 1))
        .collect();
    let product = u16::from_le_bytes([block[10], block[11]]);
    let id = format!("{manufacturer_code}{product:04X}");

    let name = DESCRIPTOR_OFFSETS.iter().find_map(|offset| {
        let descriptor = &block[*offset..*offset + 18];
        if descriptor[3] != NAME_DESCRIPTOR_TYPE {
            return None;
        }
        let text = &descriptor[5..18];
        let end = text.iter().position(|b| *b == 0x0A).unwrap_or(text.len());
        let name = String::from_utf8_lossy(&text[..end]).trim().to_string();
        if name.is_empty() {
            None
        } else {
            Some(name)
        }
    });

    Some(EdidInfo { id, name })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Baut eine gültige 128-Byte-EDID mit korrekter Prüfsumme.
    fn make_edid(manufacturer: [u8; 2], product_le: [u8; 2], name: Option<&str>) -> Vec<u8> {
        let mut edid = vec![0u8; 128];
        edid[..8].copy_from_slice(&EDID_HEADER);
        edid[8..10].copy_from_slice(&manufacturer);
        edid[10..12].copy_from_slice(&product_le);
        if let Some(name) = name {
            let descriptor = &mut edid[54..72];
            descriptor[3] = NAME_DESCRIPTOR_TYPE;
            let mut text = [b' '; 13];
            let bytes = name.as_bytes();
            let len = bytes.len().min(13);
            text[..len].copy_from_slice(&bytes[..len]);
            if len < 13 {
                text[len] = 0x0A;
            }
            descriptor[5..18].copy_from_slice(&text);
        }
        fix_checksum(&mut edid);
        edid
    }

    fn fix_checksum(edid: &mut [u8]) {
        edid[127] = 0;
        let sum: u32 = edid[..128].iter().map(|b| u32::from(*b)).sum();
        edid[127] = ((256 - (sum % 256)) % 256) as u8;
    }

    // MSI: M=13, S=19, I=9 -> 0x3669; Produkt 0x3CD7 little-endian.
    fn msi_edid() -> Vec<u8> {
        make_edid([0x36, 0x69], [0xD7, 0x3C], Some("MPG271QX OLED"))
    }

    // GSM: G=7, S=19, M=13 -> 0x1E6D; Produkt 0x9E80 little-endian.
    fn lg_edid() -> Vec<u8> {
        make_edid([0x1E, 0x6D], [0x80, 0x9E], Some("LG ULTRAWIDE"))
    }

    #[test]
    fn parses_msi_id_and_name() {
        let info = parse_edid(&msi_edid()).expect("gültige EDID");
        assert_eq!(info.id, "MSI3CD7");
        assert_eq!(info.name.as_deref(), Some("MPG271QX OLED"));
    }

    #[test]
    fn parses_lg_id_and_name() {
        let info = parse_edid(&lg_edid()).expect("gültige EDID");
        assert_eq!(info.id, "GSM9E80");
        assert_eq!(info.name.as_deref(), Some("LG ULTRAWIDE"));
    }

    #[test]
    fn rejects_too_short_data() {
        assert_eq!(parse_edid(&[]), None);
        assert_eq!(parse_edid(&msi_edid()[..127]), None);
    }

    #[test]
    fn rejects_corrupted_checksum() {
        let mut edid = msi_edid();
        edid[20] = edid[20].wrapping_add(1);
        assert_eq!(parse_edid(&edid), None);
    }

    #[test]
    fn rejects_corrupted_header() {
        let mut edid = msi_edid();
        edid[1] = 0x00;
        fix_checksum(&mut edid);
        assert_eq!(parse_edid(&edid), None);
    }

    #[test]
    fn missing_name_yields_id_without_name() {
        let edid = make_edid([0x36, 0x69], [0xD7, 0x3C], None);
        let info = parse_edid(&edid).expect("gültige EDID ohne Namen");
        assert_eq!(info.id, "MSI3CD7");
        assert_eq!(info.name, None);
    }
}
