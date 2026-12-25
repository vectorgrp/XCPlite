//-----------------------------------------------------------------------------
// Module session
// A session with an XCP server (target ECU)
//
// A session owns the XCP client and the state of the connection: the target identification, the description of the target
// (registry, loaded from an A2L file or created from an ELF file) and the running measurement.
// It offers the steps xcpclient is made of, one method per step:
//
//   connect               Connect and identify the target (GET_ID)
//   load_a2l_with      Upload, create or load the A2L file, see module description
//   find_parameters, read_parameter, write_parameter, upload_parameters, download_parameters
//   find_measurements, describe_measurement, start_measurement, stop_measurement
//   disconnect
//
// The command line (main.rs) calls these steps in a fixed order, controlled by its arguments. Decisions which need the user
// (EPK mismatch) are callbacks, output to the console is left to the caller.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};
use parking_lot::Mutex;

use crate::bin_reader;
use crate::console_writer::ConsoleWriter;
use crate::csv_writer::CsvWriter;
use crate::daq_writer::{DaqDecoder, DaqWriter};
use crate::mcap_writer::McapWriter;
use crate::mdf_writer::MdfWriter;
use crate::perfetto_writer::{self, PerfettoWriter, TraceAuto};
use crate::value_writer::ValueStore;
use crate::xcp_client::xcp::{ERROR_LIMIT, XcpError};
use crate::xcp_client::*;

mod default_event;
pub use default_event::DefaultEvent;

mod description;
pub use description::a2l_file_path;
pub use description::{A2lOptions, DEFAULT_MAX_STRUCT_ARRAY};

//------------------------------------------------------------------------
// Address of the target

/// Parse the address of a target: an IP address, with the default port, or IP:port
pub fn parse_dest_addr(dest_addr: &str, default_port: u16) -> crate::Result<SocketAddr> {
    // Try to parse as a complete socket address first (IP:port)
    if let Ok(addr) = dest_addr.parse::<SocketAddr>() {
        return Ok(addr);
    }

    // If that fails, try to parse as just an IP address and add the default port
    if let Ok(ip) = dest_addr.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, default_port));
    }

    // If both fail, return an error
    Err(format!("Invalid destination address: '{}'. Expected format: 'IP' or 'IP:port'", dest_addr).into())
}

//------------------------------------------------------------------------
// Values

/// Number of array elements shown for a value
const ARRAY_ELEMENTS_SHOWN: usize = 16;

/// The values of an object with unit: "17.5 Volt", "[0 1 2 ...] (16 of 32 elements)"
pub fn format_values(values: &[A2lValue], unit: &str) -> String {
    let mut text = if values.len() == 1 {
        values[0].to_string()
    } else {
        let shown: Vec<String> = values.iter().take(ARRAY_ELEMENTS_SHOWN).map(|v| v.to_string()).collect();
        if values.len() > ARRAY_ELEMENTS_SHOWN {
            format!("[{} ...] ({} of {} elements)", shown.join(" "), ARRAY_ELEMENTS_SHOWN, values.len())
        } else {
            format!("[{}]", shown.join(" "))
        }
    };
    // The unit of an enum is its label list, the value is the label then
    if !unit.is_empty() && !values.iter().any(|v| v.as_label().is_some()) {
        text.push(' ');
        text.push_str(unit);
    }
    text
}

/// The values of a map row by row, x_dim elements per row, without unit: "[0 1 2]", "[3 4 5]", at most 16 rows and 16 elements
/// per row, "... (16 of 32 rows)" as last line if there are more rows
pub fn format_rows(values: &[A2lValue], x_dim: usize) -> Vec<String> {
    let rows: Vec<&[A2lValue]> = values.chunks(x_dim.max(1)).collect();
    let mut lines: Vec<String> = rows
        .iter()
        .take(ARRAY_ELEMENTS_SHOWN)
        .map(|row| if row.len() == 1 { format!("[{}]", row[0]) } else { format_values(row, "") })
        .collect();
    if rows.len() > ARRAY_ELEMENTS_SHOWN {
        lines.push(format!("... ({} of {} rows)", ARRAY_ELEMENTS_SHOWN, rows.len()));
    }
    lines
}

//------------------------------------------------------------------------
// Target and description information

/// The target of a connected session
#[derive(Debug, Clone)]
pub struct TargetInfo {
    /// Name of the target ECU from GET_ID, may be empty
    pub ecu_name: String,
    /// Address of the XCP server
    pub dest_addr: SocketAddr,
    /// Transport protocol of the connection
    pub protocol: TransportProtocol,
    /// EPK reported by the target, empty if the target has none
    pub epk: String,
    /// Properties of the XCP server, read at connect
    pub xcp: XcpConnectInfo,
    /// Time since the connect
    pub connected_for: std::time::Duration,
}

impl TargetInfo {
    /// Name, address and protocol: "hello_xcp at 192.168.0.206:5555 (UDP)"
    pub fn name_and_address(&self) -> String {
        let name = if self.ecu_name.is_empty() { "unnamed target" } else { self.ecu_name.as_str() };
        format!("{} at {} ({})", name, self.dest_addr, self.protocol)
    }
}

/// Where the A2L file comes from
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum A2lSource {
    /// A2L file uploaded from the target
    Uploaded,
    /// A2L file created from the event and segment information of the target and from an ELF file
    Created,
    /// A2L file loaded from a local file
    Loaded,
}

/// Result of the comparison of the EPK of a loaded A2L file with the EPK of the target
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EpkCheck {
    /// Nothing to compare: not connected, the target has no EPK, or the A2L file was uploaded or created for this target
    NotChecked,
    /// The A2L file has no EPK
    NoEpkInA2l,
    /// The EPKs are equal
    Match,
    /// The EPKs differ, the mismatch was accepted
    MismatchAccepted,
}

/// The loaded A2L file: where it comes from and what it contains
#[derive(Debug, Clone)]
pub struct A2lInfo {
    /// The A2L file
    pub a2l_path: PathBuf,
    /// Where the A2L file comes from
    pub source: A2lSource,
    /// Result of the comparison with the EPK of the target
    pub epk_check: EpkCheck,
    /// Number of events
    pub events: usize,
    /// Number of calibration segments
    pub segments: usize,
    /// Number of measurable objects
    pub measurements: usize,
    /// Number of calibration objects
    pub parameters: usize,
}

