//! Just enough EDID parsing to name a display and give it a stable id.

use crate::{DisplayId, DisplayInfo};

pub const EDID_BLOCK_LEN: usize = 128;

/// Parses an EDID base block. Returns `None` if the header or checksum is wrong.
pub fn parse(edid: &[u8]) -> Option<DisplayInfo> {
    const HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
    let edid = edid.get(..EDID_BLOCK_LEN)?;
    if edid[..8] != HEADER || edid.iter().fold(0u8, |a, b| a.wrapping_add(*b)) != 0 {
        return None;
    }

    // Manufacturer id: three 5-bit letters packed big-endian, 1 = 'A'.
    let packed = u16::from_be_bytes([edid[8], edid[9]]);
    let letter = |shift: u16| {
        let v = ((packed >> shift) & 0x1F) as u8;
        if (1..=26).contains(&v) {
            (b'A' + v - 1) as char
        } else {
            '?'
        }
    };
    let manufacturer: String = [letter(10), letter(5), letter(0)].iter().collect();
    let product_code = u16::from_le_bytes([edid[10], edid[11]]);
    let serial_number = u32::from_le_bytes([edid[12], edid[13], edid[14], edid[15]]);

    let name = descriptor_text(edid, 0xFC).unwrap_or_else(|| format!("{manufacturer} {product_code:04X}"));
    Some(DisplayInfo {
        id: DisplayId(format!("{manufacturer}-{product_code:04X}-{serial_number:08X}")),
        name,
        manufacturer,
        product_code,
        serial_number,
    })
}

/// Text of the 18-byte display descriptor with the given tag (0xFC = product name).
fn descriptor_text(edid: &[u8], tag: u8) -> Option<String> {
    edid[54..126]
        .as_chunks::<18>()
        .0
        .iter()
        .find(|d| d[..3] == [0, 0, 0] && d[3] == tag)
        .and_then(|d| {
            let text: String = d[5..].iter().take_while(|b| **b != 0x0A).map(|b| *b as char).collect();
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_string())
        })
}

/// Makes ids unique when two displays report the same EDID identity (identical
/// models with no serial number) by numbering the repeats.
pub fn disambiguate(displays: &mut [DisplayInfo]) {
    for i in 1..displays.len() {
        let base = displays[i].id.clone();
        let earlier = displays[..i]
            .iter()
            .filter(|d| d.id == base || d.id.0.starts_with(&format!("{base}#")))
            .count();
        if earlier > 0 {
            displays[i].id = DisplayId(format!("{base}#{}", earlier + 1));
        }
    }
}

#[cfg(test)]
pub(crate) fn sample(product_name: &str, serial: u32) -> [u8; EDID_BLOCK_LEN] {
    let mut e = [0u8; EDID_BLOCK_LEN];
    e[..8].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
    e[8..10].copy_from_slice(&[0x10, 0xAC]); // "DEL"
    e[10..12].copy_from_slice(&0x427Au16.to_le_bytes());
    e[12..16].copy_from_slice(&serial.to_le_bytes());
    if !product_name.is_empty() {
        let d = &mut e[72..90];
        d[3] = 0xFC;
        d[5..].fill(b' ');
        d[5..5 + product_name.len()].copy_from_slice(product_name.as_bytes());
        if product_name.len() < 13 {
            d[5 + product_name.len()] = 0x0A;
        }
    }
    e[127] = 0u8.wrapping_sub(e[..127].iter().fold(0u8, |a, b| a.wrapping_add(*b)));
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_identity_and_name() {
        let info = parse(&sample("DELL U3223QE", 0x0012ABCD)).unwrap();
        assert_eq!(info.id.0, "DEL-427A-0012ABCD");
        assert_eq!(info.name, "DELL U3223QE");
        assert_eq!(info.manufacturer, "DEL");
        assert_eq!(info.product_code, 0x427A);
        assert_eq!(info.serial_number, 0x0012ABCD);
    }

    #[test]
    fn falls_back_to_ids_without_a_name_descriptor() {
        assert_eq!(parse(&sample("", 1)).unwrap().name, "DEL 427A");
    }

    #[test]
    fn rejects_corrupt_blocks() {
        let mut e = sample("X", 1);
        e[20] ^= 0xFF;
        assert!(parse(&e).is_none());
        assert!(parse(&[0u8; 128]).is_none());
        assert!(parse(&sample("X", 1)[..100]).is_none());
    }

    #[test]
    fn numbers_identical_displays() {
        let one = parse(&sample("X", 0)).unwrap();
        let other = parse(&sample("X", 7)).unwrap();
        let mut list = vec![one.clone(), other, one.clone(), one];
        disambiguate(&mut list);
        let ids: Vec<&str> = list.iter().map(|d| d.id.0.as_str()).collect();
        assert_eq!(
            ids,
            [
                "DEL-427A-00000000",
                "DEL-427A-00000007",
                "DEL-427A-00000000#2",
                "DEL-427A-00000000#3"
            ]
        );
    }
}
