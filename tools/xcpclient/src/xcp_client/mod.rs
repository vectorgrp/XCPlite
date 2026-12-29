//! Low level XCP client: XCP commands, calibration and measurement objects, DAQ setup and decoding.
//!
//! [`Session`](crate::Session) is built on it and is the level to use. This module changes more often.

//--------------------------------------------------------------------------------------------------------------------------------------------------
// Module xcp_client
// Simplified, quick and dirty implementation of an UDP XCP client for integration testing

#![allow(dead_code)] // because of all the unused XCP definitions

#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};

use parking_lot::Mutex;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::time::Duration;

// The constants and command names of the XCP specification have no doc comment each
#[allow(missing_docs)]
pub mod xcp;
use xcp::*;

mod types;
pub use types::*;

mod decoder;
pub use decoder::*;

mod a2l;
pub use a2l::provide_aml;
mod cal;
pub use cal::{XcpAxis, XcpParameterInfo};
mod daq;
pub use daq::XcpMeasurementInfo;
use daq::{is_calibration_type, is_characteristic, is_struct_array};
mod protocol;
mod transport;
pub use transport::set_udp_recv_buffer_size;

//--------------------------------------------------------------------------------------------------------------------------------------------------
// XCP Parameters

pub(crate) const CMD_TIMEOUT: Duration = Duration::from_secs(3);

/// Error for an XCP server which xcpclient does not support
/// xcpclient is a test client for XCPlite, protocol settings other than those of XCPlite are rejected
pub(crate) fn unsupported_server(reason: &str) -> Box<dyn std::error::Error> {
    format!("XCP server not supported by xcpclient: {}", reason).into()
}

//--------------------------------------------------------------------------------------------------------------------------------------------------
// Type to control the receive task sent over the receive task control channel

#[derive(Debug, Copy, Clone)]
pub(crate) struct XcpTaskControl {
    running: bool,
    connected: bool,
}

impl XcpTaskControl {
    #[allow(clippy::new_without_default)]
    pub fn new() -> XcpTaskControl {
        XcpTaskControl { running: false, connected: false }
    }
}

//--------------------------------------------------------------------------------------------------------------------------------------------------
// Information about the XCP server, from the CONNECT, GET_VERSION, GET_COMM_MODE_INFO, GET_DAQ_PROCESSOR_INFO and GET_PAG_PROCESSOR_INFO commands

/// Properties of the XCP server, read at connect
#[derive(Debug, Clone, Copy)]
pub struct XcpConnectInfo {
    /// Resources of the XCP server, bits: 0x01 CAL, 0x04 DAQ, 0x08 STIM, 0x10 PGM
    pub resources: u8,
    /// COMM_MODE_BASIC of the CONNECT response
    pub comm_mode_basic: u8,
    /// COMM_MODE_OPTIONAL of the GET_COMM_MODE_INFO response
    pub comm_mode_optional: u8,
    /// MAX_CTO, the maximum size of a command packet
    pub max_cto_size: u8,
    /// MAX_DTO, the maximum size of a data packet
    pub max_dto_size: u16,
    /// Version of the protocol layer, major version in the high byte
    pub protocol_version: u16,
    /// Version of the transport layer, major version in the high byte
    pub transport_layer_version: u16,
    /// Version of the XCP driver of the target
    pub driver_version: u8,
    /// Number of calibration segments, 0 if the XCP server does not report them
    pub max_segments: u8,
    /// Number of events
    pub max_events: u16,
    /// The XCP server can freeze calibration segments
    pub freeze_supported: bool,
}

impl std::fmt::Display for XcpConnectInfo {
    /// One line: protocol version, packet sizes and resources
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "protocol {}.{}, MAX_CTO {}, MAX_DTO {}, resources",
            self.protocol_version >> 8,
            self.protocol_version & 0xFF,
            self.max_cto_size,
            self.max_dto_size
        )?;
        for (bit, name) in [(0x01, "CAL"), (0x04, "DAQ"), (0x08, "STIM"), (0x10, "PGM")] {
            if self.resources & bit != 0 {
                write!(f, " {}", name)?;
            }
        }
        Ok(())
    }
}

//--------------------------------------------------------------------------------------------------------------------------------------------------
// Socket abstraction for UDP and TCP

#[derive(Debug)]
enum XcpSocket {
    Udp(Arc<UdpSocket>),
    Tcp(Arc<TcpStream>),
}