impl std::fmt::Display for A2lInfo {
    /// One line: "hello_xcp.a2l (uploaded), 3 events, 2 calibration segments, 12 signals, 3 parameters"
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let source = match self.source {
            A2lSource::Uploaded => "uploaded from the target",
            A2lSource::Created => "created",
            A2lSource::Loaded => "loaded from file",
        };
        write!(
            f,
            "{} ({}), {} events, {} calibration segments, {} signals, {} parameters",
            self.a2l_path.display(),
            source,
            self.events,
            self.segments,
            self.measurements,
            self.parameters
        )
    }
}

//------------------------------------------------------------------------
// Calibration parameters

/// Value of a calibration parameter, in the encoding of its A2L type
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParameterValue {
    /// Signed integer
    Signed(i64),
    /// Unsigned integer
    Unsigned(u64),
    /// Floating point number
    Float(f64),
}

impl ParameterValue {
    /// The value as a floating point number, a 64 bit integer above 2^53 loses its low bits
    pub fn as_f64(self) -> f64 {
        match self {
            ParameterValue::Signed(value) => value as f64,
            ParameterValue::Unsigned(value) => value as f64,
            ParameterValue::Float(value) => value,
        }
    }
}

impl std::fmt::Display for ParameterValue {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            ParameterValue::Signed(value) => write!(f, "{}", value),
            ParameterValue::Unsigned(value) => write!(f, "{}", value),
            ParameterValue::Float(value) => write!(f, "{}", value),
        }
    }
}

// A number of any type is a parameter value
macro_rules! parameter_value_from {
    ($variant:ident, $target:ty, $($source:ty),+) => {
        $(impl From<$source> for ParameterValue {
            fn from(value: $source) -> ParameterValue {
                ParameterValue::$variant(value as $target)
            }
        })+
    };
}
parameter_value_from!(Signed, i64, i8, i16, i32, i64);
parameter_value_from!(Unsigned, u64, u8, u16, u32, u64);
parameter_value_from!(Float, f64, f32, f64);

/// A calibration parameter with its current value
#[derive(Debug, Clone)]
pub struct ParameterInfo {
    /// Name in the A2L file
    pub name: String,
    /// XCP address
    pub addr: A2lAddr,
    /// Encoding of the A2L type
    pub encoding: A2lTypeEncoding,
    /// Size in bytes
    pub size: usize,
    /// Limits from the A2L file, physical values, a written value is checked against them
    pub limits: A2lLimits,
    /// Unit, empty if there is none
    pub unit: String,
    /// Physical value, None if not connected or if the parameter is not a basic type value (blob)
    /// Float for a parameter with a linear conversion, the raw value of an enum, the value itself otherwise
    pub value: Option<ParameterValue>,
}

//------------------------------------------------------------------------
// Measurement

/// Outputs of a measurement, an empty file name means no output in this format
#[derive(Debug, Clone, Default)]
pub struct MeasurementOptions {
    /// CSV file
    pub csv: String,
    /// ASAM MDF 4.1 file
    pub mdf: String,
    /// MCAP file
    pub mcap: String,
    /// Perfetto trace file (Chrome Trace Event JSON format)
    pub perfetto: String,
    /// Trace signals added to the measurement with a Perfetto trace file: off, context, links, all
    pub trace_auto: String,
    /// Print the measurement data to the console (stdout), if there is no output file
    pub console: bool,
}

/// Statistics of a measurement, available after its stop
#[derive(Debug, Clone, Copy)]
pub struct MeasurementSummary {
    /// Duration from start to stop in us
    pub elapsed_us: u128,
    /// Number of complete samples received
    pub event_count: usize,
    /// Payload bytes of these samples
    pub byte_count: usize,
    /// Number of DAQ packets received
    pub packet_count: usize,
    /// Number of DAQ packets lost, from the gaps of the transport layer counter
    pub lost_count: usize,
    /// Number of incomplete samples dropped, of DAQ lists with more than one ODT
    pub dropped_count: usize,
}

impl MeasurementSummary {
    /// Log the statistics, warnings for lost packets and dropped samples
    pub fn log(&self) {
        info!(
            "Measurement done, {} events, {:.0} event/s, {:.3} Mbytes/s, {} packets, {} packets lost",
            self.event_count,
            self.event_count as f64 * 1_000_000.0 / self.elapsed_us as f64,
            self.byte_count as f64 / self.elapsed_us as f64,
            self.packet_count,
            self.lost_count
        );
        if self.lost_count > 0 {
            warn!(
                "{} of {} DAQ packets lost ({:.3}%), in the transmit queue of the XCP server or in the UDP receive buffer",
                self.lost_count,
                self.packet_count + self.lost_count,
                self.lost_count as f64 * 100.0 / (self.packet_count + self.lost_count) as f64
            );
        }
        if self.dropped_count > 0 {
            warn!(
                "{} incomplete samples of DAQ lists with more than one ODT dropped, an ODT was lost or out of sequence",
                self.dropped_count
            );
        }
    }
}

// Delete the output files of a measurement which was not started
fn remove_files(files: &[&str]) {
    for file in files {
        match std::fs::remove_file(file) {
            Ok(()) => debug!("Output file {} deleted, the measurement was not started", file),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => warn!("Output file {} of the measurement which was not started could not be deleted: {}", file, e),
        }
    }
}

