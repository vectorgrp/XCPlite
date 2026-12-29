//--------------------------------------------------------------------------------------------------------------------------------------------------
// Module daq_writer — Output of DAQ measurement data
//
// The DAQ decoder (DaqDecoder) receives the DAQ packets from the XCP client receive task. It parses the DAQ header, extends the
// 32 bit timestamps to 64 bit, checks the packets and keeps the statistics. Each packet is handed over unchanged to a list of
// writers (DaqWriter), one for each output format: console, CSV, Perfetto, ...
//
// A writer gets the binary layout of the DAQ packets at measurement start (DaqLayout) and then each packet as it was received
// (DaqSample): the complete packet with DAQ header and timestamp, and the payload with the signals. A writer may decode the signals
// (OdtEntry::decode) or store the packets as they are, a binary file format which describes the layout needs no copy or rearrangement.
//
// Adding an output format
//   - Implement DaqWriter in a module <format>_writer
//   - Writer specific settings (file name, ECU name, ...) are parameters of its constructor
//   - Create it in create_daq_writers in main.rs
//
// DAQ packet layout
//
//   header_size 4 (DAQ_HDR_ODT_FIL_DAQW):  ODT (u8), fill (u8), DAQ (u16), timestamp (u32), payload
//   header_size 2 (DAQ_HDR_ODT_DAQB):      ODT (u8), DAQ (u8),              timestamp (u32), payload
//
//   All values little endian. The payload has the signals of the DAQ list (XcpDaqList::entries) at their offsets, its size is
//   XcpDaqList::size. The transport layer may add fill bytes, the packet may be longer than the layout says.
//
//   A DAQ list with a large signal may have more than one ODT (XcpDaqList::odt_sizes), the packets of ODT 1.. have no timestamp.
//   The decoder reassembles the packets of a sample: the writers get one DaqSample with the DAQ header and the timestamp of ODT 0
//   and the payload of all ODTs, without fill bytes. A sample with a lost ODT is dropped, the decoder resynchronizes with the
//   next ODT 0.
//
//   A VLSD DAQ list (XcpDaqList::vlsd, docs/VLSD.md) has samples of variable size: the payload is a 32 bit length and the data,
//   in as many DTOs (ODT numbers 0..n) as needed. The decoder reassembles them like the ODTs of a large signal, the size of the
//   sample is the length + 4, fill bytes of the last DTO are removed. Only writers with VLSD support (DaqWriter::supports_vlsd)
//   can be used with VLSD DAQ lists, with another writer the measurement is not started (error).
//
//   A writer whose start fails cancels the measurement start (error). A writer which fails later is stopped, the others go on.

use std::io;
use std::time::{Duration, Instant};

mod loss;
use loss::LossEstimator;

#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};

use crate::xcp_client::{DAQ_TIMESTAMP_SIZE, DaqTimestampExtender, VLSD_LENGTH_SIZE, VLSD_MAX_DTO_COUNT, XcpDaqDecoder, XcpDaqList};

//--------------------------------------------------------------------------------------------------------------------------------------------------
// DaqLayout

/// Binary layout of the DAQ packets of a measurement
#[derive(Debug)]
pub struct DaqLayout {
    /// Size of the DAQ header: 2 (ODT, DAQ as u8) or 4 (ODT, fill, DAQ as u16)
    pub header_size: usize,
    /// Size of the raw timestamp behind the DAQ header
    pub timestamp_size: usize,
    /// ns per raw timestamp tick
    pub timestamp_resolution_ns: u64,
    /// DAQ lists, the index is the DAQ list number in the DAQ header
    pub daq_lists: Vec<XcpDaqList>,
}

impl DaqLayout {
    /// Layout with a 4 byte timestamp
    pub fn new(header_size: usize, timestamp_resolution_ns: u64, daq_lists: Vec<XcpDaqList>) -> DaqLayout {
        DaqLayout {
            header_size,
            timestamp_size: DAQ_TIMESTAMP_SIZE,
            timestamp_resolution_ns,
            daq_lists,
        }
    }

    /// Offset of the raw timestamp in a DAQ packet
    pub fn timestamp_offset(&self) -> usize {
        self.header_size
    }

    /// Offset of the payload in a DAQ packet, the ODT entry offsets are relative to it
    pub fn payload_offset(&self) -> usize {
        self.header_size + self.timestamp_size
    }

    /// Size of the DAQ packet of a DAQ list, without fill bytes of the transport layer
    pub fn packet_size(&self, daq: usize) -> usize {
        self.payload_offset() + self.daq_lists[daq].size
    }
}

//--------------------------------------------------------------------------------------------------------------------------------------------------
// DaqSample

