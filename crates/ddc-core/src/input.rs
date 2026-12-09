//! Input sources (VCP 0x60).

use crate::{Capabilities, VcpValue};

pub const VCP_INPUT_SOURCE: u8 = 0x60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputSource {
    pub value: u8,
    pub name: String,
}

impl InputSource {
    pub fn new(value: u8, name: impl Into<String>) -> Self {
        InputSource {
            value,
            name: name.into(),
        }
    }

    /// Names the value from the MCCS table, or by its number if it is not in it.
    pub fn from_value(value: u8) -> Self {
        match standard_name(value) {
            Some(name) => InputSource::new(value, name),
            None => InputSource::new(value, format!("Input 0x{value:02X}")),
        }
    }
}

/// The input a display reports. Only the low byte is the input source: some
/// displays put other data in the high byte (a Dell U3223QE on HDMI 1 reads 0x1111).
pub fn input_value(vcp: VcpValue) -> u8 {
    (vcp.current & 0xFF) as u8
}

/// MCCS 2.x names for VCP 0x60 values, plus 0x1B which Dell and LG use for USB-C.
pub fn standard_name(value: u8) -> Option<&'static str> {
    Some(match value {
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
        0x0F => "DisplayPort 1",
        0x10 => "DisplayPort 2",
        0x11 => "HDMI 1",
        0x12 => "HDMI 2",
        0x1B => "USB-C",
        _ => return None,
    })
}

/// The inputs offered when a display's capabilities string cannot be used.
pub fn default_fallback() -> Vec<InputSource> {
    [0x0F, 0x10, 0x11, 0x12, 0x1B]
        .into_iter()
        .map(InputSource::from_value)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputListOrigin {
    /// Advertised by the display itself.
    Capabilities,
    /// The display's list was missing or unreadable; this is the configured fallback.
    Fallback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputList {
    pub origin: InputListOrigin,
    pub inputs: Vec<InputSource>,
}

/// The inputs a display can be switched to: what its capabilities string
/// advertises for VCP 0x60, else `fallback`.
pub fn resolve_inputs(capabilities: Option<&str>, fallback: &[InputSource]) -> InputList {
    let advertised = capabilities
        .and_then(|text| Capabilities::parse(text).ok())
        .and_then(|caps| caps.values(VCP_INPUT_SOURCE).map(<[u8]>::to_vec))
        .filter(|values| !values.is_empty());
    match advertised {
        Some(values) => InputList {
            origin: InputListOrigin::Capabilities,
            inputs: values.into_iter().map(InputSource::from_value).collect(),
        },
        None => InputList {
            origin: InputListOrigin::Fallback,
            inputs: fallback.to_vec(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_inputs_by_low_byte() {
        assert_eq!(
            input_value(VcpValue {
                current: 0x1111,
                maximum: 0
            }),
            0x11
        );
        assert_eq!(
            input_value(VcpValue {
                current: 0x110F,
                maximum: 0
            }),
            0x0F
        );
        assert_eq!(
            input_value(VcpValue {
                current: 0x001B,
                maximum: 0
            }),
            0x1B
        );
    }

    #[test]
    fn uses_advertised_inputs_in_display_order() {
        let list = resolve_inputs(Some("(vcp(10 60(1B 0F 11 F0)))"), &default_fallback());
        assert_eq!(list.origin, InputListOrigin::Capabilities);
        let names: Vec<&str> = list.inputs.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["USB-C", "DisplayPort 1", "HDMI 1", "Input 0xF0"]);
        assert_eq!(list.inputs[1].value, 15);
    }

    #[test]
    fn falls_back_when_capabilities_are_unusable() {
        let fallback = vec![InputSource::new(15, "PC"), InputSource::new(17, "Mac")];
        for caps in [
            None,
            Some("garbage"),
            Some("(vcp(10 12))"),
            Some("(vcp(10 60 12))"),
            Some("(vcp(60()))"),
        ] {
            let list = resolve_inputs(caps, &fallback);
            assert_eq!(list.origin, InputListOrigin::Fallback, "{caps:?}");
            assert_eq!(list.inputs, fallback);
        }
    }
}
