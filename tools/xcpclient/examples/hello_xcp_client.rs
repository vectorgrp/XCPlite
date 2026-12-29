// hello_xcp_client
// A first program with the xcpclient library
//
// Connects to a target which has a calibration parameter counter_max and a signal counter, like the XCPlite examples hello_xcp,
// hello_xcp_cpp, c_demo and cpp_demo. Measures the counter, changes counter_max and shows the effect on the measured values.
//
// cargo run --example hello_xcp_client [<ip>[:<port>]] [tcp]
// Default is 127.0.0.1:5555 with UDP

use std::time::Duration;

use xcpclient::{Session, TransportProtocol, ValueStore, parse_dest_addr};

#[tokio::main]
async fn main() -> xcpclient::Result<()> {
    // The library reports warnings and errors with the log crate
    env_logger::Builder::new().filter_level(log::LevelFilter::Warn).init();

    let mut args = std::env::args().skip(1);
    let dest_addr = parse_dest_addr(&args.next().unwrap_or("127.0.0.1".to_string()), 5555)?;
    let protocol = if args.next().as_deref() == Some("tcp") {
        TransportProtocol::Tcp
    } else {
        TransportProtocol::Udp
    };

    let mut session = Session::new(protocol, dest_addr);
    session.connect().await?;
    println!("Connected to {}", session.target_info().name_and_address());

    // Disconnect in any case
    let result = run(&mut session).await;
    session.disconnect().await?;
    result
}

async fn run(session: &mut Session) -> xcpclient::Result<()> {
    // Upload the A2L file of the target, it is written to the working directory
    session.upload_a2l().await?;
    println!("A2L file {}", session.a2l_path().display());

    // Look up the parameter and the signal by regular expression, the names have a prefix in some targets (params.counter_max)
    let parameter = session
        .find_parameters(r"(^|\.)counter_max$")
        .into_iter()
        .next()
        .ok_or("The target has no parameter counter_max")?;
    let signal = session.find_measurements(r"^counter$").into_iter().next().ok_or("The target has no signal counter")?;

    // Read the parameter
    let old_value = session.read_parameter(&parameter).await?.value.ok_or("counter_max is not a number")?;
    let new_value = (old_value.as_f64() / 2.0).floor().max(1.0);

    // Measure the signal, the values go to a store which keeps the last sample and statistics
    let values = session.start_measurement(&[&signal]).await?;

    // Change the parameter while the measurement runs, then set it back
    observe(&values, &signal, &parameter, old_value).await;
    session.write_parameter(&parameter, new_value).await?;
    observe(&values, &signal, &parameter, new_value).await;
    session.write_parameter(&parameter, old_value).await?;

    if let Some(summary) = session.stop_measurement().await? {
        println!("Measurement stopped, {} samples, {} packets lost", summary.event_count, summary.lost_count);
    }
    Ok(())
}

// Print the range of the signal during one second
async fn observe(values: &ValueStore, signal: &str, parameter: &str, parameter_value: impl std::fmt::Display) {
    // Let a change of the parameter take effect in the target
    tokio::time::sleep(Duration::from_millis(100)).await;

    values.begin_window(&[signal.to_string()]);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let (duration, statistics) = values.end_window();
    for s in statistics {
        match s.min_max_mean {
            Some((min, max, _)) => println!(
                "{parameter} = {parameter_value}: {} samples of {} in {:.1} s, {min} .. {max}",
                s.count,
                s.name,
                duration.as_secs_f64()
            ),
            None => println!("{parameter} = {parameter_value}: no samples of {}", s.name),
        }
    }
}