/// A DAQ packet, a sample of a DAQ list
#[derive(Debug)]
pub struct DaqSample<'a> {
    /// DAQ list number
    pub daq: u16,
    /// DAQ list
    pub daq_list: &'a XcpDaqList,
    /// Packets lost before this one (transport layer counter; 65536 and more estimated, module loss)
    pub lost: u32,
    /// 64 bit timestamp in raw ticks, extended from the 32 bit raw timestamp in the packet
    pub timestamp: u64,
    /// 64 bit timestamp in ns
    pub time_ns: u64,
    /// The complete DAQ packet as received, with DAQ header, raw timestamp and maybe fill bytes, see DaqLayout
    pub packet: &'a [u8],
    /// The payload of the DAQ packet, without DAQ header and timestamp
    pub data: &'a [u8],
}

//--------------------------------------------------------------------------------------------------------------------------------------------------
// DaqWriter

/// Output of DAQ measurement data in one format
///
/// Called from the receive task of the XCP client, with the DAQ decoder locked. A writer which returns an error is removed, the
/// measurement goes on with the others.
pub trait DaqWriter: Send {
    /// Name of the output format, for log messages
    fn name(&self) -> &'static str;

    /// Measurement start
    /// layout is the binary layout of the DAQ packets, start_ns is the timestamp of the measurement start in ns
    fn start(&mut self, layout: &DaqLayout, start_ns: u64) -> io::Result<()>;

    /// A DAQ packet
    fn write(&mut self, sample: &DaqSample) -> io::Result<()>;

    /// Measurement stop, stop_ns is the newest timestamp of the measurement in ns
    /// Completes and flushes the output
    fn stop(&mut self, stop_ns: u64) -> io::Result<()>;

    /// Called about every 10 ms while the measurement runs, also when no packet arrives (XcpDaqDecoder::tick), with the decoder
    /// locked as for write. Default: nothing
    fn tick(&mut self) -> io::Result<()> {
        Ok(())
    }

    /// The writer handles samples of VLSD DAQ lists, which have a variable size (see XcpDaqList::vlsd_data)
    fn supports_vlsd(&self) -> bool {
        false
    }
}

//--------------------------------------------------------------------------------------------------------------------------------------------------
// DaqDecoder

/// The target's clock is not followed any more when its last value is older, the clocks drift apart
const CLOCK_VALID: Duration = Duration::from_secs(60);
/// A receive task which stands still for this time is an error: data may be lost, and a 32 bit timestamp with 1 ns ticks is unique only
/// within 2.147 s of the target's clock
const MAX_STALL: Duration = Duration::from_secs(2);

/// Receives the DAQ packets from the XCP client and hands them to the writers
pub(crate) struct DaqDecoder {
    writers: Vec<Box<dyn DaqWriter>>,
    layout: Option<DaqLayout>,
    timestamp_resolution: u64,
    header_size: u8,
    event_count: usize,
    byte_count: usize,
    lost_count: usize,                        // DAQ packets lost, from the gaps of the transport layer counter and their time
    loss: LossEstimator,                      // Packets lost in a gap of 65536 packets or more
    gap_lost: u64,                            // Packets lost since the last timestamp, by the transport layer counter
    clock: Option<(Instant, u64)>,            // The target's clock in raw ticks and when it was asked for, None before the first answer
    last_tick: Option<Instant>,               // To detect a receive task which stands still
    stall: Option<Duration>,                  // The first time it did, for MAX_STALL or more
    packet_count: usize,                      // DAQ packets received
    dropped_count: usize,                     // Incomplete samples of DAQ lists with more than one ODT dropped
    assembly: Vec<Option<DaqAssembly>>,       // Sample of each DAQ list with more than one ODT, which is being reassembled
    daq_timestamp: Vec<u64>,                  // Last timestamp of each DAQ list, to check for monotonic timestamps
    timestamp_extender: DaqTimestampExtender, // 32 to 64 bit timestamp extension, shared by all DAQ lists
    last_timestamp_ns: u64,                   // Newest timestamp of all DAQ lists
}

impl DaqDecoder {
    pub fn new() -> DaqDecoder {
        DaqDecoder {
            writers: Vec::new(),
            layout: None,
            timestamp_resolution: 1,
            header_size: 4,
            event_count: 0,
            byte_count: 0,
            lost_count: 0,
            loss: LossEstimator::default(),
            gap_lost: 0,
            clock: None,
            last_tick: None,
            stall: None,
            packet_count: 0,
            dropped_count: 0,
            assembly: Vec::new(),
            daq_timestamp: Vec::new(),
            timestamp_extender: DaqTimestampExtender::new(0),
            last_timestamp_ns: 0,
        }
    }

    /// Set the writers for the next measurement, before the measurement start
    pub fn set_writers(&mut self, writers: Vec<Box<dyn DaqWriter>>) {
        self.writers = writers;
    }

    /// How long the receive task stood still in this measurement, None if it never did for MAX_STALL or more
    pub fn stall(&self) -> Option<Duration> {
        self.stall
    }

