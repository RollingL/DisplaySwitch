//! Parser for the MCCS capabilities string, e.g.
//! `(prot(monitor)type(lcd)model(X)vcp(10 12 60(0F 11 1B) D6(01 04))mccs_ver(2.1))`.

use std::collections::BTreeMap;

use crate::Error;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Capabilities {
    pub model: Option<String>,
    pub mccs_version: Option<String>,
    /// Supported VCP codes. The list is the values the display advertises for
    /// that code, empty when it advertises none (continuous controls).
    pub vcp: BTreeMap<u8, Vec<u8>>,
}

impl Capabilities {
    pub fn parse(text: &str) -> Result<Self, Error> {
        let mut caps = Capabilities::default();
        let mut found_vcp = false;
        let mut rest = text.trim_matches(|c: char| c.is_whitespace() || c == '\0');
        // The whole string is normally wrapped in one pair of parentheses.
        if let Some(inner) = rest.strip_prefix('(') {
            rest = inner;
        }
        while let Some(open) = rest.find('(') {
            // Normally just the group's name. Some displays leave the
            // parentheses off a value, as in `model  SW272U cmds(...)`: then
            // the name is the last word and the words before it are a pair.
            let mut words: Vec<&str> = rest[..open].split(|c: char| c.is_whitespace() || c == ')').collect();
            words.retain(|word| !word.is_empty());
            let name = words.pop().unwrap_or_default();
            for pair in words.windows(2) {
                if pair[0].eq_ignore_ascii_case("model") {
                    caps.model = Some(pair[1].to_string());
                }
            }
            let (body, after) = split_group(&rest[open + 1..]);
            match name.to_ascii_lowercase().as_str() {
                "model" => caps.model = Some(body.trim().to_string()),
                "mccs_ver" => caps.mccs_version = Some(body.trim().to_string()),
                "vcp" => {
                    found_vcp = true;
                    parse_vcp(body, &mut caps.vcp);
                }
                _ => {}
            }
            rest = after;
        }
        if found_vcp {
            Ok(caps)
        } else {
            Err(Error::InvalidReply("capabilities string has no vcp section"))
        }
    }

    /// Values the display advertises for `code`; `None` if the code is not listed.
    pub fn values(&self, code: u8) -> Option<&[u8]> {
        self.vcp.get(&code).map(Vec::as_slice)
    }
}

/// Splits `s`, which starts just after an opening parenthesis, into the group
/// body and what follows the matching close. A truncated string yields what is there.
fn split_group(s: &str) -> (&str, &str) {
    let mut depth = 1usize;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return (&s[..i], &s[i + 1..]);
                }
            }
            _ => {}
        }
    }
    (s, "")
}

