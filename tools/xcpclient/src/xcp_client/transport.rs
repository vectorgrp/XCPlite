//--------------------------------------------------------------------------------------------------------------------------------------------------
// transport.rs — Socket I/O, receive task, command/response, connect/disconnect, get_id

#![allow(dead_code)]

#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};

use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;

use parking_lot::Mutex;
use tokio::net::{TcpStream, UdpSocket};
use tokio::select;
use tokio::sync::mpsc::{Receiver, Sender};
use tokio::time::timeout;

use super::*;

// Requested receive buffer size of the UDP socket
// The system default is small (Linux net.core.rmem_default 208 KB, macOS net.inet.udp.recvspace 768 KB), a full buffer drops whole datagrams
// With MTU 8000 a datagram carries up to about 400 DAQ packets, 8 MB buffer about 100 ms of data at 80 MB/s
const UDP_RECV_BUFFER_SIZE: usize = 8 * 1024 * 1024;
static UDP_RECV_BUFFER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(UDP_RECV_BUFFER_SIZE);

/// The receive buffer the UDP socket of the next connect asks for, in bytes (default 8 MiB, at least 256 KiB)
pub fn set_udp_recv_buffer_size(bytes: usize) {
    UDP_RECV_BUFFER.store(bytes.max(UDP_RECV_BUFFER_SIZE_MIN), std::sync::atomic::Ordering::Relaxed);
}
const UDP_RECV_BUFFER_SIZE_MIN: usize = 256 * 1024;

// While DAQ runs, the receive task calls the DAQ decoder's tick this often, also when no packet arrives (XcpDaqDecoder::tick)
const DAQ_TICK: std::time::Duration = std::time::Duration::from_millis(10);

// A command for the DAQ clock refused by the XCP server, both are optional in XCP. Other errors (timeout) stay as they are
fn clock_required(command: &str, e: Box<dyn Error>) -> Box<dyn Error> {
    match e.downcast_ref::<XcpError>().map(|e| e.get_error_code()) {
        Some(CRC_CMD_UNKNOWN | CRC_CMD_SYNTAX | CRC_OUT_OF_RANGE) => unsupported_server(&format!("{command} with the extended format is required ({e})")),
        _ => e,
    }
}

/// Minimum length of the positive response to a command, as far as the client reads the response without checking its length
fn min_response_len(cmd_bytes: &[u8]) -> usize {
    match cmd_bytes[4] {
        CC_CONNECT | CC_GET_COMM_MODE_INFO | CC_GET_ID | CC_GET_SEGMENT_INFO => 8,
        CC_GET_VERSION => 6,
        CC_GET_CAL_PAGE | CC_GET_DAQ_EVENT_INFO | CC_GET_DAQ_CLOCK => 4,
        CC_GET_PAG_PROCESSOR_INFO => 3,
        // The number of data bytes requested with the command
        CC_UPLOAD | CC_SHORT_UPLOAD => 1 + cmd_bytes.get(5).copied().unwrap_or(0) as usize,
        _ => 1,
    }
}

// Set the largest possible receive buffer size of the UDP socket, up to UDP_RECV_BUFFER (set_udp_recv_buffer_size)
// macOS rejects sizes above kern.ipc.maxsockbuf, so the size is halved until it is accepted
// Linux silently limits it to net.core.rmem_max and reports twice the effective size
fn set_socket_recv_buffer(socket: &UdpSocket) {
    let requested = UDP_RECV_BUFFER.load(std::sync::atomic::Ordering::Relaxed);
    let sock = socket2::SockRef::from(socket);
    let default_size = sock.recv_buffer_size().unwrap_or(0);
    let mut size = requested;
    while size >= UDP_RECV_BUFFER_SIZE_MIN {
        if sock.set_recv_buffer_size(size).is_ok() {
            break;
        }
        size /= 2;
    }
    let actual_size = sock.recv_buffer_size().unwrap_or(0);
    if actual_size < requested {
        let limit = if cfg!(target_os = "linux") { " (limited by net.core.rmem_max)" } else { "" };
        warn!(
            "UDP receive buffer size set to {} KB{} (default {} KB, requested {} KB), DAQ packets may be lost at high data rates",
            actual_size / 1024,
            limit,
            default_size / 1024,
            requested / 1024
        );
    } else {
        info!("UDP receive buffer size set to {} KB (default {} KB)", actual_size / 1024, default_size / 1024);
    }
}