// Create the writers for the measurement data output, without an output file the data is printed to the console if enabled
// contexts are the known contexts and trace_signals the signals added to the measurement for a Perfetto trace (see add_trace_signals)
fn create_daq_writers(options: &MeasurementOptions, ecu_name: &str, contexts: &[String], trace_signals: &[String]) -> crate::Result<Vec<Box<dyn DaqWriter>>> {
    let mut writers: Vec<Box<dyn DaqWriter>> = Vec::new();
    if !options.csv.is_empty() {
        let writer = CsvWriter::create(&options.csv).map_err(|e| format!("Failed to create CSV file '{}': {}", options.csv, e))?;
        info!("CSV output to file: {}", options.csv);
        // The trace signals are not written to the CSV file
        writers.push(Box::new(writer.with_skip(trace_signals)));
    }
    if !options.mdf.is_empty() {
        let writer = MdfWriter::create(&options.mdf).map_err(|e| format!("Failed to create MDF file '{}': {}", options.mdf, e))?;
        info!("MDF output to file: {}", options.mdf);
        writers.push(Box::new(writer.with_ecu_name(ecu_name)));
    }
    if !options.mcap.is_empty() {
        let writer = McapWriter::create(&options.mcap).map_err(|e| format!("Failed to create MCAP file '{}': {}", options.mcap, e))?;
        info!("MCAP output to file: {}", options.mcap);
        writers.push(Box::new(writer.with_ecu_name(ecu_name)));
    }
    if !options.perfetto.is_empty() {
        let mut writer = PerfettoWriter::create(&options.perfetto).map_err(|e| format!("Failed to create Perfetto trace file '{}': {}", options.perfetto, e))?;
        info!("Perfetto trace output to file: {}", options.perfetto);
        writer.set_ecu_name(ecu_name);
        writer.set_contexts(contexts);
        writers.push(Box::new(writer));
    }
    if writers.is_empty() && options.console {
        writers.push(Box::new(ConsoleWriter::stdout()));
    }
    Ok(writers)
}

// Trace signals for a Perfetto trace
// Adds the span and link signals needed for the trace to the measurement list, at the level given with trace_auto
// Returns the measurement list, the known contexts (each is a process in the Perfetto trace) and the added signals
fn add_trace_signals(xcp_client: &XcpClient, trace_auto: &str, mut list: Vec<String>) -> (Vec<String>, Vec<String>, Vec<String>) {
    let level: TraceAuto = trace_auto.parse().unwrap_or(TraceAuto::Links);
    let measurements: Vec<(String, Option<String>)> = xcp_client
        .find_measurements(".*")
        .into_iter()
        .map(|name| {
            let event = xcp_client.measurement_event_name(&name);
            (name, event)
        })
        .collect();
    let contexts = perfetto_writer::find_contexts(measurements.iter().map(|(n, _)| n.as_str()));
    if contexts.is_empty() {
        return (list, contexts, Vec::new());
    }

    let added = perfetto_writer::trace_signals(level, &measurements, &list);
    if level == TraceAuto::Off {
        let missing = perfetto_writer::trace_signals(TraceAuto::Links, &measurements, &list);
        if !missing.is_empty() {
            warn!(
                "Perfetto trace: the spans and span links of the contexts are not measured, add them with --trace-auto links or measure them: {}",
                missing.join(" ")
            );
        }
    } else if !added.is_empty() {
        info!("Perfetto trace: {} trace signals added (--trace-auto {}): {}", added.len(), trace_auto, added.join(" "));
    }
    list.extend(added.iter().cloned());
    (list, contexts, added)
}

//------------------------------------------------------------------------
// Session

// Text handler of connect: the default of the trait logs the texts
struct ServTextLog;
impl XcpTextDecoder for ServTextLog {}

/// A session with an XCP server
pub struct Session {
    protocol: TransportProtocol,
    dest_addr: SocketAddr,

    xcp_client: XcpClient,

    // DAQ decoder, the measurement data writers are set at measurement start
    daq_decoder: Option<Arc<Mutex<DaqDecoder>>>,

    // Target ECU name (from GET_ID)
    ecu_name: String,
    // A2L name (from GET_ID)
    a2l_name: String,
    // EPK reported by the target, empty when offline or unsupported
    ecu_epk: String,

    // A2L file, set by load_a2l_with
    a2l_path: PathBuf,
    // Calibration segment relative addressing mode
    segment_relative: bool,

    // Start time of the running measurement
    measurement_start: Option<tokio::time::Instant>,

    // Time of the connect
    connected_at: Option<std::time::Instant>,
    // The loaded A2L file, set by load_a2l_with
    a2l_info: Option<A2lInfo>,
    // Result of the EPK check of load_a2l_with
    epk_check: EpkCheck,
    // The target refused a modify group (XCPlite user command), elements are written one after the other until the next connect
    modify_groups_refused: bool,
}

impl Session {
    /// Create a session, not connected
    /// The UDP socket is bound to any local address and port, see set_bind_addr
    pub fn new(protocol: TransportProtocol, dest_addr: SocketAddr) -> Session {
        Session {
            protocol,
            dest_addr,
            xcp_client: XcpClient::new(protocol, dest_addr, SocketAddr::from(([0, 0, 0, 0], 0))),
            daq_decoder: None,
            ecu_name: String::new(),
            a2l_name: String::new(),
            ecu_epk: String::new(),
            a2l_path: PathBuf::new(),
            segment_relative: false,
            measurement_start: None,
            connected_at: None,
            a2l_info: None,
            epk_check: EpkCheck::NotChecked,
            modify_groups_refused: false,
        }
    }

    /// Set the local address of the UDP socket, before the connect
    pub fn set_bind_addr(&mut self, bind_addr: SocketAddr) {
        self.xcp_client.set_bind_addr(bind_addr);
    }

    /// The target of the session: name, address, EPK and XCP information, valid when connected
    pub fn target_info(&self) -> TargetInfo {
        TargetInfo {
            ecu_name: self.ecu_name.clone(),
            dest_addr: self.dest_addr,
            protocol: self.protocol,
            epk: self.ecu_epk.clone(),
            xcp: self.xcp_client.connect_info(),
            connected_for: self.connected_at.map(|t| t.elapsed()).unwrap_or_default(),
        }
    }

    /// The loaded A2L file, None before load_a2l_with succeeded
    pub fn a2l_info(&self) -> Option<&A2lInfo> {
        self.a2l_info.as_ref()
    }

    /// The registry of the loaded A2L file with its events, calibration segments and instances, None before an A2L file is loaded
    /// The members of a struct are instances of their own, with names like params.counter_max
    pub fn registry(&self) -> Option<&xcp_registry::Registry> {
        self.xcp_client.get_registry()
    }