fn parse_vcp(body: &str, out: &mut BTreeMap<u8, Vec<u8>>) {
    let mut rest = body;
    let mut last_code = None;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        if let Some(inner) = rest.strip_prefix('(') {
            let (values, after) = split_group(inner);
            if let Some(code) = last_code.take() {
                let list: &mut Vec<u8> = out.entry(code).or_default();
                for v in values.split_whitespace().filter_map(|t| u8::from_str_radix(t, 16).ok()) {
                    if !list.contains(&v) {
                        list.push(v);
                    }
                }
            }
            rest = after;
            continue;
        }
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '(' || c == ')')
            .unwrap_or(rest.len());
        let (token, after) = rest.split_at(end.max(1));
        last_code = u8::from_str_radix(token, 16).ok();
        if let Some(code) = last_code {
            out.entry(code).or_default();
        }
        rest = after;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DELL: &str = "(prot(monitor)type(lcd)model(U3223QE)cmds(01 02 03 07 0C E3 F3)\
        vcp(02 04 05 08 10 12 14(01 04 05 06 08 09 0B 0C) 16 18 1A 52 60(1B 0F 11) AA(01 02 04) \
        AC AE B2 B6 C6 C8 C9 D6(01 04 05) DC(00 03 05) DF E0 E1 E2(00 1D 02 04 0C 0D 0F 10 11 13 0B 1B 14) \
        F0(0C 0F 10 11 31) F1 F2 FD)mswhql(1)asset_eep(40)mccs_ver(2.1))";

    #[test]
    fn parses_a_typical_string() {
        let caps = Capabilities::parse(DELL).unwrap();
        assert_eq!(caps.model.as_deref(), Some("U3223QE"));
        assert_eq!(caps.mccs_version.as_deref(), Some("2.1"));
        assert_eq!(caps.values(0x60), Some(&[0x1B, 0x0F, 0x11][..]));
        assert_eq!(caps.values(0x10), Some(&[][..]));
        assert_eq!(caps.values(0xD6), Some(&[0x01, 0x04, 0x05][..]));
        assert_eq!(caps.values(0x61), None);
        // cmds() codes must not leak into the vcp map.
        assert_eq!(caps.values(0xE3), None);
    }

    #[test]
    fn tolerates_spacing_and_case_variants() {
        let caps = Capabilities::parse("prot(monitor) VCP( 10 60 ( 0f 11 )12 )").unwrap();
        assert_eq!(caps.values(0x60), Some(&[0x0F, 0x11][..]));
        assert_eq!(caps.values(0x10), Some(&[][..]));
        assert_eq!(caps.values(0x12), Some(&[][..]));
    }

    #[test]
    fn tolerates_truncation_and_junk() {
        let caps = Capabilities::parse("(prot(monitor)vcp(10 zz 60(0F 11 xx").unwrap();
        assert_eq!(caps.values(0x60), Some(&[0x0F, 0x11][..]));
        assert_eq!(caps.vcp.len(), 2);
    }

    #[test]
    fn merges_repeated_codes_without_duplicates() {
        let caps = Capabilities::parse("(vcp(60(0F 11) 60(11 12)))").unwrap();
        assert_eq!(caps.values(0x60), Some(&[0x0F, 0x11, 0x12][..]));
    }

    // Strings read from real displays over Windows' Monitor Configuration API.
    const HP: &str = "(prot(monitor)type(LCD)model(MG240YK)cmds(01 02 03 07 0C E3 F3)vcp(02 04 05 06 08 0B 0C 10 12 \
        14(05 06 08 0B) 16 18 1A 52 60(01 0F 11) 87 8A DC(00 05 03 09) 62 8D AC AE B2 B6 C6 C8 CA \
        CC(02 0A 05 03 08 14 04) D6(01 04 05) DF FD FF)mswhql(1)asset_eep(40)mccs_ver(2.2))";
    const BENQ: &str = "(prot(monitor) type(LCD)model      SW272U cmds(01 02 03 07 0C F3) vcp(02 04 05 08 0B 0C 10 12 \
        14(04 05 08 0B) 16 18 1A 60( 11 12 0F 10) 52 6C 6E 70 62 8D 59 5A 5B 5C 5D 5E 9B 9C 9D 9E 9F A0 \
        87(00 0A 14 1E 28 32 3C 46 50 5A 64) A8 AC AE B2 B6 C0 C6 C8 C9 CA(01 02) \
        CC(01 02 03 04 05 06 07 09 0A 0B 0D 0E 0F 12 14 1A 1E 1F) D6(01 05) DC(0A 0B 0C 0D) DF FC) \
        mccs_ver(2.0)asset_eep(32)mpu(01)mswhql(1))";
    const DELL_DP: &str = "(prot(monitor)type(LCD)model(U3223QE)cmds(01 02 03 07 0C E3 F3)vcp(02 04 05 08 10 12 \
        14(01 04 05 06 08 09 0B 0C) 16 18 1A 52 60(1B 0F 11 ) AA(01 02 04 ) AC AE B2 B6 C6 C8 C9 CA \
        CC(02 0A 03 04 08 09 0D 06 ) D6(01 04 05) DC(00 03 05 ) DF E0 E1 \
        E2(00 02 04 0C 0D 0F 10 11 13 0B 1A 1B 14 27 23 24 3A ) E5 E7(02 03) E8 E9(00 01 02 21 22 24 ) EA \
        F0(09 0A 31 32 34 36 ) EF F1 F2 FD)mswhql(1)asset_eep(40)mccs_ver(2.1))";

    #[test]
    fn parses_strings_from_real_displays() {
        let hp = Capabilities::parse(HP).unwrap();
        assert_eq!(hp.model.as_deref(), Some("MG240YK"));
        assert_eq!(hp.values(0x60), Some(&[0x01, 0x0F, 0x11][..]));
        assert_eq!(hp.vcp.len(), 32);

        let benq = Capabilities::parse(BENQ).unwrap();
        assert_eq!(benq.model.as_deref(), Some("SW272U"));
        assert_eq!(benq.mccs_version.as_deref(), Some("2.0"));
        assert_eq!(benq.values(0x60), Some(&[0x11, 0x12, 0x0F, 0x10][..]));
        assert_eq!(benq.vcp.len(), 47);
        // The command codes that follow the unparenthesized model are not VCP codes.
        assert_eq!(benq.values(0xF3), None);

        let dell = Capabilities::parse(DELL_DP).unwrap();
        assert_eq!(dell.model.as_deref(), Some("U3223QE"));
        assert_eq!(dell.values(0x60), Some(&[0x1B, 0x0F, 0x11][..]));
        assert_eq!(dell.vcp.len(), 38);
    }

    #[test]
    fn requires_a_vcp_section() {
        assert!(Capabilities::parse("").is_err());
        assert!(Capabilities::parse("(prot(monitor)type(lcd))").is_err());
        assert!(Capabilities::parse("garbage").is_err());
    }
}