impl XcpClient {
    //------------------------------------------------------------------------
    // TCP progress is kept by the receive task across select! iterations.
    async fn read_tcp_buffer(stream: &TcpStream, buf: &mut [u8], bytes_read: &mut usize) -> std::io::Result<()> {
        while *bytes_read < buf.len() {
            stream.readable().await?;
            match stream.try_read(&mut buf[*bytes_read..]) {
                Ok(0) => return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "Connection closed")),
                Ok(n) => *bytes_read += n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    async fn socket_receive(socket: &XcpSocket, buf: &mut [u8], tcp_bytes_read: &mut usize) -> Result<(usize, Option<SocketAddr>), std::io::Error> {
        match socket {
            XcpSocket::Udp(udp_socket) => udp_socket.recv_from(buf).await.map(|(size, addr)| (size, Some(addr))),
            XcpSocket::Tcp(tcp_stream) => {
                Self::read_tcp_buffer(tcp_stream, &mut buf[..4], tcp_bytes_read).await?;

                let len = u16::from_le_bytes([buf[0], buf[1]]) as usize;
                if len == 0 || len > buf.len() - 4 {
                    return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("Invalid XCP header length: {}", len)));
                }
                let size = len + 4;
                Self::read_tcp_buffer(tcp_stream, &mut buf[..size], tcp_bytes_read).await?;
                *tcp_bytes_read = 0;
                Ok((size, None))
            }
        }
    }

    //------------------------------------------------------------------------
    // receiver task
    // Handle incoming data from XCP server
    async fn receive_task(
        socket: XcpSocket,
        tx_resp: Sender<Vec<u8>>,
        mut rx_daq_decoder: Receiver<XcpTaskControl>,
        decode_serv_text: impl XcpTextDecoder,
        decode_daq: Arc<Mutex<impl XcpDaqDecoder>>,
    ) -> Result<(), Box<dyn Error>> {
        let mut ctr_last: u16 = 0;
        let mut ctr_first: bool = true;
        let mut ctr_lost: u32 = 0;

        let mut buf: [u8; 8000] = [0; 8000];
        let mut tcp_bytes_read = 0;
        let mut task_control: Option<XcpTaskControl> = None;
        let mut ticker = tokio::time::interval(DAQ_TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            let daq_running = task_control.as_ref().is_some_and(|c| c.running);
            select! {

                // The tick of the DAQ decoder, while DAQ runs
                _ = ticker.tick(), if daq_running => {
                    decode_daq.lock().tick();
                }

                // Handle the data from rx_daq_decoder
                res = rx_daq_decoder.recv() => {
                    match res {
                        Some(c) => {
                            debug!("receive_task: task control status changed: connected={} running={}", c.connected, c.running);

                            // Disconnect
                            if !c.connected { // Handle the data from rx_daq_decoder
                                debug!("receive_task: stop, disconnect");
                                return Ok(());
                            }

                            // Start DAQ
                            if c.running {
                                debug!("receive_task: start DAQ");
                                ctr_first = true;
                                ctr_last = 0;
                                ctr_lost = 0;

                            }

                            task_control = Some(c);
                        }
                        None => { // The sender has been dropped
                            debug!("receive_task: stop, channel closed");
                            return Ok(());
                        }
                    }
                } // rx_daq_decoder.recv

                // Handle the data from socket
                res = Self::socket_receive(&socket, &mut buf, &mut tcp_bytes_read) => {
                    trace!("receive_task: socket receive res={:?}, buf={:?}", res, buf[..12].to_vec());
                    match res {
                        Ok((size, _addr)) => {
                            // Handle the data from recv_from/read
                            if size == 0 {
                                warn!("receive_task: stop, socket closed");
                                return Ok(());
                            }
                            let mut i: usize = 0;
                            while i < size {
                                // Decode the next transport layer message header in the packet
                                if size - i < 5 {
                                    error!("receive_task: stop, corrupt packet received, size {} too small for header", size);
                                    return Err(Box::new(XcpError::new(ERROR_TL_HEADER,0)) as Box<dyn Error>);
                                }
                                let len = buf[i] as usize + ((buf[i + 1] as usize) << 8);
                                if len > size - i - 4 || len == 0 { // Corrupt packet received, not enough data received or no content
                                    error!("receive_task: stop, corrupt packet received, invalid length {} in header, size={}", len, size   );
                                    return Err(Box::new(XcpError::new(ERROR_TL_HEADER,0)) as Box<dyn Error>);
                                }
                                // Transport layer counter, incremented by the server for each message, including the messages it lost in its transmit queue
                                // A gap is the number of messages lost in the server transmit queue or on the way (for example dropped by a full UDP receive buffer)
                                // The 16 bit counter can not detect a gap of 65536 or more messages
                                let ctr = buf[i + 2] as u16 + ((buf[i + 3] as u16) << 8);
                                if ctr_first {
                                    ctr_first = false;
                                } else if ctr != ctr_last.wrapping_add(1) {
                                    ctr_lost += ctr.wrapping_sub(ctr_last).wrapping_sub(1) as u32;
                                }
                                ctr_last = ctr;
                                let pid = buf[i + 4];
                                trace!("RX: i = {}, len = {}, pid = {}", i, len, pid,);
                                match pid {
                                    0xFF => {
                                        // Command response
                                        let response = &buf[(i + 4)..(i + 4 + len)];
                                        trace!("receive_task: XCP response = {:?}", response);
                                        tx_resp.send(response.to_vec()).await?;
                                    }
                                    0xFE => {
                                        // Command error response
                                        let response = &buf[(i + 4)..(i + 6)];
                                        trace!("receive_task: XCP error response = {:?}", response);
                                        tx_resp.send(response.to_vec()).await?;
                                    }
                                    0xFD => {
                                        // Event
                                        let event_code = buf[i + 5];
                                        match event_code {
                                            0x07 => { info!("receive_task: stop, SESSION_TERMINATDED"); return Err(Box::new(XcpError::new(ERROR_SESSION_TERMINATION,0)) as Box<dyn Error>); },
                                            _ => warn!("xcp_receive: ignored XCP event = 0x{:0X}", event_code),
                                        }

                                    }
                                    0xFC => {
                                        // Service
                                        let service_code = buf[i + 5];
                                        if service_code == 0x01 && len >= 2 {
                                            decode_serv_text.decode(&buf[i + 6..i + len + 4]);
                                        } else {
                                            // Unknown PID
                                            warn!(
                                                "receive_task: ignored unknown service request code = 0x{:0X}",
                                                service_code
                                            );
                                        }
                                    }
                                    _ => {
                                        // Check that we got a DAQ control
                                        if let Some(c) = &task_control {

                                            // Handle DAQ data if DAQ running
                                            if c.running {
                                                let mut m = decode_daq.lock(); // @@@@ TODO Unnecessary mutex ?????
                                                m.decode(ctr_lost, &buf[i + 4..i + 4 + len]);
                                                ctr_lost = 0;
                                            } // running
                                        }
                                    }
                                } // match pid
                                i = i + len + 4;
                            } // while message in packet


                        }
                        Err(e) => {
                            // Handle the error from recv_from/read
                            warn!("receive_task: stop, socket error {}",e);
                            return Err(Box::new(XcpError::new(ERROR_TL_HEADER,0)) as Box<dyn Error>);
                        }
                    }
                } // socket receive
            }
        } // loop
    }

    //------------------------------------------------------------------------
    // XCP command service
    // Send a XCP command and wait for the response
    // @@@@ Must be &mut self because of the mpsc::Receiver
    pub(super) async fn send_command(&mut self, cmd_bytes: &[u8]) -> Result<Vec<u8>, Box<dyn Error>> {
        //
        // Send command
        let (Some(socket), Some(rx_cmd_resp)) = (self.socket.as_ref(), self.rx_cmd_resp.as_mut()) else {
            return Err(Box::new(XcpError::new(ERROR_NOT_CONNECTED, cmd_bytes[4])) as Box<dyn Error>);
        };

        // Discard a late response to a previous command which timed out, it would be taken as the response to this command
        while let Ok(data) = rx_cmd_resp.try_recv() {
            warn!("xcp_command: late response discarded = {:?}", data);
        }

        let send_time = tokio::time::Instant::now();
        socket.send_to(cmd_bytes, self.dest_addr).await?;
        self.cmd_send_time = Some(send_time);

        debug!("xcp_command: sent command = {:?}", cmd_bytes);

        // Wait for response channel with timeout
        let res = timeout(CMD_TIMEOUT, rx_cmd_resp.recv()).await; // rx channel
        match res {
            Ok(res) => {
                match res {
                    Some(data) => {
                        trace!("xcp_command: res = {:?}", data);
                        match data[0] {
                            0xFF => {
                                // XCP positive response
                                if data.len() < min_response_len(cmd_bytes) {
                                    error!("xcp_command: response too short, {} bytes = {:?}", data.len(), data);
                                    return Err(Box::new(XcpError::new(ERROR_RESPONSE_LENGTH, cmd_bytes[4])) as Box<dyn Error>);
                                }
                                Ok(data)
                            }
                            0xFE => {
                                // XCP negative response, return error code with XcpError
                                Err(Box::new(XcpError::new(data[1], cmd_bytes[4])) as Box<dyn Error>)
                            }
                            _ => {
                                // The receive task hands over responses only
                                error!("xcp_command: unexpected packet = {:?}", data);
                                Err(Box::new(XcpError::new(ERROR_GENERIC, cmd_bytes[4])) as Box<dyn Error>)
                            }
                        }
                    }
                    None => {
                        // Empty response, channel has been closed because receive task terminated
                        info!("xcp_command: receive_task terminated");
                        Err(Box::new(XcpError::new(ERROR_TASK_TERMINATED, cmd_bytes[4])) as Box<dyn Error>)
                    }
                }
            }
            Err(_) => {
                // Timeout, return with XcpError
                Err(Box::new(XcpError::new(ERROR_CMD_TIMEOUT, cmd_bytes[4])) as Box<dyn Error>)
            }
        }
    }

    //------------------------------------------------------------------------
    // Connect/disconnect to server, create receive task

    /// Connect to the XCP server, read its properties and start the receive task: DAQ packets go to daq_decoder, the texts of the server to text_decoder
    pub async fn connect<D, T>(&mut self, connect_mode: u8, daq_decoder: Arc<Mutex<D>>, text_decoder: T) -> Result<(), Box<dyn Error>>
    where
        T: XcpTextDecoder + Send + 'static,
        D: XcpDaqDecoder + Send + 'static,
    {
        // The calibration data may have changed since the last connection
        self.invalidate_calibration_objects();
        self.no_calibration_pages = false;
        self.default_page_access = false;

        // Create socket
        let socket = if self.protocol == TransportProtocol::Tcp {
            // Create TCP socket and connect
            let stream = TcpStream::connect(self.dest_addr).await?;
            debug!("TCP connection established to {:?}", stream.peer_addr()?);
            debug!("TCP local address: {:?}", stream.local_addr()?);
            // Give the server a moment to set up the connection
            tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
            XcpSocket::Tcp(Arc::new(stream))
        } else {
            // Create UDP socket
            let udp_socket = UdpSocket::bind(self.bind_addr).await?;
            set_socket_recv_buffer(&udp_socket);
            XcpSocket::Udp(Arc::new(udp_socket))
        };
        self.socket = Some(socket);

        // Spawn a rx task to handle incoming data
        // Hand over the DAQ decoder and the text decoder
        // clone the socket
        // Create channels for command responses and DAQ state control
        debug!("Start RX task");
        {
            let socket = match &self.socket {
                Some(XcpSocket::Udp(udp_sock)) => XcpSocket::Udp(Arc::clone(udp_sock)),
                Some(XcpSocket::Tcp(tcp_stream)) => XcpSocket::Tcp(Arc::clone(tcp_stream)),
                None => unreachable!(),
            };
            let (tx_resp, rx_resp) = tokio::sync::mpsc::channel(1);
            self.rx_cmd_resp = Some(rx_resp); // rx XCP command response channel
            let (tx_daq, rx_daq) = tokio::sync::mpsc::channel(3);
            self.tx_task_control = Some(tx_daq); // tx XCP DAQ control channel
            let daq_decoder_clone = Arc::clone(&daq_decoder);
            self.receive_task = Some(tokio::spawn(async move {
                let _res = XcpClient::receive_task(socket, tx_resp, rx_daq, text_decoder, daq_decoder_clone).await;
            }));
            tokio::time::sleep(tokio::time::Duration::from_millis(100)).await; // wait for the receive task to start
        }

        // Connect
        debug!("XCP CONNECT");
        let data = self.send_command(XcpCommandBuilder::new(CC_CONNECT).add_u8(connect_mode).build()).await?;
        let resources = data[1];
        let comm_mode_basic = data[2];
        let max_cto_size: u8 = data[3];
        let max_dto_size: u16 = (data[4] as u16) | ((data[5] as u16) << 8);
        let protocol_version: u8 = data[6];
        let transport_layer_version: u8 = data[7];
        self.resources = resources;
        self.comm_mode_basic = comm_mode_basic;
        self.max_cto_size = max_cto_size;
        self.max_dto_size = max_dto_size;
        self.protocol_version = protocol_version as u16;
        self.transport_layer_version = transport_layer_version as u16;
        debug!(
            "XCP CONNECT -> resources=0x{:02X} comm_mode_basic=0x{:02X} max_cto_size={} max_dto_size={} protocol_version=0x{:02X} transport_layer_version=0x{:02X}",
            resources, comm_mode_basic, max_cto_size, max_dto_size, protocol_version, transport_layer_version
        );

        // Get version info
        let data = self.send_command(XcpCommandBuilder::new(CC_GET_VERSION).add_u8(0).build()).await?;
        self.protocol_version = (data[2] as u16) << 8 | data[3] as u16;
        self.transport_layer_version = (data[4] as u16) << 8 | data[5] as u16;
        debug!(
            "XCP GET_VERSION -> protocol_version=0x{:04X} transport_layer_version=0x{:04X}",
            self.protocol_version, self.transport_layer_version
        );

        // Get comm mode info
        if self.comm_mode_basic & 0x80 != 0 {
            let data = self.send_command(XcpCommandBuilder::new(CC_GET_COMM_MODE_INFO).add_u8(0).build()).await?;
            self.comm_mode_optional = data[2]; // Master block mode and interleaved mode not supported yet
            self.driver_version = data[7];
            debug!(
                "XCP GET_COMM_MODE_INFO -> comm_mode_optional=0x{:02X} driver_version=0x{:02X}",
                self.comm_mode_optional, self.driver_version
            );
        }

        // Get calibration page count and freeze support
        let res = self.send_command(XcpCommandBuilder::new(CC_GET_PAG_PROCESSOR_INFO).add_u8(0).build()).await;
        match res {
            Ok(data) => {
                self.max_segments = data[1];
                self.freeze_supported = (data[2] & 0x01) != 0;
            }
            Err(e) => {
                if e.is::<XcpError>() {
                    if e.downcast_ref::<XcpError>().unwrap().get_error_code() != CRC_CMD_UNKNOWN {
                        warn!("GET_PAGE_PROCESSOR_INFO failed: {}", e);
                    } else {
                        info!("GET_PAGE_PROCESSOR_INFO not supported by server");
                    }
                }

                self.max_segments = 0;
                self.freeze_supported = false;
            }
        }

        // Get DAQ header size and event count
        self.get_daq_processor_info().await?;

        // Notify the rx task
        self.task_control.connected = true; // the task will end, when it gets connected = false over the XcpControl channel
        self.task_control.running = false;
        if let Some(tx_task_control) = self.tx_task_control.as_ref() {
            // An error means the receive task has terminated
            tx_task_control
                .send(self.task_control)
                .await
                .map_err(|_| Box::new(XcpError::new(ERROR_TASK_TERMINATED, CC_CONNECT)) as Box<dyn Error>)?;
        }

        // Initialize DAQ clock: the extended response format (64 bit clock) and GET_DAQ_CLOCK are required
        self.time_correlation_properties().await.map_err(|e| clock_required("TIME_CORRELATION_PROPERTIES", e))?;
        self.get_daq_clock_raw().await.map_err(|e| clock_required("GET_DAQ_CLOCK", e))?;
        self.timestamp_resolution_ns = self.get_daq_resolution_info().await?;

        // Set the DAQ decoder
        daq_decoder.lock().set_daq_properties(self.timestamp_resolution_ns, self.daq_header_size);

        // Keep the the DAQ decoder for measurement start
        self.daq_decoder = Some(daq_decoder);

        Ok(())
    }

    /// The DAQ decoder given at connect
    pub fn get_daq_decoder(&mut self) -> Option<Arc<Mutex<dyn XcpDaqDecoder>>> {
        self.daq_decoder.as_ref().map(|d| d.clone())
    }

    //------------------------------------------------------------------------
    /// Disconnect and stop the receive task, an error of the DISCONNECT command is ignored
    pub async fn disconnect(&mut self) -> Result<(), Box<dyn Error>> {
        // Ignore errors and assume disconnected

        // Disconnect
        let _ = self.send_command(XcpCommandBuilder::new(CC_DISCONNECT).add_u8(0).build()).await;

        // Stop XCP client task
        self.task_control.connected = false;
        self.task_control.running = false;
        if let Some(tx_task_control) = self.tx_task_control.as_ref() {
            let _ = tx_task_control.send(self.task_control).await;
        }

        // Make sure receive_task has terminated
        if let Some(receive_task) = self.receive_task.take() {
            let res = receive_task.await;
            if let Err(e) = res {
                error!("{:?}", e);
            }
        }

        Ok(())
    }

    //------------------------------------------------------------------------
    /// True if connected to the XCP server
    pub fn is_connected(&mut self) -> bool {
        self.task_control.connected
    }

    //------------------------------------------------------------------------
    /// Get an identification of the XCP server (GET_ID)
    /// Returns (0, Some(text)) for text received inline or uploaded immediately.
    /// Returns (size, None) when a separate upload is needed.
    /// Returns (0, None) when the requested data is unavailable.
    pub async fn get_id(&mut self, id_type: u8) -> Result<(u32, Option<String>), Box<dyn Error>> {
        assert!(id_type == IDT_VECTOR_ELF_UPLOAD || id_type == IDT_ASAM_UPLOAD || id_type == IDT_ASAM_NAME || id_type == IDT_ASCII || id_type == IDT_ASAM_EPK); // others not supported yet

        let data = self.send_command(XcpCommandBuilder::new(CC_GET_ID).add_u8(id_type).build()).await?;
        let mode = data[1]; // 0 = data by upload, 1 = data in response

        // Decode size
        let mut size = 0u32;
        for i in (4..8).rev() {
            size = (size << 8) | (data[i] as u32);
        }
        debug!("GET_ID mode={} -> size = {}", id_type, size);

        // Data ready for upload
        if mode == 0 {
            // File uploads are handled separately; a size of 0 means unavailable.
            if size == 0 || id_type == IDT_ASAM_UPLOAD || id_type == IDT_VECTOR_ELF_UPLOAD {
                return Ok((size, None));
            }
            // Upload the result immediately, if size fits in one upload command
            if size < self.max_cto_size as u32 {
                let data = self.upload(size as u8).await?;
                let name = String::from_utf8(data[1..=(size as usize)].to_vec());
                match name {
                    Ok(name) => {
                        debug!("  -> text result = {}", name);
                        Ok((0, Some(name)))
                    }
                    Err(_) => {
                        error!("GET_ID mode={} -> invalid string {:?}", id_type, data);
                        Err(Box::new(XcpError::new(CRC_CMD_SYNTAX, CC_GET_ID)) as Box<dyn Error>)
                    }
                }
            } else {
                // Return size for later upload
                Ok((size, None))
            }
        }
        // Data in response
        else {
            if data.len() < 8 + size as usize {
                error!("GET_ID mode={} -> response too short for {} bytes of data", id_type, size);
                return Err(Box::new(XcpError::new(ERROR_RESPONSE_LENGTH, CC_GET_ID)) as Box<dyn Error>);
            }
            // Decode string
            let name = String::from_utf8(data[8..(size as usize + 8)].to_vec());
            match name {
                Ok(name) => {
                    debug!("  -> text result = {}", name);
                    Ok((0, Some(name)))
                }
                Err(_) => {
                    error!("GET_ID mode={} -> invalid string {:?}", id_type, data);
                    Err(Box::new(XcpError::new(CRC_CMD_SYNTAX, CC_GET_ID)) as Box<dyn Error>)
                }
            }
        }
    }
}