    /// Check that the XCP server still responds: GET_STATUS, while measuring GET_DAQ_CLOCK
    ///
    /// Call it about once a second while measuring: the timestamps then follow the clock of the target. Without it, they are right as
    /// long as any event of the measurement comes at least every 2.147 s (with 1 ns ticks).
    pub async fn check_connection(&mut self) -> bool {
        if !self.xcp_client.is_connected() {
            return false;
        }
        if self.is_measuring() {
            self.xcp_client.update_daq_clock().await.is_ok()
        } else {
            self.xcp_client.get_status().await.is_ok()
        }
    }

    /// Name of the target ECU from GET_ID, empty if not connected
    pub fn ecu_name(&self) -> &str {
        &self.ecu_name
    }

    /// Name of the A2L file of the target (GET_ID 1, IDT_ASAM_NAME), without extension; empty if the target has none
    pub fn a2l_name(&self) -> &str {
        &self.a2l_name
    }

    /// EPK reported by the target, empty if not connected or not supported by the target
    pub fn ecu_epk(&self) -> &str {
        &self.ecu_epk
    }

    /// The A2L file used, valid after load_a2l_with
    pub fn a2l_path(&self) -> &std::path::Path {
        &self.a2l_path
    }

    /// True if the session is connected to the XCP server
    pub fn is_connected(&mut self) -> bool {
        self.xcp_client.is_connected()
    }

    //------------------------------------------------------------------------
    // Connect, disconnect

    /// Connect to the XCP server and read the target identification: ECU name, A2L name and EPK
    /// The texts the target sends (SERV_TEXT) are logged at info level
    pub async fn connect(&mut self) -> crate::Result<()> {
        self.connect_with(0, ServTextLog).await
    }

    /// Connect with an XCP connect mode other than 0 (normal) or with a handler for the texts the target sends (SERV_TEXT)
    pub async fn connect_with<T>(&mut self, connect_mode: u8, text_decoder: T) -> crate::Result<()>
    where
        T: XcpTextDecoder + Send + 'static,
    {
        // Connect to the XCP server
        // Print protocol information
        info!("XCP Connect using {}", self.protocol);
        let daq_decoder = Arc::new(Mutex::new(DaqDecoder::new()));
        self.daq_decoder = Some(Arc::clone(&daq_decoder));
        match self.xcp_client.connect(connect_mode, Arc::clone(&daq_decoder), text_decoder).await {
            Ok(_) => {
                info!("Connected to XCP server at {}", self.dest_addr);
            }
            Err(e) => {
                return Err(format!("Failed to connect to XCP server: {}", e).into());
            }
        }
        self.connected_at = Some(std::time::Instant::now());
        self.modify_groups_refused = false;
        self.xcp_client.log_connect_info();
        // Address granularity != 1 and motorola format not supported
        if (self.xcp_client.comm_mode_basic() & 0x07) != 0 {
            return Err(unsupported_server("support only address granularity 1 and intel byte order").into());
        }

        info!("Reading target ECU information via XCP GET_ID commands:");

        // Get target ECU name
        let res = self.xcp_client.get_id(xcp::IDT_ASCII).await;
        match res {
            Ok((_, Some(id))) => {
                self.ecu_name = id;
                info!("  GET_ID IDT_ASCII = {}", self.ecu_name);
            }
            Err(e) => {
                error!("GET_ID IDT_ASCII failed, Error: {}", e);
            }
            _ => {
                warn!("  GET_ID IDT_ASCII not available");
            }
        };

        // Get A2L name
        let res = self.xcp_client.get_id(xcp::IDT_ASAM_NAME).await;
        match res {
            Ok((_, Some(id))) => {
                self.a2l_name = id;
                info!("  GET_ID IDT_ASAM_NAME = {}", self.a2l_name);
            }
            Err(e) => {
                error!("GET_ID IDT_ASAM_NAME failed, Error: {}", e);
            }
            _ => {
                warn!("  GET_ID IDT_ASAM_NAME not available");
            }
        };

        // Get EPK
        let res = self.xcp_client.get_id(xcp::IDT_ASAM_EPK).await;
        match res {
            Ok((_, Some(id))) => {
                info!("  GET_ID IDT_EPK = {}", id);
                self.ecu_epk = id;
            }
            Err(e) => {
                warn!("GET_ID IDT_ASAM_EPK failed, Error: {}", e);
            }
            _ => {
                warn!("  GET_ID IDT_EPK not available");
            }
        };

        Ok(())
    }

    /// Disconnect from the XCP server, does nothing if not connected
    pub async fn disconnect(&mut self) -> crate::Result<()> {
        if self.xcp_client.is_connected() {
            self.xcp_client.disconnect().await?;
            info!("XCP Disconnected");
        }
        Ok(())
    }

    //------------------------------------------------------------------------
    // Calibration parameters

    /// Names of the calibration parameters matching a regular expression
    pub fn find_parameters(&self, pattern: &str) -> Vec<String> {
        self.xcp_client.find_characteristics(pattern)
    }

    /// A calibration parameter by name, with its current value if connected
    /// The value of a parameter inside a calibration segment is read from the target once in a connection, together with its default
    /// value (modified_parameters): the calibration data of a target changes only by the writes of this session while it is connected.
    /// A parameter outside the calibration segments may be changed by the application, it is read each time.
    /// Do not drop the future before it is ready, the XCP access of the target may be on the default page
    pub async fn read_parameter(&mut self, name: &str) -> crate::Result<ParameterInfo> {
        let h: XcpCalibrationObjectHandle = self.xcp_client.create_calibration_object(name).await?;
        let connected = self.xcp_client.is_connected();
        let (name, addr, encoding, size, limits, conversion) = {
            let o = self.xcp_client.get_calibration_object(h);
            (
                o.get_name().to_string(),
                o.get_a2l_addr(),
                o.get_a2l_type().encoding,
                o.get_a2l_type().size,
                o.get_a2l_limits(),
                o.get_conversion().clone(),
            )
        };
        let raw = if connected {
            match encoding {
                A2lTypeEncoding::Signed => Some(ParameterValue::Signed(self.xcp_client.get_value_i64(h))),
                A2lTypeEncoding::Unsigned => Some(ParameterValue::Unsigned(self.xcp_client.get_value_u64(h))),
                A2lTypeEncoding::Float => Some(ParameterValue::Float(self.xcp_client.get_value_f64(h))),
                A2lTypeEncoding::Blob => None,
            }
        } else {
            None
        };
        // The physical value of a linear conversion is a float, an enum and a value without conversion stay as they are
        let value = match raw {
            Some(raw) if conversion.is_linear() => conversion.to_physical_f64(A2lValue::Float(raw.as_f64())).map(ParameterValue::Float),
            raw => raw,
        };
        Ok(ParameterInfo {
            name,
            addr,
            encoding,
            size,
            limits,
            unit: conversion.unit().to_string(),
            value,
        })
    }

