//--------------------------------------------------------------------------------------------------------------------------------------------------
// Module bin_reader
// Load and save XCPlite binary files (.BIN)

#![allow(clippy::type_complexity)]

use std::fs::File;

use std::io::{self, Read, Write};
use std::path::PathBuf;
use thiserror::Error;

pub mod bin_format;
use bin_format::read_context_list;
use bin_format::{BIN_SIGNATURE, BIN_VERSION};
use bin_format::{BinHeader, CalSegDescriptor, ContextDescriptor, EventDescriptor};

#[derive(Error, Debug)]
pub enum Bin2HexError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("Invalid file format: {0}")]
    InvalidFormat(String),

    #[error("Intel-Hex write error: {0}")]
    IntelHexWrite(#[from] ihex::WriterError),
}

// Get the context list from the enum conversion table conv.contexts.table of an XCPlite A2L file
// The table maps the context ids 1..n to the context names, 0 is "none"
// Returns None, if the A2L file has no context table or the table is not in the expected format
pub fn parse_a2l_context_table(a2l_text: &str) -> Option<Vec<ContextDescriptor>> {
    const BEGIN: &str = "/begin COMPU_VTAB conv.contexts.table";
    let start = a2l_text.find(BEGIN)? + BEGIN.len();
    let end = start + a2l_text[start..].find("/end COMPU_VTAB")?;
    let mut rest = a2l_text[start..end].trim_start();

    // Skip the long identifier, the conversion type and the number of value pairs
    rest = rest.strip_prefix('"')?;
    rest = rest[rest.find('"')? + 1..].trim_start();
    rest = rest.strip_prefix("TAB_VERB")?.trim_start();
    let count: usize = rest.split_whitespace().next()?.parse().ok()?;
    rest = rest[rest.find(char::is_whitespace)?..].trim_start();

    // Value pairs <id> "<name>", the ids must be 0..n in order
    let mut contexts = Vec::new();
    for id in 0..count {
        let sep = rest.find(char::is_whitespace)?;
        if rest[..sep].parse::<usize>().ok()? != id {
            return None;
        }
        rest = rest[sep..].trim_start().strip_prefix('"')?;
        let quote = rest.find('"')?;
        if id > 0 {
            contexts.push(ContextDescriptor {
                id: id as u16,
                app_id: 0,
                name: rest[..quote].to_string(),
            });
        }
        rest = rest[quote + 1..].trim_start();
    }
    Some(contexts)
}

// Write a BIN file in local mode (no application list)
// The context list follows the header, the events of a context reference it by context id (EventDescriptor::context)
pub fn write_bin_file(
    path: &PathBuf,
    epk: &str,
    events: &[EventDescriptor],
    calseg_data: &[(CalSegDescriptor, Vec<u8>)],
    contexts: &[ContextDescriptor],
) -> Result<(), Bin2HexError> {
    let mut file = File::create(path)?;

    // Create header
    let header = BinHeader {
        signature: BIN_SIGNATURE.to_string(),
        version: BIN_VERSION,
        event_count: events.len() as u16,
        calseg_count: calseg_data.len() as u16,
        app_count: 0,
        context_count: contexts.len() as u16,
        epk: epk.to_string(),
    };

    // Write header
    header.write_to(&mut file)?;

    // Write contexts
    for context in contexts {
        context.write_to(&mut file)?;
    }

    // Write events
    for event in events {
        event.write_to(&mut file)?;
    }

    // Write calibration segments
    for (desc, data) in calseg_data {
        desc.write_to(&mut file)?;
        file.write_all(data)?;
    }

    Ok(())
}

pub fn read_bin_file(path: &PathBuf) -> Result<(BinHeader, Vec<ContextDescriptor>, Vec<EventDescriptor>, Vec<(CalSegDescriptor, Vec<u8>)>), Bin2HexError> {
    let mut file = File::open(path)?;

    // Read header
    let header = BinHeader::read_from(&mut file)?;

    // Read contexts, they follow the header
    let contexts = read_context_list(&mut file, &header)?;

    // Read events
    let mut events = Vec::new();
    for _ in 0..header.event_count {
        events.push(EventDescriptor::read_from(&mut file)?);
    }

    // Read calibration segments
    let mut calseg_data = Vec::new();

    for _ in 0..header.calseg_count {
        let calseg_desc = CalSegDescriptor::read_from(&mut file)?;

        // Read calibration segment data
        let mut data = vec![0u8; calseg_desc.size as usize];
        file.read_exact(&mut data)?;

        calseg_data.push((calseg_desc, data));
    }

    Ok((header, contexts, events, calseg_data))
}