    /// Number of signals and DAQ lists of the measurement, from its DAQ layout, independent of the writers
    /// A VLSD object is one signal in its own DAQ list. (0, 0) before the first measurement start
    pub fn counts(&self) -> (usize, usize) {
        self.layout
            .as_ref()
            .map_or((0, 0), |layout| (layout.daq_lists.iter().map(|d| d.entries.len()).sum(), layout.daq_lists.len()))
    }

    // Place the 32 bit timestamps at the target's clock now, not at the newest timestamp: no sample is needed every 2.147 s
    fn follow_clock(&mut self, now: Instant) {
        if let Some((at, ticks)) = self.clock {
            let elapsed = now.saturating_duration_since(at);
            if elapsed <= CLOCK_VALID {
                let elapsed = elapsed.as_nanos() as u64 / self.timestamp_resolution;
                self.timestamp_extender.set_reference(ticks + elapsed);
            }
        }
    }

    // Parse the DAQ header, returns DAQ list number and ODT number
    fn parse_header(&self, buf: &[u8]) -> Option<(u16, u8)> {
        let header_size = self.header_size as usize;
        if buf.len() < header_size {
            return None;
        }
        let daq = if header_size == 4 { u16::from_le_bytes([buf[2], buf[3]]) } else { buf[1] as u16 };
        Some((daq, buf[0]))
    }
}

/// A sample of a DAQ list with more than one ODT, which is being reassembled
struct DaqAssembly {
    packet: Vec<u8>, // DAQ header and timestamp of ODT 0, then the payload of the ODTs received so far
    next_odt: usize, // Next ODT expected
    lost: u32,       // Packets lost before ODT 0
    timestamp: u64,  // 64 bit timestamp in raw ticks
    size: usize,     // Payload size of the complete sample
}

// Call a writer function for all writers, a writer which fails is removed
fn for_each_writer(writers: &mut Vec<Box<dyn DaqWriter>>, mut f: impl FnMut(&mut dyn DaqWriter) -> io::Result<()>) {
    writers.retain_mut(|w| match f(w.as_mut()) {
        Ok(()) => true,
        Err(e) => {
            error!("{} output failed, stopped: {}", w.name(), e);
            false
        }
    });
}

impl Default for DaqDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl XcpDaqDecoder for DaqDecoder {
    // Set timestamp resolution and DAQ header size, called at connect
    fn set_daq_properties(&mut self, timestamp_resolution: u64, daq_header_size: u8) {
        self.header_size = daq_header_size;
        self.timestamp_resolution = timestamp_resolution.max(1);
    }

    // Measurement start
    fn start(&mut self, daq_lists: Vec<XcpDaqList>, timestamp: u64) -> io::Result<()> {
        let layout = DaqLayout::new(self.header_size as usize, self.timestamp_resolution, daq_lists);
        self.last_timestamp_ns = timestamp * self.timestamp_resolution;
        self.daq_timestamp = vec![timestamp; layout.daq_lists.len()];
        self.event_count = 0;
        self.byte_count = 0;
        self.lost_count = 0;
        self.packet_count = 0;
        self.dropped_count = 0;
        self.assembly = (0..layout.daq_lists.len()).map(|_| None).collect();
        self.timestamp_extender = DaqTimestampExtender::new(timestamp);
        self.loss = LossEstimator::new(self.last_timestamp_ns);
        self.gap_lost = 0;
        self.clock = None;
        self.last_tick = None;
        self.stall = None;
        let start_ns = self.last_timestamp_ns;
        // All writers are checked before the first one is started, it may create its file
        let vlsd = layout.daq_lists.iter().any(|d| d.vlsd.is_some());
        if let Some(w) = self.writers.iter().find(|w| vlsd && !w.supports_vlsd()) {
            return Err(io::Error::other(format!("{} output: VLSD (variable length) signals are not supported", w.name())));
        }
        for w in &mut self.writers {
            w.start(&layout, start_ns).map_err(|e| io::Error::other(format!("{} output: {}", w.name(), e)))?;
        }
        self.layout = Some(layout);
        Ok(())
    }

    // Measurement stop
    fn stop(&mut self) {
        let stop_ns = self.last_timestamp_ns;
        for_each_writer(&mut self.writers, |w| w.stop(stop_ns));
    }

    // Tick of the receive task
    fn tick(&mut self) {
        if self.layout.is_some() {
            let now = Instant::now();
            if let Some(stall) = self.last_tick.map(|t| now.saturating_duration_since(t)).filter(|&d| d >= MAX_STALL) {
                error!(
                    "The receive task stood still for {:.1} s: DAQ packets may be lost, their number and the timestamps may be wrong. This computer or its disk is too slow",
                    stall.as_secs_f64()
                );
                self.stall.get_or_insert(stall);
            }
            self.last_tick = Some(now);
            self.follow_clock(now);
            self.loss.tick(self.last_timestamp_ns, (self.packet_count + self.lost_count) as u64);
            for_each_writer(&mut self.writers, |w| w.tick());
        }
    }

