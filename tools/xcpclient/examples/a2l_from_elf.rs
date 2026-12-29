// a2l_from_elf
// Create an A2L file from an ELF file, without a target
//
// Reads the debug information and the XCPlite markers of an ELF file, writes <name of the ELF file>.a2l to the working directory
// and lists the events, calibration segments, signals and parameters it found.
//
// cargo run --example a2l_from_elf <ELF file>
//
// A program built on macOS is not an ELF file. ELF files to try are fixtures/c_captures.elf and, in the XCPlite repository,
// examples/no_a2l_demo/CANape/no_a2l_demo.elf

use xcpclient::{Session, TransportProtocol};

#[tokio::main]
async fn main() -> xcpclient::Result<()> {
    // Errors only: the library warns about every variable of the ELF file it has to skip
    env_logger::Builder::new().filter_level(log::LevelFilter::Error).init();

    let elf_file = std::env::args().nth(1).ok_or("Usage: a2l_from_elf <ELF file>")?;

    // The session is never connected, its protocol and address go into the A2L file as the address of the target
    let mut session = Session::new(TransportProtocol::Udp, ([127, 0, 0, 1], 5555).into());
    session.create_a2l(&elf_file).await?;
    println!("A2L file {}", session.a2l_path().display());

    // Events and calibration segments are in the registry of the session
    let registry = session.registry().ok_or("No registry")?;
    println!("Events:");
    for event in &registry.event_list {
        println!("  {} {}", event.get_id(), event.get_unique_name(registry));
    }
    println!("Calibration segments:");
    for segment in &registry.cal_seg_list {
        println!("  {} {}:0x{:08X} {} bytes", segment.name, segment.addr_ext, segment.addr, segment.size);
    }

    println!("Signals:");
    for name in session.find_measurements(".*") {
        if let Some(info) = session.measurement_info(&name) {
            let array = if info.dim == [1, 1] {
                String::new()
            } else {
                format!(" [{}x{}]", info.dim[0], info.dim[1])
            };
            let event = info.event_name.map(|event| format!(", event {event}")).unwrap_or_default();
            println!("  {name}: {}{array}{event}", info.a2l_type);
        }
    }

    // Without a target a parameter has no value, but its address and size
    println!("Parameters:");
    for name in session.find_parameters(".*") {
        let parameter = session.read_parameter(&name).await?;
        println!("  {name}: {} {} bytes", parameter.addr, parameter.size);
    }
    Ok(())
}
