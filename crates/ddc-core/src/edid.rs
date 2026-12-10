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
        location: None,
        alias: None,
        ambiguous: false,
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

fn fnv1a(text: &str) -> u32 {
    text.bytes()
        .fold(0x811C_9DC5, |hash, byte| (hash ^ byte as u32).wrapping_mul(0x0100_0193))
}

/// Settles the ids of a freshly enumerated list, whose ids are so far plain
/// EDID identities and may repeat (two monitors of one model that report the
/// same serial number, or none).
///
/// * A display with a location gets an alias, `IDENTITY@LOCATION-HASH`.
/// * Displays sharing an identity take their aliases as ids. The id then
///   follows the cable: unplugging one does not hand its id to the other,
///   as numbering them in enumeration order would.
/// * If displays sharing an identity cannot be told apart by location, they
///   are numbered and marked ambiguous, to be left alone.
pub fn finalize(displays: &mut [DisplayInfo]) {
    for display in displays.iter_mut() {
        display.alias = display
            .location
            .as_ref()
            .map(|location| DisplayId(format!("{}@{:08X}", display.id, fnv1a(location))));
        display.ambiguous = false;
    }
    // Decide from the list as it was found; ids are rewritten as we go.
    let identities: Vec<DisplayId> = displays.iter().map(|d| d.id.clone()).collect();
    let aliases: Vec<Option<DisplayId>> = displays.iter().map(|d| d.alias.clone()).collect();
    for (index, identity) in identities.iter().enumerate() {
        let twins: Vec<usize> = (0..identities.len()).filter(|i| &identities[*i] == identity).collect();
        if twins.len() < 2 {
            continue;
        }
        let distinct = twins.iter().all(|i| aliases[*i].is_some())
            && twins
                .iter()
                .all(|i| twins.iter().all(|j| i == j || aliases[*i] != aliases[*j]));
        let display = &mut displays[index];
        match display.alias.take().filter(|_| distinct) {
            Some(alias) => display.id = alias,
            None => {
                let nth = twins.iter().position(|i| *i == index).unwrap_or(0) + 1;
                display.id = DisplayId(format!("{identity}#{nth}"));
                display.ambiguous = true;
            }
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

    fn at(serial: u32, location: Option<&str>) -> DisplayInfo {
        let mut info = parse(&sample("X", serial)).unwrap();
        info.location = location.map(str::to_string);
        info
    }

    fn ids(list: &[DisplayInfo]) -> Vec<&str> {
        list.iter().map(|d| d.id.0.as_str()).collect()
    }

    #[test]
    fn a_lone_display_keeps_its_identity_and_gains_an_alias() {
        let mut list = vec![at(7, Some("port-a")), at(8, None)];
        finalize(&mut list);
        assert_eq!(ids(&list), ["DEL-427A-00000007", "DEL-427A-00000008"]);
        let alias = list[0].alias.clone().unwrap();
        assert!(alias.0.starts_with("DEL-427A-00000007@"), "{alias}");
        assert!(list[0].answers_to(&alias) && list[0].answers_to(&list[0].id.clone()));
        assert_eq!(list[1].alias, None);
        assert!(!list[0].ambiguous && !list[1].ambiguous);
    }

    #[test]
    fn twins_are_told_apart_by_where_they_are_plugged_in() {
        let mut both = vec![at(0, Some("port-a")), at(0, Some("port-b")), at(7, Some("port-c"))];
        finalize(&mut both);
        assert!(both.iter().all(|d| !d.ambiguous));
        assert_ne!(both[0].id, both[1].id);
        assert_eq!(both[2].id.0, "DEL-427A-00000007");
        let (a, b) = (both[0].id.clone(), both[1].id.clone());

        // The order they are found in does not matter.
        let mut swapped = vec![at(0, Some("port-b")), at(0, Some("port-a"))];
        finalize(&mut swapped);
        assert_eq!((&swapped[0].id, &swapped[1].id), (&b, &a));

        // With one unplugged, the other is still known by its own id, and
        // does not answer to the id of the one that left.
        let mut alone = vec![at(0, Some("port-b"))];
        finalize(&mut alone);
        assert!(alone[0].answers_to(&b));
        assert!(!alone[0].answers_to(&a));
    }

    #[test]
    fn twins_that_cannot_be_told_apart_are_marked() {
        for locations in [[None, None], [Some("same"), Some("same")], [Some("port-a"), None]] {
            let mut list = vec![at(0, locations[0]), at(0, locations[1]), at(7, None)];
            finalize(&mut list);
            assert_eq!(
                ids(&list),
                ["DEL-427A-00000000#1", "DEL-427A-00000000#2", "DEL-427A-00000007"],
                "{locations:?}"
            );
            assert!(list[0].ambiguous && list[1].ambiguous && !list[2].ambiguous);
            assert!(list[0].alias.is_none() && list[1].alias.is_none());
        }
    }
}