    // The target's clock
    fn clock(&mut self, sent: Instant, ticks: u64, is_64bit: bool) {
        // A 32 bit clock is extended like a timestamp
        let ticks = if is_64bit { ticks } else { self.timestamp_extender.nearest(ticks as u32) };
        self.clock = Some((sent, ticks));
        self.follow_clock(Instant::now());
    }

    // DAQ packet
    fn decode(&mut self, mut lost: u32, buf: &[u8]) {
        let Some(layout) = &self.layout else {
            return;
        };
        self.lost_count += lost as usize;
        self.gap_lost += lost as u64;

        // Only DAQ lists and ODTs of the measurement setup are expected, ignore anything else
        let odt_count = |daq: u16| {
            let daq_list = &layout.daq_lists[daq as usize];
            if daq_list.vlsd.is_some() { VLSD_MAX_DTO_COUNT } else { daq_list.odt_count() }
        };
        let (daq, odt) = match self.parse_header(buf) {
            Some((daq, odt)) if (daq as usize) < layout.daq_lists.len() && (odt as usize) < odt_count(daq) => (daq, odt as usize),
            Some((daq, odt)) => {
                warn!(
                    "Unexpected DAQ packet ignored: daq={}, odt={}, len={}, {} DAQ lists configured",
                    daq,
                    odt,
                    buf.len(),
                    layout.daq_lists.len()
                );
                return;
            }
            None => {
                warn!("DAQ packet too short ignored: len={}", buf.len());
                return;
            }
        };
        self.packet_count += 1;
        let daq_list = &layout.daq_lists[daq as usize];
        let header_size = layout.header_size;
        let payload_offset = layout.payload_offset();

        // A lost packet may belong to any DAQ list, the samples which are being reassembled are incomplete
        if lost > 0 {
            for assembly in self.assembly.iter_mut().filter(|a| a.is_some()) {
                *assembly = None;
                self.dropped_count += 1;
            }
        }

        // ODT 0: timestamp, a single ODT is a complete sample
        // ODT 1..: append to the sample which is being reassembled, if it is the next ODT, else the sample is incomplete
        // VLSD: the size of the sample is the length in ODT 0 + 4, a DTO holds as many bytes as it has
        let mut sample_size = daq_list.size;
        let assembly = if odt == 0 {
            if self.assembly[daq as usize].take().is_some() {
                self.dropped_count += 1; // ODT 0 before the last ODT of the previous sample
            }
            let mut packet_size = payload_offset + daq_list.odt_size(0);
            if daq_list.vlsd.is_some() {
                let Some(length) = buf.get(payload_offset..payload_offset + VLSD_LENGTH_SIZE) else {
                    warn!("DAQ packet too short ignored: daq={}, odt=0, len={}", daq, buf.len());
                    return;
                };
                sample_size = VLSD_LENGTH_SIZE + u32::from_le_bytes([length[0], length[1], length[2], length[3]]) as usize;
                if sample_size > daq_list.size {
                    warn!("VLSD sample too long ignored: daq={}, size={}, maximum={}", daq, sample_size, daq_list.size);
                    self.dropped_count += 1;
                    return;
                }
                packet_size = buf.len().min(payload_offset + sample_size);
            }
            if buf.len() < packet_size {
                warn!("DAQ packet too short ignored: daq={}, odt=0, len={}", daq, buf.len());
                return;
            }
            let ts = &buf[header_size..header_size + DAQ_TIMESTAMP_SIZE];
            let timestamp_raw = u32::from_le_bytes([ts[0], ts[1], ts[2], ts[3]]);

            // Extend to a 64 bit timestamp
            // The extension uses one reference for all DAQ lists, the order is checked for each DAQ list on its own
            let t_last = self.daq_timestamp[daq as usize];
            let t = self.timestamp_extender.extend(timestamp_raw);
            // The first timestamp after a gap tells how long it was and how many packets were lost
            let counted = std::mem::take(&mut self.gap_lost);
            if counted > 0 {
                let packets = (self.packet_count - 1 + self.lost_count) as u64 - counted;
                let (from_ns, to_ns) = (self.last_timestamp_ns, t * self.timestamp_resolution);
                let missed = self.loss.missed(from_ns, to_ns, counted, packets);
                if missed > 0 {
                    warn!(
                        "About {} DAQ packets lost in a gap of {:.3} s",
                        counted + missed,
                        to_ns.saturating_sub(from_ns) as f64 * 1e-9
                    );
                    self.lost_count += missed as usize;
                    lost = lost.saturating_add(missed as u32);
                }
            }
            if t < t_last {
                warn!("Timestamp of daq {} declining {} -> {}", daq, t_last, t);
            }
            self.daq_timestamp[daq as usize] = t;
            if packet_size == payload_offset + sample_size || (daq_list.vlsd.is_none() && daq_list.odt_count() == 1) {
                None // Complete sample in buf
            } else {
                let mut packet = Vec::with_capacity(payload_offset + sample_size);
                packet.extend_from_slice(&buf[..packet_size]);
                self.assembly[daq as usize] = Some(DaqAssembly {
                    packet,
                    next_odt: 1,
                    lost,
                    timestamp: t,
                    size: sample_size,
                });
                return;
            }
        } else {
            let Some(mut assembly) = self.assembly[daq as usize].take() else {
                return; // ODT of a sample which is incomplete, wait for the next ODT 0
            };
            let missing = assembly.size - (assembly.packet.len() - payload_offset);
            let size = if daq_list.vlsd.is_some() {
                buf.len().saturating_sub(header_size).min(missing)
            } else {
                daq_list.odt_size(odt)
            };
            if assembly.next_odt != odt || size == 0 || buf.len() < header_size + size {
                self.dropped_count += 1; // Out of sequence or too short
                return;
            }
            assembly.packet.extend_from_slice(&buf[header_size..header_size + size]);
            assembly.next_odt += 1;
            if assembly.packet.len() < payload_offset + assembly.size {
                self.assembly[daq as usize] = Some(assembly);
                return;
            }
            Some(assembly) // Complete
        };

        // A VLSD sample in one DTO is passed without the fill bytes of the transport layer
        let (packet, lost, t) = match &assembly {
            Some(a) => (a.packet.as_slice(), a.lost, a.timestamp),
            None if daq_list.vlsd.is_some() => (&buf[..payload_offset + sample_size], lost, self.daq_timestamp[daq as usize]),
            None => (buf, lost, self.daq_timestamp[daq as usize]),
        };
        let time_ns = t * self.timestamp_resolution;
        self.last_timestamp_ns = self.last_timestamp_ns.max(time_ns);
        let sample = DaqSample {
            daq,
            daq_list,
            lost,
            timestamp: t,
            time_ns,
            packet,
            data: &packet[payload_offset..],
        };
        self.byte_count += sample.data.len(); // overall payload byte count
        self.event_count += 1; // overall count of complete samples

        for_each_writer(&mut self.writers, |w| w.write(&sample));
    }

