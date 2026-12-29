//! XCP on Ethernet client for targets running XCPlite.
//!
//! Connect to a target, read and write calibration parameters,
//! measure signals into MDF, MCAP, CSV or Perfetto files and create
//! A2L files from ELF files. The command line tool `xcpclient` is
//! built on this library.
//!
//! ```no_run
//! use xcpclient::{Session, TransportProtocol, parse_dest_addr};
//!
//! #[tokio::main]
//! async fn main() -> xcpclient::Result<()> {
//!     let mut session = Session::new(TransportProtocol::Udp, parse_dest_addr("127.0.0.1", 5555)?);
//!     session.connect().await?;
//!     session.upload_a2l().await?;
//!
//!     // Read and write a calibration parameter
//!     let parameter = session.read_parameter("params.counter_max").await?;
//!     println!("counter_max = {:?}", parameter.value);
//!     session.write_parameter("params.counter_max", 500).await?;
//!
//!     // Measure a signal for a second
//!     let values = session.start_measurement(&["counter"]).await?;
//!     tokio::time::sleep(std::time::Duration::from_secs(1)).await;
//!     println!("counter = {:?}", values.last_value("counter"));
//!     session.stop_measurement().await?;
//!
//!     session.disconnect().await
//! }
//! ```
//!
//! Cargo features: `cli` (default) builds the command line tool,
//! `mcp` (not default) adds its MCP server mode. A program which uses
//! the library needs neither: `default-features = false`.
//!
//! The library reports through its results and the `log` crate. It
//! writes to stdout only on request: [`A2lOptions::verbose`] and
//! [`MeasurementOptions::console`].
//!
//! The library and the command line tool have one version. Until
//! xcpclient is published on crates.io, the library API may change with
//! any version; after that, a breaking change of the library or of the
//! command line raises the major version.

#![warn(missing_docs)]

/// The version of xcpclient, library and command line tool
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// The error type of the library
mod error;
pub use error::{Error, Result};

// XCP client, ELF/DWARF reader, XCPlite persistence file reader
mod bin_reader;
mod elf_reader;
pub mod xcp_client;

// Correction of the event ids and calibration segment numbers of an A2L file
mod a2l_fix;

// Measurement data output

/// Prints measurement data to the console
pub mod console_writer;
/// Writes measurement data to a CSV file
pub mod csv_writer;
/// The interface of the measurement data writers: [`DaqWriter`], the layout of the data and a sample
pub mod daq_writer;
/// Writes measurement data to an MCAP file
pub mod mcap_writer;
/// Writes measurement data to an ASAM MDF 4.1 file
pub mod mdf_writer;
/// Writes measurement data to a trace file for Perfetto
pub mod perfetto_writer;
/// The current values of a running measurement: last samples and window statistics
pub mod value_writer;

// A session with an XCP server: the steps xcpclient is made of
mod session;
pub use session::{
    A2lInfo, A2lOptions, A2lSource, DEFAULT_MAX_STRUCT_ARRAY, DefaultEvent, EpkCheck, MeasurementOptions, MeasurementSummary, ParameterInfo, ParameterValue, Session, TargetInfo,
    a2l_file_path, format_rows, format_values, parse_dest_addr,
};

// The types of other modules a Session method takes or returns
pub use daq_writer::DaqWriter;
pub use value_writer::ValueStore;
pub use xcp_client::set_udp_recv_buffer_size;
pub use xcp_client::{A2lConversion, A2lLimits, A2lType, A2lTypeEncoding, A2lValue, TransportProtocol, XcpAxis, XcpMeasurementInfo, XcpParameterInfo, XcpTextDecoder};

// The registry, its types appear in xcp_client
pub use xcp_registry;
