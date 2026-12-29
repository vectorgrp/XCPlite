//--------------------------------------------------------------------------------------------------------------------------------------------------
// Module console_writer — Prints DAQ measurement data to the console (xcpclient --mea without output file)
//
// One line per DAQ packet with event, DAQ list, lost packets, timestamp and the time since the last packet of the DAQ list,
// then one line per signal with its physical value and unit.
// A VLSD object (variable length) is printed with its length and its first bytes in hex.

use std::io::{self, Write};

#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};

use crate::daq_writer::{DaqLayout, DaqSample, DaqWriter};

// Number of array elements printed
const CONSOLE_ARRAY_ELEMENTS: usize = 16;

// Number of bytes of a VLSD object printed
const CONSOLE_VLSD_BYTES: usize = 16;

/// Prints measurement data as text: one line per sample, then one line per signal with its physical value and unit
pub struct ConsoleWriter<W: Write + Send> {
    writer: W,
    last_time_ns: Vec<u64>, // Last timestamp of each DAQ list
}

impl ConsoleWriter<io::Stdout> {
    /// A writer to stdout
    pub fn stdout() -> Self {
        ConsoleWriter::new(io::stdout())
    }
}

impl<W: Write + Send> ConsoleWriter<W> {
    /// A writer to any output
    pub fn new(writer: W) -> Self {
        ConsoleWriter { writer, last_time_ns: Vec::new() }
    }
}