//--------------------------------------------------------------------------------------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    use tokio::sync::mpsc;

    // Minimum length of a positive response, the command code is behind the 4 byte transport layer header
    #[test]
    fn test_min_response_len() {
        assert_eq!(min_response_len(XcpCommandBuilder::new(CC_CONNECT).add_u8(0).build()), 8);
        assert_eq!(min_response_len(XcpCommandBuilder::new(CC_GET_CAL_PAGE).add_u8(1).add_u8(0).build()), 4);
        // UPLOAD and SHORT_UPLOAD: the packet id and the requested number of bytes
        assert_eq!(min_response_len(XcpCommandBuilder::new(CC_UPLOAD).add_u8(100).build()), 101);
        assert_eq!(
            min_response_len(XcpCommandBuilder::new(CC_SHORT_UPLOAD).add_u8(8).add_u8(0).add_u8(0).add_u32(0x1000).build()),
            9
        );
        // Commands with a response without data
        assert_eq!(min_response_len(XcpCommandBuilder::new(CC_SET_MTA).add_u8(0).add_u8(0).add_u8(0).add_u32(0).build()), 1);
        assert_eq!(min_response_len(XcpCommandBuilder::new(CC_FREE_DAQ).build()), 1);
    }

    const FRAME: &[u8] = &[3, 0, 1, 0, 0xFF, 0, 0];
    const NEXT_FRAME: &[u8] = &[1, 0, 2, 0, 0xFF];

    async fn tcp_pair() -> (XcpSocket, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (peer, _) = listener.accept().await.unwrap();
        peer.set_nodelay(true).unwrap();
        (XcpSocket::Tcp(Arc::new(stream)), peer)
    }

    async fn cancel_receive(socket: &XcpSocket, buf: &mut [u8], bytes_read: &mut usize, pending: &[u8]) {
        let XcpSocket::Tcp(stream) = socket else { unreachable!() };
        let mut prefix = [0; FRAME.len()];
        loop {
            let available = stream.peek(&mut prefix[..pending.len()]).await.unwrap();
            assert_ne!(available, 0, "peer closed before sending the prefix");
            if available == pending.len() {
                assert_eq!(&prefix[..available], pending);
                break;
            }
            tokio::task::yield_now().await;
        }

        let (tx_control, mut rx_control) = mpsc::channel(1);
        tx_control.try_send(XcpTaskControl { connected: true, running: true }).unwrap();
        select! {
            biased;
            result = XcpClient::socket_receive(socket, buf, bytes_read) => {
                panic!("incomplete frame was returned: {result:?}");
            }
            _ = rx_control.recv() => {}
        }
    }

    async fn assert_receive_resumes(splits: impl IntoIterator<Item = usize>) {
        let (socket, mut peer) = tcp_pair().await;
        let mut buf = [0; 32];
        let mut bytes_read = 0;
        let mut sent = 0;

        for split in splits {
            let chunk = &FRAME[sent..split];
            peer.write_all(chunk).await.unwrap();
            cancel_receive(&socket, &mut buf, &mut bytes_read, chunk).await;
            assert_eq!(bytes_read, split, "TCP read offset after cancellation");
            sent = split;
        }

        peer.write_all(&FRAME[sent..]).await.unwrap();
        peer.write_all(NEXT_FRAME).await.unwrap();
        for expected in [FRAME, NEXT_FRAME] {
            let (size, _) = XcpClient::socket_receive(&socket, &mut buf, &mut bytes_read).await.unwrap();
            assert_eq!(&buf[..size], expected, "last split at byte {sent}");
            assert_eq!(bytes_read, 0, "TCP read offset after a complete frame");
        }
    }

    #[tokio::test]
    async fn tcp_receive_resumes_after_daq_control_update() {
        timeout(Duration::from_secs(5), async {
            for split in 1..FRAME.len() {
                assert_receive_resumes([split]).await;
            }
        })
        .await
        .expect("TCP receive cancellation test timed out");
    }

    #[tokio::test]
    async fn tcp_receive_resumes_after_repeated_daq_control_updates() {
        timeout(Duration::from_secs(5), assert_receive_resumes(1..FRAME.len()))
            .await
            .expect("repeated TCP receive cancellation test timed out");
    }

    #[tokio::test]
    async fn tcp_receive_reports_eof_after_partial_frame() {
        timeout(Duration::from_secs(5), async {
            for split in 1..FRAME.len() {
                let (socket, mut peer) = tcp_pair().await;
                let mut buf = [0; 32];
                let mut bytes_read = 0;
                peer.write_all(&FRAME[..split]).await.unwrap();
                cancel_receive(&socket, &mut buf, &mut bytes_read, &FRAME[..split]).await;
                assert_eq!(bytes_read, split, "TCP read offset before EOF");

                peer.shutdown().await.unwrap();
                let error = XcpClient::socket_receive(&socket, &mut buf, &mut bytes_read).await.unwrap_err();
                assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof, "split at byte {split}");
            }
        })
        .await
        .expect("partial TCP frame EOF test timed out");
    }
}
