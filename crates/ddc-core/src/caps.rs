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
            let name = rest[..open].trim_matches(|c: char| c.is_whitespace() || c == ')');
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

    #[test]
    fn requires_a_vcp_section() {
        assert!(Capabilities::parse("").is_err());
        assert!(Capabilities::parse("(prot(monitor)type(lcd))").is_err());
        assert!(Capabilities::parse("garbage").is_err());
    }
}