impl<W: Write + Send> DaqWriter for ConsoleWriter<W> {
    fn name(&self) -> &'static str {
        "Console"
    }

    fn start(&mut self, layout: &DaqLayout, start_ns: u64) -> io::Result<()> {
        self.last_time_ns = vec![start_ns; layout.daq_lists.len()];
        Ok(())
    }

    fn write(&mut self, s: &DaqSample) -> io::Result<()> {
        let last = self.last_time_ns.get_mut(s.daq as usize).ok_or_else(|| io::Error::other("unknown DAQ list"))?;
        let delta_us = s.time_ns.saturating_sub(*last) / 1000;
        *last = s.time_ns;

        let w = &mut self.writer;
        match &s.daq_list.event_name {
            Some(name) => writeln!(
                w,
                "EVENT: {} (id={}, daq={}), lost={}, t={}ns (+{}us)",
                name, s.daq_list.event_id, s.daq, s.lost, s.time_ns, delta_us
            )?,
            None => writeln!(w, "EVENT: id={}, daq={}, lost={}, t={}ns (+{}us)", s.daq_list.event_id, s.daq, s.lost, s.time_ns, delta_us)?,
        }
        if s.daq_list.vlsd.is_some() {
            // VLSD object: length and the first bytes
            for entry in &s.daq_list.entries {
                let data = s.daq_list.vlsd_data(s.data).unwrap_or_default();
                let bytes = data.iter().take(CONSOLE_VLSD_BYTES).map(|b| format!("{:02X}", b)).collect::<Vec<_>>().join(" ");
                let more = if data.len() > CONSOLE_VLSD_BYTES { " ..." } else { "" };
                writeln!(w, " {} = {} bytes [{}{}]", entry.name, data.len(), bytes, more)?;
            }
            return Ok(());
        }
        for entry in &s.daq_list.entries {
            // Physical value: factor and offset applied, the label of an enum value
            // Array: the first CONSOLE_ARRAY_ELEMENTS elements in memory order (x fastest)
            let value = if entry.is_array() {
                entry.decode_array(s.data).map(|values| {
                    let mut text = values.iter().take(CONSOLE_ARRAY_ELEMENTS).map(|v| v.to_string()).collect::<Vec<_>>().join(" ");
                    if values.len() > CONSOLE_ARRAY_ELEMENTS {
                        text.push_str(&format!(" ... ({} elements)", values.len()));
                    }
                    format!("[{}]", text)
                })
            } else {
                entry.decode(s.data).map(|value| value.to_string())
            };
            let value = value.unwrap_or_else(|| {
                warn!("{}: {} not supported", entry.name, entry.a2l_type);
                String::new()
            });
            let unit = entry.conversion.unit();
            if unit.is_empty() {
                writeln!(w, " {} = {}", entry.name, value)?;
            } else {
                writeln!(w, " {} = {} {}", entry.name, value, unit)?;
            }
        }
        Ok(())
    }

    fn stop(&mut self, _stop_ns: u64) -> io::Result<()> {
        self.writer.flush()
    }

    fn supports_vlsd(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xcp_client::{A2lAddr, A2lConversion, A2lType, A2lTypeEncoding, OdtEntry, XcpDaqList};

    // An array is printed with its first CONSOLE_ARRAY_ELEMENTS elements
    #[test]
    fn test_console_writer_array() {
        let entry = |name: &str, dim: [u16; 2], offset: u16| OdtEntry {
            name: name.to_string(),
            a2l_type: A2lType {
                size: 1,
                encoding: A2lTypeEncoding::Unsigned,
            },
            dim,
            a2l_addr: A2lAddr { ext: 0, addr: 0, event: Some(0) },
            conversion: A2lConversion::default(),
            offset,
        };
        let layout = DaqLayout::new(
            4,
            1,
            vec![XcpDaqList {
                event_id: 3,
                event_name: Some("mainloop".to_string()),
                entries: vec![entry("short", [3, 1], 0), entry("long", [5, 4], 3)],
                odt_sizes: Vec::new(),
                vlsd: None,
                size: 23,
            }],
        );
        let mut w = ConsoleWriter::new(Vec::new());
        w.start(&layout, 0).unwrap();
        let data: Vec<u8> = (0..23).collect();
        let sample = DaqSample {
            daq: 0,
            daq_list: &layout.daq_lists[0],
            lost: 0,
            timestamp: 1000,
            time_ns: 1000,
            packet: &data,
            data: &data,
        };
        w.write(&sample).unwrap();
        let text = String::from_utf8(w.writer).unwrap();
        let lines: Vec<&str> = text.lines().skip(1).collect();
        assert_eq!(lines, [" short = [0 1 2]", " long = [3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 ... (20 elements)]"]);
    }

    // A VLSD object is printed with its length and its first CONSOLE_VLSD_BYTES bytes in hex
    #[test]
    fn test_console_writer_vlsd() {
        let layout = DaqLayout::new(
            4,
            1,
            vec![XcpDaqList {
                event_id: 3,
                event_name: None,
                entries: vec![OdtEntry {
                    name: "cloud".to_string(),
                    a2l_type: A2lType {
                        size: 1,
                        encoding: A2lTypeEncoding::Blob,
                    },
                    dim: [64, 1],
                    a2l_addr: A2lAddr { ext: 0, addr: 4, event: Some(3) },
                    conversion: A2lConversion::default(),
                    offset: 4,
                }],
                odt_sizes: Vec::new(),
                vlsd: Some(crate::xcp_client::VlsdType::default()),
                size: 68,
            }],
        );
        let mut w = ConsoleWriter::new(Vec::new());
        assert!(w.supports_vlsd());
        w.start(&layout, 0).unwrap();
        for length in [20u32, 2] {
            let data: Vec<u8> = length.to_le_bytes().into_iter().chain((0..length as u8).map(|b| b + 0xA0)).collect();
            let sample = DaqSample {
                daq: 0,
                daq_list: &layout.daq_lists[0],
                lost: 0,
                timestamp: 1000,
                time_ns: 1000,
                packet: &data,
                data: &data,
            };
            w.write(&sample).unwrap();
        }
        let text = String::from_utf8(w.writer).unwrap();
        let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with("EVENT")).collect();
        assert_eq!(
            lines,
            [" cloud = 20 bytes [A0 A1 A2 A3 A4 A5 A6 A7 A8 A9 AA AB AC AD AE AF ...]", " cloud = 2 bytes [A0 A1]"]
        );
    }
}