    /// The object is a calibration parameter, None if there is no object with this name
    pub fn is_parameter(&self, name: &str) -> Option<bool> {
        self.xcp_client.is_characteristic(name)
    }

    /// The current value of a measurement or calibration object, uploaded from the target (polling). A calibration parameter inside a
    /// calibration segment is uploaded once in a connection, as for read_parameter
    /// Returns the physical values of all elements and the unit
    pub async fn read_value(&mut self, name: &str) -> crate::Result<(Vec<A2lValue>, String)> {
        if let Some(value) = self.xcp_client.read_segment_value(name).await? {
            return Ok(value);
        }
        Ok(self.xcp_client.upload_value(name).await?)
    }

    /// Description of a calibration parameter from the A2L file: type, dimensions, unit, limits and conversion, without its
    /// value. Needs no connection. None if there is no parameter with this name
    pub fn parameter_info(&self, name: &str) -> Option<XcpParameterInfo> {
        self.xcp_client.parameter_info(name)
    }

    /// Layout of a calibration parameter with more than one element: kind, dimensions, unit and axes, None for a scalar or an
    /// unknown name
    pub fn describe_parameter(&self, name: &str) -> Option<String> {
        self.xcp_client.describe_parameter(name)
    }

    /// Set a calibration parameter to a physical value
    /// value is a number of any type or a ParameterValue. The physical value is checked against the limits of the A2L file
    /// and converted to the raw value with the inverse of the linear conversion of the parameter, if it has one. An integer is
    /// written exactly to an integer parameter of the same signedness without conversion, a floating point number is rounded
    /// to the nearest integer for an integer parameter. A value outside the limits, or whose raw value does not fit into the
    /// type of the parameter, is an error
    pub async fn write_parameter(&mut self, name: &str, value: impl Into<ParameterValue>) -> crate::Result<()> {
        let value = value.into();
        info!("Setting calibration variable '{}' to {}", name, value);

        // Create calibration object
        let handle = self
            .xcp_client
            .create_calibration_object(name)
            .await
            .map_err(|e| format!("Failed to create calibration object for '{}': {}", name, e))?;

        // The raw value, the limits are checked by the setter on its physical value
        let (a2l_type, conversion, limits) = {
            let o = self.xcp_client.get_calibration_object(handle);
            (o.get_a2l_type(), o.get_conversion().clone(), o.get_a2l_limits())
        };
        let raw = match (value, a2l_type.encoding) {
            (ParameterValue::Unsigned(value), A2lTypeEncoding::Unsigned) if !conversion.is_linear() => A2lValue::Unsigned(value),
            (ParameterValue::Signed(value), A2lTypeEncoding::Signed) if !conversion.is_linear() => A2lValue::Signed(value),
            _ => conversion
                .to_raw(value.as_f64(), a2l_type)
                .map_err(|e| format!("Failed to set value for '{}' to {}: {}", name, value, e))?,
        };
        let result = match raw {
            A2lValue::Unsigned(raw) => self.xcp_client.set_value_u64(handle, raw).await,
            A2lValue::Signed(raw) => self.xcp_client.set_value_i64(handle, raw).await,
            A2lValue::Float(raw) => self.xcp_client.set_value_f64(handle, raw).await,
            A2lValue::Label(_) => unreachable!("to_raw returns numbers"),
        };
        result.map_err(|e| match e.downcast_ref::<XcpError>() {
            Some(x) if x.get_error_code() == ERROR_LIMIT => format!("Failed to set value for '{}': {} is outside the limits {} .. {}", name, value, limits.lower, limits.upper),
            _ => format!("Failed to set value for '{}': {}", name, e),
        })?;

        info!("Successfully set '{}' = {}", name, value);
        Ok(())
    }

    /// Set elements of a calibration parameter, an array, a curve or a map, to physical values
    /// elements: (index, physical value), the index counts row-major from 0, the element in row y and column x of a map with
    /// x_dim columns is y * x_dim + x (the A2L record layouts ROW_DIR, as XCPlite writes them). A scalar has the index 0
    /// Every element is checked before anything is written, see check_parameter_elements. Nothing is written if one is invalid.
    /// More than one element is written in one modify group, see write_parameters
    pub async fn write_parameter_elements(&mut self, name: &str, elements: &[(usize, f64)]) -> crate::Result<()> {
        self.write_parameters(&[(name, elements)]).await
    }

    /// Check elements of a calibration parameter for write_parameter_elements, without writing them and without a connection:
    /// the parameter exists, every index is inside it, every value is within the limits of the A2L file and its raw value fits
    /// into the type of the parameter
    pub fn check_parameter_elements(&self, name: &str, elements: &[(usize, f64)]) -> crate::Result<()> {
        self.element_writes(name, elements).map(|_| ())
    }

