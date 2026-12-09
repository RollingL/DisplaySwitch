//! Read-only hardware check: lists displays, reads each one's current input
//! and capabilities, and prints the inputs it can switch to. Writes nothing.
//!
//!     cargo run -p ddc-core --example probe

use std::time::Instant;

use ddc_core::{
    default_fallback, input_value, resolve_inputs, Capabilities, InputSource, Manager, WorkerConfig, VCP_INPUT_SOURCE,
};

fn main() -> Result<(), ddc_core::Error> {
    let manager = Manager::with_default_backend(WorkerConfig::default())?;

    let started = Instant::now();
    let displays = manager.enumerate()?;
    println!("{} display(s), enumerated in {:.0?}", displays.len(), started.elapsed());

    for display in displays {
        println!("\n{}  [{}]", display.name, display.id);
        let worker = manager.worker(&display.id)?;

        let mut current = None;
        for run in 1..=3 {
            let started = Instant::now();
            match worker.get_vcp(VCP_INPUT_SOURCE) {
                Ok(value) => {
                    current = Some(input_value(value));
                    println!(
                        "  read input #{run}: raw {:#06x} -> {} ({})  in {:.0?}",
                        value.current,
                        input_value(value),
                        InputSource::from_value(input_value(value)).name,
                        started.elapsed()
                    );
                }
                Err(error) => println!("  read input #{run}: FAILED: {error}  in {:.0?}", started.elapsed()),
            }
        }

        let started = Instant::now();
        let capabilities = worker.capabilities();
        match &capabilities {
            Ok(text) => {
                println!(
                    "  capabilities ({} bytes) in {:.0?}:\n    {text}",
                    text.len(),
                    started.elapsed()
                );
                if let Ok(parsed) = Capabilities::parse(text) {
                    println!(
                        "  model {:?}, MCCS {:?}, {} VCP codes",
                        parsed.model.as_deref().unwrap_or("?"),
                        parsed.mccs_version.as_deref().unwrap_or("?"),
                        parsed.vcp.len()
                    );
                }
            }
            Err(error) => println!("  capabilities: FAILED: {error}  in {:.0?}", started.elapsed()),
        }

        let list = resolve_inputs(capabilities.as_deref().ok(), &default_fallback());
        println!("  inputs (from {:?}):", list.origin);
        for input in list.inputs {
            let marker = if current == Some(input.value) {
                "  <- current"
            } else {
                ""
            };
            println!("    {:>3} (0x{:02X})  {}{marker}", input.value, input.value, input.name);
        }
    }
    Ok(())
}