pub fn write_hex_file(path: &PathBuf, calseg_data: &[(CalSegDescriptor, Vec<u8>)]) -> Result<(), Bin2HexError> {
    let mut records = Vec::new();

    for (desc, data) in calseg_data {
        // Use the address from the descriptor
        let segment_address = desc.addr;

        log::debug!("Writing segment '{}' (index {}) at address 0x{:08X}", desc.name, desc.index, segment_address);

        // Create data records for this segment
        // Split into chunks (typically 16 or 32 bytes per record)
        const CHUNK_SIZE: usize = 32;

        for (chunk_idx, chunk) in data.chunks(CHUNK_SIZE).enumerate() {
            let chunk_address = segment_address + (chunk_idx * CHUNK_SIZE) as u32;

            // Handle extended linear address (32-bit addressing)
            let extended_addr = (chunk_address >> 16) as u16;
            if chunk_idx == 0 || (chunk_address & 0xFFFF) < CHUNK_SIZE as u32 {
                // Add Extended Linear Address record when upper 16 bits change
                records.push(ihex::Record::ExtendedLinearAddress(extended_addr));
            }

            // Add data record
            let lower_addr = (chunk_address & 0xFFFF) as u16;
            records.push(ihex::Record::Data {
                offset: lower_addr,
                value: chunk.to_vec(),
            });
        }
    }

    // Add end-of-file record
    records.push(ihex::Record::EndOfFile);

    // Write to file
    let hex_content = ihex::create_object_file_representation(&records)?;
    std::fs::write(path, hex_content)?;

    log::debug!("\nIntel-Hex file written successfully to: {}", path.display());
    log::debug!("Total records: {}", records.len());

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_a2l_context_table() {
        let a2l = "/begin COMPU_METHOD conv.contexts \"\" TAB_VERB \"%.0 \" \"\" COMPU_TAB_REF conv.contexts.table /end COMPU_METHOD\n\
                   /begin COMPU_VTAB conv.contexts.table \"\" TAB_VERB 3\n 0 \"none\" 1 \"Main\" 2 \"SigGen1\"\n/end COMPU_VTAB\n";
        let contexts = parse_a2l_context_table(a2l).unwrap();
        assert_eq!(contexts.len(), 2);
        assert_eq!((contexts[0].id, contexts[0].name.as_str()), (1, "Main"));
        assert_eq!((contexts[1].id, contexts[1].name.as_str()), (2, "SigGen1"));

        // No context table, wrong order of ids
        assert!(parse_a2l_context_table("/begin COMPU_VTAB conv.spans.table \"\" TAB_VERB 1\n 0 \"none\"\n/end COMPU_VTAB").is_none());
        assert!(parse_a2l_context_table("/begin COMPU_VTAB conv.contexts.table \"\" TAB_VERB 2\n 0 \"none\" 2 \"Main\"\n/end COMPU_VTAB").is_none());
    }

    #[test]
    fn test_write_read_bin_file_with_contexts() {
        let path = std::env::temp_dir().join(format!("xcpclient_bin_test_{}.bin", std::process::id()));
        let contexts = vec![
            ContextDescriptor {
                id: 1,
                app_id: 0,
                name: "ctx_a".to_string(),
            },
            ContextDescriptor {
                id: 2,
                app_id: 0,
                name: "ctx_b".to_string(),
            },
        ];
        let events = vec![
            EventDescriptor {
                id: 0,
                context: 0,
                cycle_time_ns: 0,
                priority: 0,
                app_id: 0,
                name: "mainloop".to_string(),
            },
            EventDescriptor {
                id: 1,
                context: 2,
                cycle_time_ns: 0,
                priority: 0,
                app_id: 0,
                name: "evt".to_string(),
            },
        ];
        let calsegs = vec![(
            CalSegDescriptor {
                index: 0,
                size: 4,
                addr: 0x80000000,
                app_id: 0,
                number: 0,
                name: "epk".to_string(),
            },
            vec![1, 2, 3, 4],
        )];
        write_bin_file(&path, "V1", &events, &calsegs, &contexts).unwrap();

        let file_size = std::fs::metadata(&path).unwrap().len();
        let (header, contexts_read, events_read, calsegs_read) = read_bin_file(&path).unwrap();
        std::fs::remove_file(&path).unwrap();

        // Header, 2 contexts, 2 events, 1 calibration segment with 4 bytes of data
        assert_eq!(file_size, 256 + 2 * 256 + 2 * 256 + 256 + 4);
        assert_eq!(header.version, BIN_VERSION);
        assert_eq!(header.context_count, 2);
        assert_eq!(contexts_read, contexts);
        assert_eq!(events_read[0].full_name(&contexts_read), "mainloop");
        assert_eq!(events_read[1].full_name(&contexts_read), "ctx_b.evt");
        assert_eq!(events_read[1].context, 2);
        assert_eq!(calsegs_read[0].0.number, 0);
        assert_eq!(calsegs_read[0].1, vec![1, 2, 3, 4]);
    }
}