    /// Set elements of several calibration parameters to physical values, see write_parameter_elements
    /// Every element of every parameter is checked first, nothing is written if one is invalid. More than one element is written
    /// in one modify group (XCPlite user commands 1 and 2): the target applies them together. A target which refuses the modify
    /// group gets the elements one after the other, for the rest of the connection
    pub async fn write_parameters(&mut self, parameters: &[(&str, &[(usize, f64)])]) -> crate::Result<()> {
        if !self.xcp_client.is_connected() {
            return Err(crate::Error::NotConnected);
        }
        // Address extension, address and bytes of every element, nothing is written before all are valid
        let mut writes: Vec<(&str, u8, u32, Vec<u8>)> = Vec::new();
        for &(name, elements) in parameters {
            let (ext, elements) = self.element_writes(name, elements)?;
            writes.extend(elements.into_iter().map(|(addr, bytes)| (name, ext, addr, bytes)));
        }
        info!("Setting {} element(s) of {} calibration variable(s)", writes.len(), parameters.len());

        // The target refuses writes while the XCP access is on the default page
        self.xcp_client.restore_working_page().await?;

        // A modify group around more than one element
        let mut grouped = false;
        if writes.len() > 1 && !self.modify_groups_refused {
            match self.xcp_client.modify_begin().await {
                Ok(()) => grouped = true,
                Err(e) => {
                    warn!("The target refuses modify groups ({}), parameter elements are written one after the other", e);
                    self.modify_groups_refused = true;
                }
            }
        }
        let mut result = Ok(());
        for (name, ext, addr, bytes) in &writes {
            if let Err(e) = self.xcp_client.short_download(*addr, *ext, bytes).await {
                result = Err(format!("Failed to set value for '{}': {}", name, e));
                break;
            }
        }
        // The group is ended also after a failed write: what was written is applied, as without a group
        if grouped {
            if let Err(e) = self.xcp_client.modify_end().await {
                // Not known what the target applied
                self.xcp_client.invalidate_calibration_objects();
                if result.is_ok() {
                    result = Err(format!("Failed to end the modify group: {}", e));
                }
            }
        }
        result?;
        Ok(())
    }

    // The address extension, and the address and bytes of each element of a write, every element checked
    fn element_writes(&self, name: &str, elements: &[(usize, f64)]) -> crate::Result<(u8, Vec<(u32, Vec<u8>)>)> {
        let info = self.xcp_client.parameter_info(name).ok_or_else(|| format!("Calibration parameter '{}' not found", name))?;
        let Some(limits) = info.limits else {
            return Err(format!("'{}' is not a basic type value, it can not be written", name).into());
        };
        let count = info.dim[0].max(1) as usize * info.dim[1].max(1) as usize;
        let mut writes = Vec::with_capacity(elements.len());
        for &(index, value) in elements {
            if index >= count {
                return Err(format!("Failed to set '{}'[{}]: {} has {} elements", name, index, name, count).into());
            }
            // The element of a scalar is the scalar: its messages read as write_parameter's do
            let element = if count == 1 { format!("'{}'", name) } else { format!("'{}'[{}]", name, index) };
            if !value.is_finite() || !limits.contains(value) {
                return Err(format!("Failed to set value for {}: {} is outside the limits {} .. {}", element, value, limits.lower, limits.upper).into());
            }
            let raw = info
                .conversion
                .to_raw(value, info.a2l_type)
                .map_err(|e| format!("Failed to set value for {} to {}: {}", element, value, e))?;
            let bytes = info
                .a2l_type
                .encode(&raw)
                .ok_or_else(|| format!("Failed to set value for {}: values of type {} can not be written", element, info.a2l_type))?;
            writes.push((info.a2l_addr.addr.wrapping_add((index * info.a2l_type.size) as u32), bytes));
        }
        Ok((info.a2l_addr.ext, writes))
    }

    // Path of the file for calibration segment data, built from the ECU name if no file name is given
    fn parameter_file_path(&mut self, filename: &str) -> crate::Result<PathBuf> {
        let path = if filename.is_empty() {
            // No filename given, build HEX file path from ECU name
            // The extension is appended as text, the name may contain dots
            PathBuf::from(format!("{}.hex", self.ecu_name))
        } else {
            std::path::Path::new(filename).to_path_buf()
        };
        if !self.xcp_client.is_connected() {
            return Err(crate::Error::NotConnected);
        }
        Ok(path)
    }

    /// Upload the working page data of all calibration segments from the target and store it into a file (.hex or .bin)
    /// (Note: In XCP, Upload means from target to file, Download means from file to target)
    /// Returns the number of segments
    pub async fn upload_parameters(&mut self, filename: &str) -> crate::Result<usize> {
        let path = self.parameter_file_path(filename)?;
        // The context list of the target is the enum conversion table conv.contexts in the A2L file
        let contexts = std::fs::read_to_string(&self.a2l_path)
            .ok()
            .and_then(|a2l_text| bin_reader::parse_a2l_context_table(&a2l_text))
            .unwrap_or_default();
        if !contexts.is_empty() {
            info!("{} contexts found in A2L file {}", contexts.len(), self.a2l_path.display());
        }
        Ok(self.xcp_client.save_calibration_segments_to_file(&path, &contexts).await?)
    }

    /// Download the working page data of all calibration segments from a file (.hex or .bin) to the target
    /// Returns the number of segments which were in the file
    pub async fn download_parameters(&mut self, filename: &str) -> crate::Result<usize> {
        let path = self.parameter_file_path(filename)?;
        Ok(self.xcp_client.load_calibration_segments_from_file(&path).await?)
    }

    /// Reset all calibration parameters to their default values: the default page of each calibration segment is copied to its
    /// working page (COPY_CAL_PAGE), the EPK segment is left out. The XCP access of every segment must be on the working page.
    /// Returns the number of segments reset
    pub async fn reset_parameters(&mut self) -> crate::Result<usize> {
        if !self.xcp_client.is_connected() {
            return Err(crate::Error::NotConnected);
        }
        Ok(self.xcp_client.reset_calibration_segments().await?)
    }

    /// Names of the calibration parameters, sorted, which do not have their default value: the value on the working page of their calibration
    /// segment differs from the one on the reference page (default page), which reset_parameters copies to the working page. Compared
    /// byte by byte. changes are values which are not written yet, as for write_parameters: they are compared in place of the ones in
    /// the target.
    /// A parameter outside the calibration segments has no default value and is never in the list, nor is one which the target refuses
    /// to read, or any of a target without calibration pages. The first call in a connection reads all parameters from the target,
    /// see read_parameter, the following ones nothing. The default values are the same until the end of the connection, also after
    /// freeze_parameters
    pub async fn modified_parameters(&mut self, changes: &[(&str, &[(usize, f64)])]) -> crate::Result<Vec<String>> {
        if !self.xcp_client.is_connected() {
            return Err(crate::Error::NotConnected);
        }
        // Offset and bytes of the changes of a parameter
        let mut changed: HashMap<&str, Vec<(usize, Vec<u8>)>> = HashMap::new();
        for &(name, elements) in changes {
            let addr = self.xcp_client.parameter_info(name).map_or(0, |info| info.a2l_addr.addr);
            let (_, writes) = self.element_writes(name, elements)?;
            let offsets = writes.into_iter().map(|(element, bytes)| (element.wrapping_sub(addr) as usize, bytes));
            changed.entry(name).or_default().extend(offsets);
        }
        let mut modified = Vec::new();
        for handle in self.xcp_client.create_segment_calibration_objects().await? {
            let object = self.xcp_client.get_calibration_object(handle);
            let is_modified = match changed.get(object.get_name()) {
                Some(changes) => object.is_modified_with(changes),
                None => object.is_modified(),
            };
            if is_modified {
                modified.push(object.get_name().to_string());
            }
        }
        modified.sort();
        Ok(modified)
    }