    fn get_byte_count(&self) -> usize {
        self.byte_count
    }

    fn get_event_count(&self) -> usize {
        self.event_count
    }

    fn get_lost_count(&self) -> usize {
        self.lost_count
    }

    fn get_packet_count(&self) -> usize {
        self.packet_count
    }

    fn get_dropped_count(&self) -> usize {
        self.dropped_count
    }
}

//--------------------------------------------------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xcp_client::{A2lAddr, A2lConversion, A2lType, A2lTypeEncoding, OdtEntry, VlsdType};
    use std::sync::{Arc, Mutex};

    // Records what it gets
    #[derive(Default)]
    struct Recorder {
        log: Arc<Mutex<Vec<String>>>,
        fail_after: Option<usize>,
    }

    impl DaqWriter for Recorder {
        fn name(&self) -> &'static str {
            "Recorder"
        }
        fn start(&mut self, layout: &DaqLayout, start_ns: u64) -> io::Result<()> {
            self.log
                .lock()
                .unwrap()
                .push(format!("start {} {} {}", layout.payload_offset(), layout.packet_size(0), start_ns));
            Ok(())
        }
        fn write(&mut self, s: &DaqSample) -> io::Result<()> {
            let mut log = self.log.lock().unwrap();
            if self.fail_after.is_some_and(|n| log.len() > n) {
                return Err(io::Error::other("full"));
            }
            let value = s.daq_list.entries[0].decode(s.data).unwrap();
            log.push(format!("write {} {} {} {} {}", s.daq, s.lost, s.time_ns, s.packet.len(), value));
            Ok(())
        }
        fn stop(&mut self, stop_ns: u64) -> io::Result<()> {
            self.log.lock().unwrap().push(format!("stop {}", stop_ns));
            Ok(())
        }
    }

    fn daq_list() -> XcpDaqList {
        XcpDaqList {
            event_id: 1,
            event_name: None,
            entries: vec![OdtEntry {
                name: "x".to_string(),
                a2l_type: A2lType {
                    size: 2,
                    encoding: A2lTypeEncoding::Unsigned,
                },
                dim: [1, 1],
                a2l_addr: A2lAddr { ext: 0, addr: 0, event: Some(1) },
                conversion: A2lConversion::default(),
                offset: 0,
            }],
            odt_sizes: Vec::new(),
            vlsd: None,
            size: 2,
        }
    }

    // ODT 0, fill 0xAA, DAQ 0, timestamp, payload, 2 fill bytes of the transport layer
    fn packet(timestamp: u32, value: u16) -> Vec<u8> {
        let mut p = vec![0, 0xAA, 0, 0];
        p.extend(timestamp.to_le_bytes());
        p.extend(value.to_le_bytes());
        p.extend([0, 0]);
        p
    }

    #[test]
    fn test_daq_decoder() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut d = DaqDecoder::new();
        d.set_daq_properties(10, 4);
        d.set_writers(vec![Box::new(Recorder {
            log: Arc::clone(&log),
            fail_after: None,
        })]);
        d.start(vec![daq_list()], 0x1_0000_0000).unwrap();
        d.decode(0, &packet(5, 42));
        d.decode(3, &packet(7, 43));
        d.decode(0, &[1, 0xAA, 0, 0, 0, 0, 0, 0]); // ODT 1, ignored
        d.decode(0, &[0, 0xAA, 1, 0, 0, 0, 0, 0, 0, 0]); // DAQ 1, ignored
        d.decode(0, &[0, 0xAA, 0, 0, 0]); // too short, ignored
        d.stop();
        assert_eq!(
            *log.lock().unwrap(),
            ["start 8 10 42949672960", "write 0 0 42949673010 12 42", "write 0 3 42949673030 12 43", "stop 42949673030"]
        );
        assert_eq!(d.get_event_count(), 2);
        assert_eq!(d.get_byte_count(), 8);
        assert_eq!(d.get_lost_count(), 3);

        // A new measurement resets the lost count
        d.start(vec![daq_list()], 0).unwrap();
        assert_eq!(d.get_lost_count(), 0);
    }

    #[test]
    fn test_daq_decoder_gap_above_the_counter_range() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut d = DaqDecoder::new();
        d.set_daq_properties(1, 4);
        d.set_writers(vec![Box::new(Recorder {
            log: Arc::clone(&log),
            fail_after: None,
        })]);
        d.start(vec![daq_list()], 0).unwrap();
        // A packet every 20 us for 1.2 s
        let mut t = 0u32;
        for i in 0..60_000 {
            t += 20_000;
            d.decode(0, &packet(t, 1));
            if i % 500 == 0 {
                d.tick();
            }
        }
        // 2 s without packets: the counter shows 100000 modulo 65536. The first packet after it has no timestamp
        let lost = 100_000u32;
        t += lost * 20_000;
        d.decode(lost % 65536, &[0, 0xAA, 9, 0]);
        assert_eq!(d.get_lost_count(), lost as usize % 65536);
        d.decode(0, &packet(t + 20_000, 2));
        assert_eq!(d.get_lost_count(), lost as usize);
        assert_eq!(log.lock().unwrap().last().unwrap(), &format!("write 0 {} {} 12 2", 65536, t + 20_000));
        d.decode(0, &packet(t + 40_000, 3));
        assert_eq!(d.get_lost_count(), lost as usize);
    }

    #[test]
    fn test_daq_decoder_stall() {
        let mut d = DaqDecoder::new();
        d.start(vec![daq_list()], 0).unwrap();
        d.tick();
        d.last_tick = Instant::now().checked_sub(MAX_STALL / 2);
        d.tick();
        assert_eq!(d.stall(), None);
        d.last_tick = Instant::now().checked_sub(MAX_STALL);
        d.tick();
        d.tick();
        assert!(d.stall().unwrap() >= MAX_STALL);
        d.start(vec![daq_list()], 0).unwrap();
        assert_eq!(d.stall(), None);
    }

    // Events slower than half the 32 bit range: the timestamps follow the target's clock
    #[test]
    fn test_daq_decoder_slow_event() {
        const S: u64 = 1_000_000_000;
        for is_64bit in [true, false] {
            let mut d = DaqDecoder::new();
            d.set_daq_properties(1, 4);
            let start = 0x12_F000_0000u64;
            d.start(vec![daq_list()], start).unwrap();
            let mut t = start;
            for period in [3 * S, 5 * S, 7 * S, 30 * S] {
                // The clock once a second, as an answer to a command sent now
                for _ in 0..period / S {
                    t += S;
                    let clock = if is_64bit { t } else { t & 0xFFFF_FFFF };
                    d.clock(Instant::now(), clock, is_64bit);
                }
                // The sample waited for 100 ms
                d.decode(0, &packet((t - S / 10) as u32, 1));
                assert_eq!(d.daq_timestamp[0], t - S / 10, "period {period} ns, 64 bit {is_64bit}");
            }
        }
    }

    #[test]
    fn test_daq_decoder_failing_writer() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut d = DaqDecoder::new();
        d.set_daq_properties(1, 4);
        d.set_writers(vec![Box::new(Recorder {
            log: Arc::clone(&log),
            fail_after: Some(1),
        })]);
        d.start(vec![daq_list()], 0).unwrap();
        for i in 0..4 {
            d.decode(0, &packet(i, i as u16));
        }
        d.stop();
        // Removed after the first error, no stop
        assert_eq!(*log.lock().unwrap(), ["start 8 10 0", "write 0 0 0 12 0"]);
        assert_eq!(d.get_event_count(), 4);
    }

    // Records the payload of each sample: DAQ list, lost, time_ns, payload
    type PayloadLog = Arc<Mutex<Vec<(u16, u32, u64, Vec<u8>)>>>;
    struct PayloadRecorder {
        log: PayloadLog,
    }

    impl DaqWriter for PayloadRecorder {
        fn name(&self) -> &'static str {
            "PayloadRecorder"
        }
        fn start(&mut self, _layout: &DaqLayout, _start_ns: u64) -> io::Result<()> {
            Ok(())
        }
        fn write(&mut self, s: &DaqSample) -> io::Result<()> {
            if s.daq_list.odt_count() > 1 {
                assert_eq!(s.packet.len(), 8 + s.daq_list.size); // Reassembled: DAQ header and timestamp of ODT 0, payload without fill bytes
            }
            self.log.lock().unwrap().push((s.daq, s.lost, s.time_ns, s.data.to_vec()));
            Ok(())
        }
        fn stop(&mut self, _stop_ns: u64) -> io::Result<()> {
            Ok(())
        }
    }

    // DAQ packet of DAQ list daq, ODT odt, with a timestamp in ODT 0, 2 fill bytes of the transport layer
    fn odt_packet(daq: u16, odt: u8, timestamp: u32, payload: &[u8]) -> Vec<u8> {
        let mut p = vec![odt, 0xAA];
        p.extend(daq.to_le_bytes());
        if odt == 0 {
            p.extend(timestamp.to_le_bytes());
        }
        p.extend(payload);
        p.extend([0, 0]);
        p
    }

    // A DAQ list with 3 ODTs (4, 6 and 2 bytes) is reassembled to one sample, a sample with a lost ODT is dropped
    #[test]
    fn test_daq_decoder_more_odts() {
        let image = XcpDaqList {
            event_id: 1,
            event_name: None,
            entries: vec![OdtEntry {
                name: "image".to_string(),
                a2l_type: A2lType {
                    size: 1,
                    encoding: A2lTypeEncoding::Unsigned,
                },
                dim: [12, 1],
                a2l_addr: A2lAddr { ext: 0, addr: 0, event: Some(1) },
                conversion: A2lConversion::default(),
                offset: 0,
            }],
            odt_sizes: vec![4, 6, 2],
            vlsd: None,
            size: 12,
        };
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut d = DaqDecoder::new();
        d.set_daq_properties(1, 4);
        d.set_writers(vec![Box::new(PayloadRecorder { log: Arc::clone(&log) })]);
        d.start(vec![daq_list(), image], 0).unwrap();

        // Complete sample, interleaved with a sample of the DAQ list with one ODT
        d.decode(2, &odt_packet(1, 0, 10, &[0, 1, 2, 3]));
        d.decode(0, &odt_packet(1, 1, 0, &[4, 5, 6, 7, 8, 9]));
        d.decode(0, &odt_packet(0, 0, 11, &[42, 0]));
        d.decode(0, &odt_packet(1, 2, 0, &[10, 11]));
        // Lost packet: the sample is incomplete, the rest of it is ignored
        d.decode(0, &odt_packet(1, 0, 20, &[0, 1, 2, 3]));
        d.decode(1, &odt_packet(1, 2, 0, &[10, 11]));
        // Out of sequence: ODT 2 instead of ODT 1
        d.decode(0, &odt_packet(1, 0, 30, &[0, 1, 2, 3]));
        d.decode(0, &odt_packet(1, 2, 0, &[10, 11]));
        // ODT 0 before the last ODT of the previous sample, then complete
        d.decode(0, &odt_packet(1, 0, 40, &[0, 1, 2, 3]));
        d.decode(0, &odt_packet(1, 0, 50, &[9, 9, 9, 9]));
        d.decode(0, &odt_packet(1, 1, 0, &[8, 8, 8, 8, 8, 8]));
        d.decode(0, &odt_packet(1, 2, 0, &[7, 7]));
        // ODT number of a DAQ list with less ODTs, ignored
        d.decode(0, &odt_packet(1, 3, 0, &[0]));
        d.stop();

        assert_eq!(
            *log.lock().unwrap(),
            [
                (0, 0, 11, vec![42, 0, 0, 0]),
                (1, 2, 10, (0..12).collect::<Vec<u8>>()),
                (1, 0, 50, vec![9, 9, 9, 9, 8, 8, 8, 8, 8, 8, 7, 7]),
            ]
        );
        assert_eq!(d.get_event_count(), 3);
        assert_eq!(d.get_packet_count(), 12);
        assert_eq!(d.get_dropped_count(), 3);
        assert_eq!(d.get_lost_count(), 3);
        assert_eq!(d.get_byte_count(), 4 + 12 + 12);
    }

    // Records the data of each VLSD sample: lost, time_ns, payload (length and data)
    type VlsdLog = Arc<Mutex<Vec<(u32, u64, Vec<u8>)>>>;
    struct VlsdRecorder {
        log: VlsdLog,
    }

    impl DaqWriter for VlsdRecorder {
        fn name(&self) -> &'static str {
            "VlsdRecorder"
        }
        fn start(&mut self, _layout: &DaqLayout, _start_ns: u64) -> io::Result<()> {
            Ok(())
        }
        fn write(&mut self, s: &DaqSample) -> io::Result<()> {
            assert_eq!(s.packet.len(), 8 + s.data.len()); // Without fill bytes
            assert_eq!(s.daq_list.vlsd_data(s.data).map(|d| d.len() + 4), Some(s.data.len()));
            self.log.lock().unwrap().push((s.lost, s.time_ns, s.data.to_vec()));
            Ok(())
        }
        fn stop(&mut self, _stop_ns: u64) -> io::Result<()> {
            Ok(())
        }
        fn supports_vlsd(&self) -> bool {
            true
        }
    }

    // DTO of the VLSD DAQ list 0, the timestamp in ODT 0, fill bytes of the transport layer only in the last DTO of a sample
    fn vlsd_packet(odt: u8, timestamp: u32, payload: &[u8], fill: usize) -> Vec<u8> {
        let mut p = vec![odt, 0xAA, 0, 0];
        if odt == 0 {
            p.extend(timestamp.to_le_bytes());
        }
        p.extend(payload);
        p.extend(std::iter::repeat_n(0xEE, fill));
        p
    }

    // VLSD DAQ list with a 32 byte object: samples of variable size in one or more DTOs, fill bytes removed,
    // a sample with a lost DTO or a length above the maximum is dropped, a writer without VLSD support cancels the start
    #[test]
    fn test_daq_decoder_vlsd() {
        let vlsd = || XcpDaqList {
            event_id: 1,
            event_name: None,
            entries: vec![OdtEntry {
                name: "object".to_string(),
                a2l_type: A2lType {
                    size: 1,
                    encoding: A2lTypeEncoding::Blob,
                },
                dim: [32, 1],
                a2l_addr: A2lAddr { ext: 0, addr: 4, event: Some(1) },
                conversion: A2lConversion::default(),
                offset: 4,
            }],
            odt_sizes: Vec::new(),
            vlsd: Some(VlsdType::default()),
            size: 4 + 32,
        };
        let plain_log = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut d = DaqDecoder::new();
        d.set_daq_properties(1, 4);
        d.set_writers(vec![
            Box::new(VlsdRecorder { log: Arc::clone(&log) }),
            Box::new(Recorder {
                log: Arc::clone(&plain_log),
                fail_after: None,
            }),
        ]);
        let e = d.start(vec![vlsd()], 0).unwrap_err();
        assert_eq!(e.to_string(), "Recorder output: VLSD (variable length) signals are not supported");
        assert!(plain_log.lock().unwrap().is_empty());
        assert_eq!(d.counts(), (0, 0));

        d.set_writers(vec![Box::new(VlsdRecorder { log: Arc::clone(&log) })]);
        d.start(vec![vlsd()], 0).unwrap();
        assert_eq!(d.counts(), (1, 1));
        let data: Vec<u8> = (100..132).collect();
        let len = |n: u32| n.to_le_bytes().to_vec();

        // One DTO with 3 fill bytes
        d.decode(0, &vlsd_packet(0, 10, &[len(5), data[..5].to_vec()].concat(), 3));
        // Three DTOs, ODT numbers 0..2, fill bytes in the last one
        d.decode(0, &vlsd_packet(0, 20, &[len(12), data[..4].to_vec()].concat(), 0));
        d.decode(0, &vlsd_packet(1, 0, &data[4..10], 0));
        d.decode(0, &vlsd_packet(2, 0, &data[10..12], 2));
        // Length 0
        d.decode(0, &vlsd_packet(0, 30, &len(0), 0));
        // Length above the maximum of 32 bytes, dropped
        d.decode(0, &vlsd_packet(0, 40, &[len(33), data[..4].to_vec()].concat(), 0));
        // Lost DTO in the middle of a sample, dropped
        d.decode(0, &vlsd_packet(0, 50, &[len(12), data[..4].to_vec()].concat(), 0));
        d.decode(1, &vlsd_packet(2, 0, &data[10..12], 0));
        // Maximum length, 32 bytes in 2 DTOs
        d.decode(0, &vlsd_packet(0, 60, &[len(32), data[..20].to_vec()].concat(), 0));
        d.decode(0, &vlsd_packet(1, 0, &data[20..32], 0));
        d.stop();

        assert_eq!(
            *log.lock().unwrap(),
            [
                (0, 10, [len(5), data[..5].to_vec()].concat()),
                (0, 20, [len(12), data[..12].to_vec()].concat()),
                (0, 30, len(0)),
                (0, 60, [len(32), data.clone()].concat()),
            ]
        );
        assert_eq!(d.get_event_count(), 4);
        assert_eq!(d.get_dropped_count(), 2);
        assert_eq!(d.get_byte_count(), 9 + 16 + 4 + 36);
    }
}
