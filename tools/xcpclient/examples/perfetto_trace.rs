// perfetto_trace
// Measure a trace and show it in the Perfetto UI
//
// Measures the spans and span links of all contexts of a target into a trace file and opens the file in the Perfetto UI
// (https://ui.perfetto.dev) in the default browser. The trace is processed in the browser, it is not uploaded.
// Needs a target with contexts and spans, like the XCPlite example thread_context_demo. This demo has about 250000 spans
// per second, so the measurement is short.
//
// cargo run --example perfetto_trace [<ip>[:<port>]]
// Default is 127.0.0.1:5555 with UDP

use std::time::Duration;

use xcpclient::perfetto_writer::open::{OPEN_TIMEOUT, open_trace};
use xcpclient::{MeasurementOptions, Session, TransportProtocol, parse_dest_addr};

const DURATION: Duration = Duration::from_millis(500);

#[tokio::main]
async fn main() -> xcpclient::Result<()> {
    env_logger::Builder::new().filter_level(log::LevelFilter::Warn).init();

    let dest_addr = parse_dest_addr(&std::env::args().nth(1).unwrap_or("127.0.0.1".to_string()), 5555)?;
    let mut session = Session::new(TransportProtocol::Udp, dest_addr);
    session.connect().await?;

    // Disconnect in any case
    let trace_file = std::env::temp_dir().join("xcpclient_trace.json").to_string_lossy().into_owned();
    let result = measure(&mut session, &trace_file).await;
    session.disconnect().await?;
    result?;

    // Serve the file to the Perfetto UI until the browser has loaded it
    let server = open_trace(&trace_file, OPEN_TIMEOUT).await?;
    match &server.browser_error {
        None => println!("Opening the trace in the browser: {}", server.url),
        Some(e) => println!("The browser could not be started ({e}), open {}", server.url),
    }
    let size = server.finished().await?;
    println!("The browser has loaded the trace, {size} bytes");
    Ok(())
}

async fn measure(session: &mut Session, trace_file: &str) -> xcpclient::Result<()> {
    session.upload_a2l().await?;

    // No signals selected: with trace_auto "all" the session adds the span and link signals of all contexts
    let options = MeasurementOptions {
        perfetto: trace_file.to_string(),
        trace_auto: "all".to_string(),
        ..Default::default()
    };
    match session.start_measurement_with(Vec::new(), &options, Vec::new()).await {
        // Nothing was added
        Err(xcpclient::Error::NothingToMeasure) => return Err("The target has no contexts with spans".into()),
        result => result?,
    }
    tokio::time::sleep(DURATION).await;
    if let Some(summary) = session.stop_measurement().await? {
        println!("Trace file {trace_file}: {} samples, {} packets lost", summary.event_count, summary.lost_count);
    }
    Ok(())
}