    /// The target can store its calibration parameters permanently, valid when connected
    /// An XCPlite application says so if it was built with persistence, whether it was started with it shows freeze_parameters
    pub fn can_freeze(&self) -> bool {
        self.xcp_client.freeze_supported()
    }

    /// Make the present values of all calibration parameters the default values: the target stores the working pages of its
    /// calibration segments permanently, the EPK segment is left out. They are the default values from the next start of the target
    /// on, until then modified_parameters and reset_parameters use the old ones. The application must use the working page of
    /// every segment. Returns the number of segments stored
    pub async fn freeze_parameters(&mut self) -> crate::Result<usize> {
        if !self.xcp_client.is_connected() {
            return Err(crate::Error::NotConnected);
        }
        Ok(self.xcp_client.freeze_calibration_segments().await?)
    }

    //------------------------------------------------------------------------
    // Measurement

    /// Names of the measurable objects matching a regular expression
    pub fn find_measurements(&self, pattern: &str) -> Vec<String> {
        self.xcp_client.find_measurements(pattern)
    }

    /// Description of a measurable object as data, None if it can not be measured
    pub fn measurement_info(&self, name: &str) -> Option<XcpMeasurementInfo> {
        self.xcp_client.measurement_info(name)
    }

    /// Description of a measurable object: name, address, event and type, None if it can not be measured
    pub fn describe_measurement(&self, name: &str) -> Option<String> {
        self.xcp_client.describe_measurement(name)
    }

    /// Start a measurement of the signals with the given names, without output files
    /// Returns the store which gets the measured values: the last value of each signal and the statistics of a time window
    /// A name which is not a signal of the A2L file is an error
    pub async fn start_measurement(&mut self, names: &[impl AsRef<str>]) -> crate::Result<ValueStore> {
        let list: Vec<String> = names.iter().map(|name| name.as_ref().to_string()).collect();
        if let Some(name) = list.iter().find(|name| self.xcp_client.measurement_info(name).is_none()) {
            return Err(crate::Error::UnknownName(name.clone()));
        }
        let values = ValueStore::new();
        self.start_measurement_with(list, &MeasurementOptions::default(), vec![Box::new(values.writer())]).await?;
        Ok(values)
    }

