// custom_writer
// An own measurement data writer
//
// A DaqWriter gets every sample of a measurement with its timestamp. The writer of this example writes no file, it computes
// the cycle time of the signal counter from the timestamps of its samples. Fits the XCPlite examples hello_xcp, hello_xcp_cpp,
// c_demo and cpp_demo.
//
// cargo run --example custom_writer [<ip>[:<port>]]
// Default is 127.0.0.1:5555 with UDP

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use xcpclient::daq_writer::{DaqLayout, DaqSample};
use xcpclient::{A2lValue, DaqWriter, MeasurementOptions, Session, TransportProtocol, parse_dest_addr};

// What the writer collects, shared with the main program
#[derive(Default)]
struct CycleTime {
    cycles: u64,
    min_ns: u64,
    max_ns: u64,
    sum_ns: u64,
    last_value: Option<A2lValue>,
}

struct CycleTimeWriter {
    signal: String,
    last_time_ns: Option<u64>,
    result: Arc<Mutex<CycleTime>>,
}

impl DaqWriter for CycleTimeWriter {
    fn name(&self) -> &'static str {
        "cycle time"
    }

    // Called once at the measurement start, the layout has the DAQ lists with their signals
    fn start(&mut self, layout: &DaqLayout, _start_ns: u64) -> io::Result<()> {
        for daq_list in &layout.daq_lists {
            let names: Vec<&str> = daq_list.entries.iter().map(|e| e.name.as_str()).collect();
            println!("Event {}: {}", daq_list.event_name.as_deref().unwrap_or("?"), names.join(", "));
        }
        Ok(())
    }

    // Called for every sample in the receive task of the library, so it has to be fast
    fn write(&mut self, sample: &DaqSample) -> io::Result<()> {
        let Some(entry) = sample.daq_list.entries.iter().find(|e| e.name == self.signal) else {
            return Ok(());
        };
        let mut result = self.result.lock().unwrap();
        result.last_value = entry.decode(sample.data);
        if let Some(last_time_ns) = self.last_time_ns.replace(sample.time_ns) {
            let cycle_ns = sample.time_ns.saturating_sub(last_time_ns);
            result.min_ns = if result.cycles == 0 { cycle_ns } else { result.min_ns.min(cycle_ns) };
            result.max_ns = result.max_ns.max(cycle_ns);
            result.sum_ns += cycle_ns;
            result.cycles += 1;
        }
        Ok(())
    }

    // Called once at the measurement stop, a writer of a file completes it here
    fn stop(&mut self, _stop_ns: u64) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::main]
async fn main() -> xcpclient::Result<()> {
    env_logger::Builder::new().filter_level(log::LevelFilter::Warn).init();

    let dest_addr = parse_dest_addr(&std::env::args().nth(1).unwrap_or("127.0.0.1".to_string()), 5555)?;
    let mut session = Session::new(TransportProtocol::Udp, dest_addr);
    session.connect().await?;

    // Disconnect in any case
    let result = run(&mut session).await;
    session.disconnect().await?;
    result
}

async fn run(session: &mut Session) -> xcpclient::Result<()> {
    session.upload_a2l().await?;
    let signal = session.find_measurements(r"^counter$").into_iter().next().ok_or("The target has no signal counter")?;

    // The writer goes to the session, the result stays here
    let result = Arc::new(Mutex::new(CycleTime::default()));
    let writer = CycleTimeWriter {
        signal: signal.clone(),
        last_time_ns: None,
        result: Arc::clone(&result),
    };

    // No output files, only the own writer
    session
        .start_measurement_with(vec![signal.clone()], &MeasurementOptions::default(), vec![Box::new(writer)])
        .await?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let summary = session.stop_measurement().await?;

    let result = result.lock().unwrap();
    if result.cycles == 0 {
        return Err(format!("No samples of {signal} received").into());
    }
    let ms = |ns: u64| ns as f64 / 1_000_000.0;
    println!(
        "{signal}: {} cycles, cycle time {:.3} ms .. {:.3} ms, mean {:.3} ms",
        result.cycles,
        ms(result.min_ns),
        ms(result.max_ns),
        ms(result.sum_ns / result.cycles)
    );
    if let Some(value) = &result.last_value {
        println!("{signal}: last value {value}");
    }
    if let Some(summary) = summary {
        println!("{} packets lost", summary.lost_count);
    }
    Ok(())
}
