//! DDC/CI message framing, for backends that speak raw I2C.
//!
//! Addresses are the 8-bit forms used in checksums: the display is 0x6E, the
//! host is 0x51, and replies are checksummed as if sent to 0x50.

use crate::{Error, VcpValue};

const DISPLAY_ADDR: u8 = 0x6E;
const HOST_ADDR: u8 = 0x51;
const REPLY_CHECKSUM_SEED: u8 = 0x50;

/// Length of a Get VCP Feature reply, checksum included.
pub const VCP_REPLY_LEN: usize = 11;
/// A capabilities reply carries at most 32 bytes of text per fragment.
pub const CAPS_REPLY_LEN: usize = 38;

fn xor(seed: u8, bytes: &[u8]) -> u8 {
    bytes.iter().fold(seed, |acc, b| acc ^ b)
}

fn finish<const N: usize>(mut packet: [u8; N]) -> [u8; N] {
    packet[N - 1] = xor(DISPLAY_ADDR ^ HOST_ADDR, &packet[..N - 1]);
    packet
}

/// Payload written after the host address byte for Get VCP Feature.
pub fn get_vcp_request(code: u8) -> [u8; 4] {
    finish([0x82, 0x01, code, 0])
}

pub fn set_vcp_request(code: u8, value: u16) -> [u8; 6] {
    finish([0x84, 0x03, code, (value >> 8) as u8, value as u8, 0])
}

pub fn capabilities_request(offset: u16) -> [u8; 5] {
    finish([0x83, 0xF3, (offset >> 8) as u8, offset as u8, 0])
}

pub fn parse_vcp_reply(reply: &[u8], code: u8) -> Result<VcpValue, Error> {
    if reply.len() < VCP_REPLY_LEN {
        return Err(Error::InvalidReply("short VCP reply"));
    }
    // Some displays put the host address where the length byte belongs, while
    // still computing the checksum over the real length byte.
    let length_ok = reply[1] == 0x88 || reply[1] == HOST_ADDR;
    if reply[0] != DISPLAY_ADDR || !length_ok || reply[2] != 0x02 {
        return Err(Error::InvalidReply("not a VCP reply"));
    }
    let checksum = xor(REPLY_CHECKSUM_SEED ^ DISPLAY_ADDR ^ 0x88, &reply[2..10]);
    if checksum != reply[10] {
        return Err(Error::InvalidReply("VCP reply checksum mismatch"));
    }
    if reply[4] != code {
        return Err(Error::InvalidReply("VCP reply is for another code"));
    }
    match reply[3] {
        0x00 => Ok(VcpValue {
            maximum: u16::from_be_bytes([reply[6], reply[7]]),
            current: u16::from_be_bytes([reply[8], reply[9]]),
        }),
        0x01 => Err(Error::UnsupportedVcp(code)),
        _ => Err(Error::InvalidReply("unknown VCP result code")),
    }
}