    /// Start a measurement of the signals with the given names, with output files, console output and own writers
    /// Names which are not signals of the A2L file are skipped, it is an error if nothing is left to measure
    /// writers get the measurement data in addition to the outputs of the options
    pub async fn start_measurement_with(&mut self, list: Vec<String>, options: &MeasurementOptions, writers: Vec<Box<dyn DaqWriter>>) -> crate::Result<()> {
        // Trace signals for a Perfetto trace
        let (list, contexts, trace_signals) = if options.perfetto.is_empty() {
            (list, Vec::new(), Vec::new())
        } else {
            add_trace_signals(&self.xcp_client, &options.trace_auto, list)
        };
        if list.is_empty() {
            return Err(crate::Error::NothingToMeasure);
        }

        // Create measurement objects for all names in the list
        // Multi dimensional objects not supported yet
        info!("===============================================================");
        info!("Measurement list:");
        for name in &list {
            if let Some(o) = self.xcp_client.create_measurement_object(name) {
                info!(r#"  {}: {}"#, o.0, name);
            }
        }
        if self.xcp_client.measurement_object_count() == 0 {
            return Err(crate::Error::NothingToMeasure);
        }

        // Measurement data output
        // The files created here are deleted, when the measurement is not started
        let new_files: Vec<&str> = [&options.csv, &options.mdf, &options.mcap, &options.perfetto]
            .into_iter()
            .filter(|file| !file.is_empty() && !Path::new(file.as_str()).exists())
            .map(String::as_str)
            .collect();
        let mut all_writers = match create_daq_writers(options, &self.ecu_name, &contexts, &trace_signals) {
            Ok(writers) => writers,
            Err(e) => {
                self.xcp_client.abort_measurement(false);
                remove_files(&new_files);
                return Err(e);
            }
        };
        all_writers.extend(writers);
        if let Some(daq_decoder) = &self.daq_decoder {
            daq_decoder.lock().set_writers(all_writers);
        }

        // Measure
        // 32 bit DAQ timestamp will overflow after 4.2s
        self.measurement_start = Some(tokio::time::Instant::now());
        if let Err(e) = self.xcp_client.start_measurement().await {
            // Not started: the measurement objects and the writers are not kept for the next measurement
            self.measurement_start = None;
            self.xcp_client.abort_measurement(false);
            if let Some(daq_decoder) = &self.daq_decoder {
                daq_decoder.lock().set_writers(Vec::new()); // Closes the files
            }
            remove_files(&new_files);
            return Err(e.into());
        }
        Ok(())
    }

    /// A measurement is running
    pub fn is_measuring(&self) -> bool {
        self.measurement_start.is_some()
    }

    /// Statistics of the running measurement so far, None if no measurement is running
    pub fn measurement_progress(&self) -> Option<MeasurementSummary> {
        let elapsed_us = self.measurement_start?.elapsed().as_micros();
        self.measurement_summary(elapsed_us)
    }

    /// How long the receive task stood still in the running measurement, if it did for 2 s or more: DAQ packets may be lost, their number
    /// and the timestamps may be wrong. A critical error, the application should stop the measurement. None if no measurement is running
    pub fn measurement_stall(&self) -> Option<std::time::Duration> {
        self.measurement_start?;
        self.daq_decoder.as_ref()?.lock().stall()
    }

    /// Number of signals and DAQ lists of the running measurement, (0, 0) if no measurement is running
    /// From the DAQ layout, not from a writer: a writer without VLSD support is stopped at the start of a VLSD measurement
    pub fn measurement_counts(&self) -> (usize, usize) {
        match (&self.measurement_start, &self.daq_decoder) {
            (Some(_), Some(daq_decoder)) => daq_decoder.lock().counts(),
            _ => (0, 0),
        }
    }

    // Statistics from the DAQ decoder
    fn measurement_summary(&self, elapsed_us: u128) -> Option<MeasurementSummary> {
        self.daq_decoder.as_ref().map(|daq_decoder| {
            let daq_decoder = daq_decoder.lock();
            MeasurementSummary {
                elapsed_us,
                event_count: daq_decoder.get_event_count(),
                byte_count: daq_decoder.get_byte_count(),
                packet_count: daq_decoder.get_packet_count(),
                lost_count: daq_decoder.get_lost_count(),
                dropped_count: daq_decoder.get_dropped_count(),
            }
        })
    }

    /// Complete the running measurement locally, without commands to the XCP server, for a connection which is lost
    /// The output files are completed
    pub fn abort_measurement(&mut self) {
        if self.measurement_start.take().is_some() {
            self.xcp_client.abort_measurement(true);
        }
    }

    /// Stop the measurement, complete the output files
    /// Returns the statistics of the measurement
    /// The output files are completed also when the stop command fails
    pub async fn stop_measurement(&mut self) -> crate::Result<Option<MeasurementSummary>> {
        let result = self.xcp_client.stop_measurement().await;
        let elapsed_us = self.measurement_start.take().map(|t| t.elapsed().as_micros()).unwrap_or(0);
        result?;
        Ok(self.measurement_summary(elapsed_us))
    }
}

//------------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_values() {
        assert_eq!(format_values(&[A2lValue::Float(17.5)], "Volt"), "17.5 Volt");
        assert_eq!(format_values(&[A2lValue::Label("RUNNING".to_string())], "0:IDLE,1:RUNNING"), "RUNNING");
        let array: Vec<A2lValue> = (0..32).map(A2lValue::Unsigned).collect();
        assert_eq!(format_values(&array[..3], ""), "[0 1 2]");
        assert_eq!(format_values(&array, ""), "[0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 ...] (16 of 32 elements)");
    }

    #[test]
    fn test_format_rows() {
        let map: Vec<A2lValue> = (0..6).map(A2lValue::Unsigned).collect();
        assert_eq!(format_rows(&map, 3), ["[0 1 2]", "[3 4 5]"]);
        assert_eq!(format_rows(&map[..2], 1), ["[0]", "[1]"]);
        let large: Vec<A2lValue> = (0..20 * 32).map(A2lValue::Unsigned).collect();
        let rows = format_rows(&large, 20);
        assert_eq!(rows.len(), 17);
        assert_eq!(rows[1], "[20 21 22 23 24 25 26 27 28 29 30 31 32 33 34 35 ...] (16 of 20 elements)");
        assert_eq!(rows[16], "... (16 of 32 rows)");
    }

    // The output files of a measurement which was not started are deleted, a missing file is no error
    #[test]
    fn test_remove_files() {
        let file = std::env::temp_dir().join(format!("xcpclient_test_remove_files_{}.mf4", std::process::id()));
        std::fs::write(&file, b"").unwrap();
        let name = file.to_str().unwrap();
        remove_files(&[name, "no_such_file.mcap"]);
        assert!(!file.exists());
    }

    // A number of any type is a parameter value, integers keep their value exactly
    #[test]
    fn test_parameter_value() {
        assert_eq!(ParameterValue::from(512u16), ParameterValue::Unsigned(512));
        assert_eq!(ParameterValue::from(-5i8), ParameterValue::Signed(-5));
        assert_eq!(ParameterValue::from(0.5f32), ParameterValue::Float(0.5));
        assert_eq!(ParameterValue::from(u64::MAX), ParameterValue::Unsigned(u64::MAX));

        assert_eq!(ParameterValue::Unsigned(1024).as_f64(), 1024.0);
        assert_eq!(ParameterValue::Signed(-3).as_f64(), -3.0);
        assert_eq!(ParameterValue::Float(0.25).as_f64(), 0.25);

        assert_eq!(ParameterValue::Unsigned(1024).to_string(), "1024");
        assert_eq!(ParameterValue::Signed(-3).to_string(), "-3");
        assert_eq!(ParameterValue::Float(0.25).to_string(), "0.25");
    }

    // A measurement is not started with an unknown name or with nothing to measure, both are errors
    #[tokio::test]
    async fn test_start_measurement_errors() {
        let mut session = Session::new(TransportProtocol::Udp, "127.0.0.1:5555".parse().unwrap());
        let e = session.start_measurement(&["nosuch"]).await.err().unwrap();
        assert!(matches!(e, crate::Error::UnknownName(name) if name == "nosuch"));
        let e = session.start_measurement_with(Vec::new(), &MeasurementOptions::default(), Vec::new()).await.unwrap_err();
        assert!(matches!(e, crate::Error::NothingToMeasure));
        assert!(!session.is_measuring());
    }

    // The reset of the parameters needs a connection
    #[tokio::test]
    async fn test_reset_parameters_not_connected() {
        let mut session = Session::new(TransportProtocol::Udp, "127.0.0.1:5555".parse().unwrap());
        assert!(matches!(session.reset_parameters().await, Err(crate::Error::NotConnected)));
    }

    // Both need a connection
    #[tokio::test]
    async fn test_modified_and_freeze_not_connected() {
        let mut session = Session::new(TransportProtocol::Udp, "127.0.0.1:5555".parse().unwrap());
        assert!(matches!(session.modified_parameters(&[]).await, Err(crate::Error::NotConnected)));
        assert!(matches!(session.freeze_parameters().await, Err(crate::Error::NotConnected)));
        assert!(!session.can_freeze());
    }
}
