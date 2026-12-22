//! Bau und Prüfung von DDC/CI-Paketen (Get VCP Feature), getrennt von NVAPI.
//!
//! Werte stammen aus dem Prototyp `detach-probe.ps1`:
//! I2C-Adresse `0x6E`, Registerbyte `0x51`, Anfrage `[0x82, 0x01, Code, Prüfsumme]`,
//! Antwort mit 11 Bytes.

use std::fmt;

pub const VCP_INPUT: u8 = 0x60;
pub const VCP_BRIGHTNESS: u8 = 0x10;
pub const VCP_CONTRAST: u8 = 0x12;
pub const VCP_VOLUME: u8 = 0x62;
pub const VCP_COLOR_PRESET: u8 = 0x14;
pub const VCP_USAGE_HOURS: u8 = 0xC0;

pub const DDC_ADDRESS: u8 = 0x6E;
pub const HOST_ADDRESS: u8 = 0x50;
const REGISTER_BYTE: u8 = 0x51;
const GET_VCP_REQUEST_OPCODE: u8 = 0x82;
const GET_VCP_REQUEST_SUBCODE: u8 = 0x01;
const SET_VCP_OPCODE: u8 = 0x84;
const SET_VCP_SUBCODE: u8 = 0x03;
const GET_VCP_REPLY_OPCODE: u8 = 0x02;
const REPLY_LENGTH_BYTE: u8 = 0x88;
pub const REPLY_LENGTH: usize = 11;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VcpValue {
    pub code: u8,
    pub type_code: u8,
    pub maximum: u16,
    pub current: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DdcError {
    WrongLength { expected: usize, actual: usize },
    InvalidSourceAddress(u8),
    InvalidLengthByte(u8),
    InvalidOpcode(u8),
    WrongChecksum { expected: u8, actual: u8 },
    WrongVcpCode { expected: u8, actual: u8 },
    ResultCode(u8),
    Unsupported,
    Transport(String),
    Unavailable(String),
}

impl fmt::Display for DdcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongLength { expected, actual } => {
                write!(f, "wrong reply length: expected {expected}, got {actual}")
            }
            Self::InvalidSourceAddress(b) => write!(f, "invalid source address 0x{b:02X}"),
            Self::InvalidLengthByte(b) => write!(f, "invalid length byte 0x{b:02X}"),
            Self::InvalidOpcode(b) => write!(f, "invalid reply opcode 0x{b:02X}"),
            Self::WrongChecksum { expected, actual } => {
                write!(
                    f,
                    "wrong checksum: expected 0x{expected:02X}, got 0x{actual:02X}"
                )
            }
            Self::WrongVcpCode { expected, actual } => {
                write!(
                    f,
                    "wrong VCP code: expected 0x{expected:02X}, got 0x{actual:02X}"
                )
            }
            Self::ResultCode(c) => write!(f, "monitor returned result code {c}"),
            Self::Unsupported => write!(f, "VCP code not supported by monitor"),
            Self::Transport(m) => write!(f, "transport error: {m}"),
            Self::Unavailable(m) => write!(f, "monitor unavailable: {m}"),
        }
    }
}

impl std::error::Error for DdcError {}

/// Prüfsumme der Anfrage, wie im Prototyp: XOR über Adresse und alle Bytes vor der Prüfsumme.
fn request_checksum(code: u8) -> u8 {
    DDC_ADDRESS ^ REGISTER_BYTE ^ GET_VCP_REQUEST_OPCODE ^ GET_VCP_REQUEST_SUBCODE ^ code
}

/// Prüfsumme eines Set-VCP-Pakets: `0x6E ^ 0x51 ^ 0x84 ^ 0x03 ^ Code ^ high ^ low`.
fn set_vcp_checksum(code: u8, high: u8, low: u8) -> u8 {
    DDC_ADDRESS ^ REGISTER_BYTE ^ SET_VCP_OPCODE ^ SET_VCP_SUBCODE ^ code ^ high ^ low
}

/// Baut ein Set-VCP-Paket. Byte 0 ist das Registerbyte für den NVAPI-Aufruf,
/// die folgenden Bytes sind die zu schreibenden Daten.
pub fn build_set_vcp_request(code: u8, value: u16) -> [u8; 7] {
    let [high, low] = value.to_be_bytes();
    [
        REGISTER_BYTE,
        SET_VCP_OPCODE,
        SET_VCP_SUBCODE,
        code,
        high,
        low,
        set_vcp_checksum(code, high, low),
    ]
}