/// Returns the text carried by one capabilities reply fragment. An empty
/// slice means the string is complete.
pub fn parse_capabilities_reply(reply: &[u8], offset: u16) -> Result<&[u8], Error> {
    if reply.len() < 6 || reply[0] != DISPLAY_ADDR || reply[1] & 0x80 == 0 {
        return Err(Error::InvalidReply("not a capabilities reply"));
    }
    let len = (reply[1] & 0x7F) as usize;
    if !(3..=35).contains(&len) || reply.len() < len + 3 {
        return Err(Error::InvalidReply("bad capabilities reply length"));
    }
    if reply[2] != 0xE3 {
        return Err(Error::InvalidReply("not a capabilities reply"));
    }
    if xor(REPLY_CHECKSUM_SEED, &reply[..len + 2]) != reply[len + 2] {
        return Err(Error::InvalidReply("capabilities reply checksum mismatch"));
    }
    if u16::from_be_bytes([reply[3], reply[4]]) != offset {
        return Err(Error::InvalidReply("capabilities reply is for another offset"));
    }
    Ok(&reply[5..len + 2])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vcp_reply(result: u8, code: u8, max: u16, cur: u16) -> [u8; 11] {
        let mut r = [
            0x6E,
            0x88,
            0x02,
            result,
            code,
            0x00,
            (max >> 8) as u8,
            max as u8,
            (cur >> 8) as u8,
            cur as u8,
            0,
        ];
        r[10] = r[..10].iter().fold(0x50, |a, b| a ^ b);
        r
    }

    fn caps_reply(offset: u16, text: &[u8]) -> Vec<u8> {
        let mut r = vec![
            0x6E,
            0x80 | (text.len() as u8 + 3),
            0xE3,
            (offset >> 8) as u8,
            offset as u8,
        ];
        r.extend_from_slice(text);
        r.push(r.iter().fold(0x50, |a, b| a ^ b));
        r
    }

    #[test]
    fn request_checksums() {
        assert_eq!(get_vcp_request(0x60), [0x82, 0x01, 0x60, 0xDC]);
        assert_eq!(set_vcp_request(0x60, 15), [0x84, 0x03, 0x60, 0x00, 0x0F, 0xD7]);
        assert_eq!(capabilities_request(0x0020), [0x83, 0xF3, 0x00, 0x20, 0x6F]);
    }

    #[test]
    fn parses_vcp_reply() {
        let v = parse_vcp_reply(&vcp_reply(0, 0x60, 0x1200, 0x1111), 0x60).unwrap();
        assert_eq!(
            v,
            VcpValue {
                current: 0x1111,
                maximum: 0x1200
            }
        );
    }

    #[test]
    fn accepts_host_address_in_place_of_length() {
        let mut r = vcp_reply(0, 0x60, 0, 17);
        r[1] = 0x51;
        assert_eq!(parse_vcp_reply(&r, 0x60).unwrap().current, 17);
    }

    #[test]
    fn rejects_bad_vcp_replies() {
        let good = vcp_reply(0, 0x60, 0, 17);
        let mut bad_sum = good;
        bad_sum[9] ^= 1;
        assert!(matches!(parse_vcp_reply(&bad_sum, 0x60), Err(Error::InvalidReply(_))));
        assert!(matches!(parse_vcp_reply(&good, 0x10), Err(Error::InvalidReply(_))));
        assert!(matches!(parse_vcp_reply(&[0u8; 12], 0x60), Err(Error::InvalidReply(_))));
        assert!(matches!(parse_vcp_reply(&good[..8], 0x60), Err(Error::InvalidReply(_))));
        // A DDC null message: the display had nothing to say yet.
        let mut null = [0u8; 12];
        null[..3].copy_from_slice(&[0x6E, 0x80, 0xBE]);
        assert!(matches!(parse_vcp_reply(&null, 0x60), Err(Error::InvalidReply(_))));
    }

    #[test]
    fn unsupported_vcp_is_not_retryable() {
        let err = parse_vcp_reply(&vcp_reply(1, 0xF4, 0, 0), 0xF4).unwrap_err();
        assert_eq!(err, Error::UnsupportedVcp(0xF4));
        assert!(!err.is_retryable());
    }

    #[test]
    fn parses_capabilities_fragments() {
        let mut padded = caps_reply(32, b"vcp(60(0F 11))");
        padded.resize(CAPS_REPLY_LEN, 0);
        assert_eq!(parse_capabilities_reply(&padded, 32).unwrap(), b"vcp(60(0F 11))");
        assert_eq!(parse_capabilities_reply(&caps_reply(64, b""), 64).unwrap(), b"");
        let full = [b'x'; 32];
        assert_eq!(parse_capabilities_reply(&caps_reply(0, &full), 0).unwrap(), &full);
    }

    #[test]
    fn rejects_bad_capabilities_fragments() {
        let good = caps_reply(32, b"abc");
        assert!(parse_capabilities_reply(&good, 0).is_err());
        let mut bad_sum = good.clone();
        bad_sum[6] ^= 1;
        assert!(parse_capabilities_reply(&bad_sum, 32).is_err());
        assert!(parse_capabilities_reply(&good[..7], 32).is_err());
        assert!(parse_capabilities_reply(&[0u8; 38], 0).is_err());
    }
}