impl XcpSocket {
    async fn send_to(&self, buf: &[u8], addr: SocketAddr) -> Result<usize, std::io::Error> {
        match self {
            XcpSocket::Udp(udp_socket) => {
                // On macOS, sendto() on a UDP socket returns EHOSTUNREACH immediately when
                // the ARP cache is empty, instead of queuing the packet like Linux does.
                // Retry with backoff to allow ARP resolution to complete.
                let mut delay_ms = 50u64;
                loop {
                    match udp_socket.send_to(buf, addr).await {
                        Ok(n) => return Ok(n),
                        Err(e) if e.kind() == std::io::ErrorKind::HostUnreachable && delay_ms <= 400 => {
                            debug!("send_to: EHOSTUNREACH, retrying after {}ms (ARP not yet resolved)", delay_ms);
                            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                            delay_ms *= 2;
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
            XcpSocket::Tcp(tcp_stream) => {
                // But for now, let's revert to the working approach:
                let mut pos = 0;
                while pos < buf.len() {
                    match tcp_stream.try_write(&buf[pos..]) {
                        Ok(0) => return Err(std::io::Error::new(std::io::ErrorKind::WriteZero, "write zero bytes")),
                        Ok(n) => pos += n,
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            tcp_stream.writable().await?;
                        }
                        Err(e) => return Err(e),
                    }
                }
                Ok(buf.len())
            }
        }
    }
}

//--------------------------------------------------------------------------------------------------------------------------------------------------
//--------------------------------------------------------------------------------------------------------------------------------------------------
//--------------------------------------------------------------------------------------------------------------------------------------------------
// XcpClient

/// Transport protocol of XCP on Ethernet
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportProtocol {
    /// XCP on UDP
    Udp,
    /// XCP on TCP
    Tcp,
}

impl TransportProtocol {
    /// Protocol name as it is written to an A2L file: "UDP" or "TCP"
    pub fn as_str(self) -> &'static str {
        match self {
            TransportProtocol::Udp => "UDP",
            TransportProtocol::Tcp => "TCP",
        }
    }
}

impl std::fmt::Display for TransportProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// XCP client
pub struct XcpClient {
    protocol: TransportProtocol,
    bind_addr: SocketAddr,
    dest_addr: SocketAddr,

    // Information from the CONNECT, GET_COMM_MODE_INFO, GET_DAQ_PROCESSOR_INFO and GET_PAG_PROCESSOR_INFO commands
    resources: u8,
    comm_mode_basic: u8,
    max_cto_size: u8,
    max_dto_size: u16,
    protocol_version: u16,
    transport_layer_version: u16,
    comm_mode_optional: u8,
    driver_version: u8,
    max_segments: u8,
    freeze_supported: bool,
    max_events: u16,

    registry: Option<xcp_registry::Registry>,

    timestamp_resolution_ns: u64,
    daq_header_size: u8,
    max_odt_entry_size: u8, // Maximum size of an ODT entry (signal) in bytes, from GET_DAQ_RESOLUTION_INFO

    socket: Option<XcpSocket>,
    receive_task: Option<tokio::task::JoinHandle<()>>,
    rx_cmd_resp: Option<mpsc::Receiver<Vec<u8>>>,
    tx_task_control: Option<mpsc::Sender<XcpTaskControl>>,
    task_control: XcpTaskControl,
    daq_decoder: Option<Arc<Mutex<dyn XcpDaqDecoder>>>,
    ctr: u16,
    cmd_send_time: Option<tokio::time::Instant>, // Local time directly before the last command was sent

    calibration_object_list: Vec<XcpClientCalibrationObject>,
    calibration_object_index: HashMap<String, usize>, // Name to index in calibration_object_list
    no_calibration_pages: bool,                       // The XCP server answered SET_CAL_PAGE with ERR_CMD_UNKNOWN
    default_page_access: bool,                        // The XCP access may be on the default page: set before it is switched there, cleared when it is back
    measurement_object_list: Vec<XcpClientMeasurementObject>,

    // Event id used for the DAQ measurement of objects without a fixed event (global variables), None: such objects can not be measured
    default_event: Option<u16>,

    // The XCP server supports WRITE_DAQ_MULTIPLE, false after it answered ERR_CMD_UNKNOWN, WRITE_DAQ is used then
    write_daq_multiple: bool,
}

impl XcpClient {
    //------------------------------------------------------------------------
    // new
    //
    /// Create a client, not connected
    #[allow(clippy::type_complexity)]
    pub fn new(protocol: TransportProtocol, dest_addr: SocketAddr, bind_addr: SocketAddr) -> XcpClient {
        XcpClient {
            protocol,
            bind_addr,
            dest_addr,
            socket: None,
            receive_task: None,
            rx_cmd_resp: None,
            tx_task_control: None,
            task_control: XcpTaskControl::new(),
            daq_decoder: None,
            ctr: 0,
            cmd_send_time: None,
            resources: 0,
            comm_mode_basic: 0,
            comm_mode_optional: 0,
            driver_version: 0,
            max_cto_size: 0,
            max_dto_size: 0,
            max_segments: 0,
            max_events: 0,
            freeze_supported: false,
            protocol_version: 0,
            transport_layer_version: 0,
            timestamp_resolution_ns: 1,
            daq_header_size: 4,
            max_odt_entry_size: 255,
            registry: None,
            calibration_object_list: Vec::new(),
            calibration_object_index: HashMap::new(),
            no_calibration_pages: false,
            default_page_access: false,
            measurement_object_list: Vec::new(),
            default_event: None,
            write_daq_multiple: true,
        }
    }

    /// Set the local address of the UDP socket, before the connect
    pub fn set_bind_addr(&mut self, bind_addr: SocketAddr) {
        self.bind_addr = bind_addr;
    }

    /// Set the event id used for the DAQ measurement of objects without a fixed event (global variables)
    pub fn set_default_event(&mut self, event: Option<u16>) {
        self.default_event = event;
    }

    /// Set the registry with the measurement and calibration objects of the target
    pub fn set_registry(&mut self, registry: xcp_registry::Registry) {
        self.registry = Some(registry);
        self.invalidate_calibration_objects();
    }

    /// Local time taken directly before the last command was sent to the socket
    /// Used to pair a GET_DAQ_CLOCK response with the local time of transmission
    pub fn last_command_send_time(&self) -> Option<tokio::time::Instant> {
        self.cmd_send_time
    }

    //------------------------------------------------------------------------
    // Information from the XCP server, valid after connect

    /// Information about the XCP server, valid after connect
    pub fn connect_info(&self) -> XcpConnectInfo {
        XcpConnectInfo {
            resources: self.resources,
            comm_mode_basic: self.comm_mode_basic,
            comm_mode_optional: self.comm_mode_optional,
            max_cto_size: self.max_cto_size,
            max_dto_size: self.max_dto_size,
            protocol_version: self.protocol_version,
            transport_layer_version: self.transport_layer_version,
            driver_version: self.driver_version,
            max_segments: self.max_segments,
            max_events: self.max_events,
            freeze_supported: self.freeze_supported,
        }
    }

    /// COMM_MODE_BASIC from CONNECT (byte order, address granularity, block modes)
    pub fn comm_mode_basic(&self) -> u8 {
        self.comm_mode_basic
    }

    /// Number of events from GET_DAQ_PROCESSOR_INFO, 0 if the server does not support event information
    pub fn max_events(&self) -> u16 {
        self.max_events
    }

    /// Number of calibration segments from GET_PAG_PROCESSOR_INFO, 0 if the server does not support segment information
    pub fn max_segments(&self) -> u8 {
        self.max_segments
    }

    /// The server can store the calibration segments permanently (GET_PAG_PROCESSOR_INFO), see freeze_calibration_segments
    pub fn freeze_supported(&self) -> bool {
        self.freeze_supported
    }

    /// Log the XCP protocol information obtained from the server
    pub fn log_connect_info(&self) {
        log::info!("XCP Protocol Information:");
        log::info!("  XCP MAX_CTO = {}", self.max_cto_size);
        log::info!("  XCP MAX_DTO = {}", self.max_dto_size);
        log::info!(
            "  XCP RESOURCES = 0x{:02X} {} {} {} {}",
            self.resources,
            if (self.resources & 0x01) != 0 { "CAL" } else { "" },
            if (self.resources & 0x04) != 0 { "DAQ" } else { "" },
            if (self.resources & 0x10) != 0 { "PGM" } else { "" },
            if (self.resources & 0x40) != 0 { "STM" } else { "" }
        );
        log::info!("  XCP COMM_MODE_BASIC = 0x{:02X}", self.comm_mode_basic);
        log::info!("  XCP COMM_MODE_OPTIONAL = 0x{:02X}", self.comm_mode_optional);
        log::info!("  XCP PROTOCOL_VERSION = 0x{:04X}", self.protocol_version);
        log::info!("  XCP TRANSPORT_LAYER_VERSION = 0x{:04X}", self.transport_layer_version);
        log::info!("  XCP DRIVER_VERSION = 0x{:02X}", self.driver_version);
        log::info!("  XCP MAX_SEGMENTS = {}", self.max_segments);
        log::info!("  XCP FREEZE_SUPPORTED = {}", self.freeze_supported);
        log::info!("  XCP MAX_EVENTS = {}", self.max_events);
    }
}