/// Antwort-Prüfsumme: XOR über die ersten 10 Bytes und die Host-Adresse `0x50`.
fn reply_checksum(first_ten: &[u8]) -> u8 {
    first_ten.iter().fold(HOST_ADDRESS, |acc, b| acc ^ b)
}

/// Baut eine Get-VCP-Anfrage. Byte 0 ist das Registerbyte für den NVAPI-Aufruf,
/// die folgenden Bytes sind die zu schreibenden Daten.
pub fn build_get_vcp_request(code: u8) -> [u8; 5] {
    [
        REGISTER_BYTE,
        GET_VCP_REQUEST_OPCODE,
        GET_VCP_REQUEST_SUBCODE,
        code,
        request_checksum(code),
    ]
}

/// Prüft eine Antwort und liest den Wert. Geprüft werden Länge (Gesamtlänge und
/// Längenbyte), Quelladresse, Prüfsumme, Opcode, Ergebniscode und VCP-Code.
pub fn parse_get_vcp_reply(reply: &[u8], expected_code: u8) -> Result<VcpValue, DdcError> {
    if reply.len() != REPLY_LENGTH {
        return Err(DdcError::WrongLength {
            expected: REPLY_LENGTH,
            actual: reply.len(),
        });
    }
    if reply[0] != DDC_ADDRESS {
        return Err(DdcError::InvalidSourceAddress(reply[0]));
    }
    if reply[1] != REPLY_LENGTH_BYTE {
        return Err(DdcError::InvalidLengthByte(reply[1]));
    }
    let expected_checksum = reply_checksum(&reply[..10]);
    if reply[10] != expected_checksum {
        return Err(DdcError::WrongChecksum {
            expected: expected_checksum,
            actual: reply[10],
        });
    }
    if reply[2] != GET_VCP_REPLY_OPCODE {
        return Err(DdcError::InvalidOpcode(reply[2]));
    }
    if reply[3] != 0 {
        return Err(if reply[3] == 1 {
            DdcError::Unsupported
        } else {
            DdcError::ResultCode(reply[3])
        });
    }
    if reply[4] != expected_code {
        return Err(DdcError::WrongVcpCode {
            expected: expected_code,
            actual: reply[4],
        });
    }
    Ok(VcpValue {
        code: reply[4],
        type_code: reply[5],
        maximum: u16::from_be_bytes([reply[6], reply[7]]),
        current: u16::from_be_bytes([reply[8], reply[9]]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Echte Antworten des MSI aus der Spezifikation.
    const MSI_INPUT_REPLY: [u8; 11] = [
        0x6E, 0x88, 0x02, 0x00, 0x60, 0x00, 0x00, 0x12, 0x00, 0x10, 0xD6,
    ];
    const MSI_BRIGHTNESS_REPLY: [u8; 11] = [
        0x6E, 0x88, 0x02, 0x00, 0x10, 0x00, 0x00, 0x64, 0x00, 0x0A, 0xCA,
    ];

    fn with_checksum(mut bytes: [u8; 11]) -> [u8; 11] {
        bytes[10] = reply_checksum(&bytes[..10]);
        bytes
    }

    #[test]
    fn builds_get_vcp_request_like_prototype() {
        // Prototyp: chk = 0x6E ^ 0x51 ^ 0x82 ^ 0x01 ^ Code.
        assert_eq!(
            build_get_vcp_request(0x60),
            [0x51, 0x82, 0x01, 0x60, 0x6E ^ 0x51 ^ 0x82 ^ 0x01 ^ 0x60]
        );
        assert_eq!(
            build_get_vcp_request(0x10),
            [0x51, 0x82, 0x01, 0x10, 0x6E ^ 0x51 ^ 0x82 ^ 0x01 ^ 0x10]
        );
    }

    #[test]
    fn builds_set_vcp_request_like_spec_example() {
        // Beispiel aus der Vorgabe: Code 0x60, Wert 0x0F, Prüfsumme 0xD7.
        assert_eq!(
            build_set_vcp_request(0x60, 0x0F),
            [0x51, 0x84, 0x03, 0x60, 0x00, 0x0F, 0xD7]
        );
        assert_eq!(
            build_set_vcp_request(VCP_BRIGHTNESS, 100),
            [
                0x51,
                0x84,
                0x03,
                0x10,
                0x00,
                100,
                0x6E ^ 0x51 ^ 0x84 ^ 0x03 ^ 0x10 ^ 100
            ]
        );
        // High-Byte geht vor Low-Byte und in die Prüfsumme ein.
        let packet = build_set_vcp_request(0x10, 0x0102);
        assert_eq!(&packet[4..6], &[0x01, 0x02]);
        assert_eq!(packet[6], 0x6E ^ 0x51 ^ 0x84 ^ 0x03 ^ 0x10 ^ 0x01 ^ 0x02);
    }

    #[test]
    fn parses_real_msi_input_reply() {
        let v = parse_get_vcp_reply(&MSI_INPUT_REPLY, VCP_INPUT).unwrap();
        assert_eq!(v.code, 0x60);
        assert_eq!(v.current, 0x10);
        assert_eq!(v.maximum, 0x12);
    }

    #[test]
    fn parses_real_msi_brightness_reply() {
        let v = parse_get_vcp_reply(&MSI_BRIGHTNESS_REPLY, VCP_BRIGHTNESS).unwrap();
        assert_eq!(v.code, 0x10);
        assert_eq!(v.current, 10);
        assert_eq!(v.maximum, 100);
    }

    #[test]
    fn rejects_wrong_length() {
        assert_eq!(
            parse_get_vcp_reply(&MSI_INPUT_REPLY[..10], VCP_INPUT),
            Err(DdcError::WrongLength {
                expected: 11,
                actual: 10
            })
        );
        let mut long = MSI_INPUT_REPLY.to_vec();
        long.push(0);
        assert!(matches!(
            parse_get_vcp_reply(&long, VCP_INPUT),
            Err(DdcError::WrongLength { .. })
        ));
    }

    #[test]
    fn rejects_wrong_length_byte() {
        let mut b = MSI_INPUT_REPLY;
        b[1] = 0x87;
        let b = with_checksum(b);
        assert_eq!(
            parse_get_vcp_reply(&b, VCP_INPUT),
            Err(DdcError::InvalidLengthByte(0x87))
        );
    }

    #[test]
    fn rejects_wrong_vcp_code() {
        // Antwort auf 0x60 darf nicht als Antwort auf 0x10 gelten.
        assert_eq!(
            parse_get_vcp_reply(&MSI_INPUT_REPLY, VCP_BRIGHTNESS),
            Err(DdcError::WrongVcpCode {
                expected: 0x10,
                actual: 0x60
            })
        );
    }

    #[test]
    fn rejects_nonzero_result_code() {
        let mut b = MSI_INPUT_REPLY;
        b[3] = 1;
        let b = with_checksum(b);
        assert_eq!(
            parse_get_vcp_reply(&b, VCP_INPUT),
            Err(DdcError::Unsupported)
        );
        let mut b = MSI_INPUT_REPLY;
        b[3] = 2;
        let b = with_checksum(b);
        assert_eq!(
            parse_get_vcp_reply(&b, VCP_INPUT),
            Err(DdcError::ResultCode(2))
        );
    }

    #[test]
    fn rejects_wrong_checksum() {
        let mut b = MSI_INPUT_REPLY;
        b[10] ^= 0xFF;
        assert!(matches!(
            parse_get_vcp_reply(&b, VCP_INPUT),
            Err(DdcError::WrongChecksum { .. })
        ));
    }

    #[test]
    fn rejects_wrong_opcode_and_source() {
        let mut b = MSI_INPUT_REPLY;
        b[2] = 0x03;
        let b = with_checksum(b);
        assert_eq!(
            parse_get_vcp_reply(&b, VCP_INPUT),
            Err(DdcError::InvalidOpcode(0x03))
        );
        let mut b = MSI_INPUT_REPLY;
        b[0] = 0x6F;
        assert_eq!(
            parse_get_vcp_reply(&b, VCP_INPUT),
            Err(DdcError::InvalidSourceAddress(0x6F))
        );
    }
}
