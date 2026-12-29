// elf_upload
// Create the A2L file from the ELF file which the target uploads
//
// A target without A2L generation can not upload an A2L file, but it can upload its own ELF file. The A2L file is created
// from the debug information of this ELF file and from the events and calibration segments the target reports.
// Then the example reads the parameter counter_max and measures the signal counter, to show that the A2L file fits the target.
//
// Fits the XCPlite example no_a2l_demo in the no_a2l configuration, built and started on Linux:
//   ./build.sh no_a2l examples
//   ./build-no_a2l/no_a2l_demo
//
// cargo run --example elf_upload <ip>[:<port>]
// The port is 5555 if not given, the protocol is UDP

use std::time::Duration;

use xcpclient::{A2lOptions, DefaultEvent, Session, TransportProtocol, parse_dest_addr};

#[tokio::main]
async fn main() -> xcpclient::Result<()> {
    // Errors only: the library warns about every variable of the ELF file it has to skip
    env_logger::Builder::new().filter_level(log::LevelFilter::Error).init();

    let dest_addr = std::env::args().nth(1).ok_or("Usage: elf_upload <ip>[:<port>]")?;
    let mut session = Session::new(TransportProtocol::Udp, parse_dest_addr(&dest_addr, 5555)?);
    session.connect().await?;
    let target = session.target_info();
    println!("Connected to {}", target.name_and_address());

    // Disconnect in any case
    let result = run(&mut session, &target.ecu_name).await;
    session.disconnect().await?;
    result
}

async fn run(session: &mut Session, name: &str) -> xcpclient::Result<()> {
    // Upload the ELF file into the working directory and create the A2L file from it, its name is the name of the target
    // A global variable has no event of its own, it is measured with the event of the main loop
    let options = A2lOptions {
        upload_elf: true,
        elf: format!("{name}.elf"),
        create_a2l: true,
        default_event: Some(DefaultEvent::Name("mainloop".to_string())),
        ..Default::default()
    };
    // The ELF file comes from the running target, so a different EPK is an error
    session
        .load_a2l_with(&options, |elf_epk, target_epk| {
            Err(format!("The ELF file has EPK '{elf_epk}', the target has EPK '{target_epk}'").into())
        })
        .await?;
    println!("ELF file {}, A2L file {}", options.elf, session.a2l_path().display());

    let registry = session.registry().ok_or("No registry")?;
    for event in &registry.event_list {
        println!("Event {} {}", event.get_id(), event.get_unique_name(registry));
    }
    for segment in &registry.cal_seg_list {
        println!("Calibration segment {} {}:0x{:08X} {} bytes", segment.name, segment.addr_ext, segment.addr, segment.size);
    }

    // Read a parameter and measure a signal with the new A2L file
    let parameter = session
        .find_parameters(r"(^|\.)counter_max$")
        .into_iter()
        .next()
        .ok_or("The target has no parameter counter_max")?;
    let signal = session.find_measurements(r"^counter$").into_iter().next().ok_or("The target has no signal counter")?;
    let value = session.read_parameter(&parameter).await?.value.ok_or("counter_max is not a number")?;
    println!("{parameter} = {value}");

    let values = session.start_measurement(&[&signal]).await?;
    values.begin_window(&[signal.clone()]);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let (_, statistics) = values.end_window();
    session.stop_measurement().await?;
    for s in statistics {
        match s.min_max_mean {
            Some((min, max, _)) => println!("{}: {} samples in 1 s, {min} .. {max}", s.name, s.count),
            None => println!("{}: no samples", s.name),
        }
    }
    Ok(())
}
