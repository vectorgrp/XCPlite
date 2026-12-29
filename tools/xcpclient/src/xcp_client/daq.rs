//--------------------------------------------------------------------------------------------------------------------------------------------------
// daq.rs — DAQ measurement object management and start/stop

#![allow(dead_code)]

#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};

use std::error::Error;

use super::*;

// Limits of the DAQ setup
const MAX_DAQ_COUNT: usize = 1024; // DAQ lists
const MAX_ODT_ENTRY_COUNT: usize = 0x7B; // ODT entries in an ODT
const MAX_ODT_COUNT: usize = 0xFB; // ODTs in a DAQ list, the ODT number is the PID of the DAQ packet, 0xFC..0xFF are the PIDs of EV, SERV, ERR and RES packets

// XCPlite supports VLSD DAQ lists from V2.5, driver version (major << 4) | minor
const VLSD_MIN_DRIVER_VERSION: u8 = 0x25;

// Signals of the span record of a context: <context>.span, <context>.level, <context>.span_dt and <context>.thread
const SPAN_RECORD_SUFFIXES: [&str; 4] = ["span", "level", "span_dt", "thread"];

/// A block of memory which is measured with one ODT entry
/// The signals in a block are adjacent in memory
#[derive(Debug, Clone, Copy, PartialEq)]
struct DaqBlock {
    ext: u8,
    addr: u32,
    size: usize,
}

/// A DAQ list with its ODTs, ODT entries and signals
#[derive(Debug, PartialEq)]
struct DaqListPlan {
    event: u16,
    blocks: Vec<DaqBlock>,        // ODT entries of all ODTs
    odt_blocks: Vec<usize>,       // Number of ODT entries (blocks) of each ODT, one ODT for a DAQ list with more than one signal
    signals: Vec<(usize, usize)>, // Measurement object index and offset in the payload of the DAQ list (all ODTs), sorted by index
    size: usize,                  // Payload size in bytes of all ODTs, the maximum for a VLSD DAQ list
    vlsd: bool,                   // VLSD DAQ list, see docs/VLSD.md
}

impl DaqListPlan {
    /// Payload size of each ODT
    fn odt_sizes(&self) -> Vec<usize> {
        let mut blocks = self.blocks.iter();
        self.odt_blocks.iter().map(|&n| blocks.by_ref().take(n).map(|b| b.size).sum()).collect()
    }
}

/// Split a large signal (larger than one ODT entry) into the ODT entries of the ODTs of a dedicated DAQ list
/// The first ODT holds max_odt_size bytes, the others max_odt_size + DAQ_TIMESTAMP_SIZE (no timestamp), each ODT at most
/// max_odt_entry_count ODT entries of up to max_odt_entry_size bytes. Returns the blocks and the number of blocks of each ODT.
fn split_large_signal(m: &XcpClientMeasurementObject, max_odt_entry_count: usize, max_odt_entry_size: usize, max_odt_size: usize) -> Result<(Vec<DaqBlock>, Vec<usize>), String> {
    let A2lAddr { ext, addr, .. } = m.a2l_addr;
    let size = m.size();
    let mut blocks = Vec::new();
    let mut odt_blocks = Vec::new();
    let mut offset = 0;
    while offset < size {
        if odt_blocks.len() >= MAX_ODT_COUNT {
            return Err(format!(
                "Measurement object {} is too large: {} bytes, a signal can not be split over DAQ lists and a DAQ list holds {} ODTs, {} bytes",
                m.name, size, MAX_ODT_COUNT, offset
            ));
        }
        let capacity = if odt_blocks.is_empty() { max_odt_size } else { max_odt_size + DAQ_TIMESTAMP_SIZE };
        let (mut used, mut count) = (0, 0);
        while offset < size && used < capacity && count < max_odt_entry_count {
            let block_size = max_odt_entry_size.min(capacity - used).min(size - offset);
            blocks.push(DaqBlock {
                ext,
                addr: addr.wrapping_add(offset as u32),
                size: block_size,
            });
            offset += block_size;
            used += block_size;
            count += 1;
        }
        odt_blocks.push(count);
    }
    Ok((blocks, odt_blocks))
}

/// Distribute the measurement objects to DAQ lists and ODT entries
/// Returns the DAQ lists, sorted by event id
///
/// Signals of an event which are adjacent in memory (same address extension, no gap) are merged to a block, which is measured
/// with one ODT entry of up to max_odt_entry_size bytes (limit of the XCP server). This saves DAQ memory and copy operations in
/// the XCP server.
///
/// A large signal (an array larger than one ODT entry or than one ODT) is measured with a dedicated DAQ list, it is not merged or
/// mixed with other signals. It is split into consecutive ODT entries of up to max_odt_entry_size bytes, in as many ODTs as needed
/// (split_large_signal), its parts are addressed as address + offset: the object is contiguous in memory and the address encodings
/// of XCPlite are linear. The ODT entries and ODTs are consecutive in the payload of the DAQ list, so the signal is contiguous in
/// the reassembled payload. A signal can not be split over several DAQ lists, it has to fit into MAX_ODT_COUNT ODTs.
///
/// A DAQ list with other signals has one ODT. An event with more ODT entries than fit into one ODT (max_odt_entry_count entries,
/// max_odt_size bytes) gets as many DAQ lists as needed. The XCP server samples all DAQ lists of an event with the same timestamp.
///
/// The signals are in address order in the DAQ packet, the span record of a context is moved to the front, because it has to be
/// in one DAQ list (it is decoded as a whole). The order of the signals in a DAQ list is the order of the measurement objects.
///
/// A VLSD object (vlsd_length) gets a dedicated VLSD DAQ list with one ODT and one ODT entry, which points to its 32 bit length
/// field. The XCP server sends the length and the data in as many DTOs as needed (docs/VLSD.md), the object is at offset
/// VLSD_LENGTH_SIZE in the payload.
fn split_daq_lists(objects: &[XcpClientMeasurementObject], max_odt_entry_count: usize, max_odt_entry_size: usize, max_odt_size: usize) -> Result<Vec<DaqListPlan>, String> {
    if max_odt_entry_size == 0 || max_odt_size == 0 || max_odt_entry_count == 0 {
        return Err("The XCP server supports no ODT entries or no DAQ packet payload (MAX_ODT_ENTRY_SIZE_DAQ, MAX_DTO)".to_string());
    }
    // A small signal fits into one ODT entry, a large signal (all elements of an array) gets a dedicated DAQ list
    let max_block_size = max_odt_entry_size.min(max_odt_size);
    let is_large = |m: &XcpClientMeasurementObject| m.size() > max_block_size;
    let is_vlsd = |m: &XcpClientMeasurementObject| m.vlsd_length.is_some();

    // Events, sorted by event id
    let mut events: Vec<u16> = objects.iter().filter_map(|m| m.a2l_addr.event).collect();
    events.sort_unstable();
    events.dedup();

    let mut daq_lists: Vec<DaqListPlan> = Vec::new();
    for event in events {
        // Large signals of this event, each in a dedicated DAQ list behind the DAQ lists of the other signals
        let vlsd: Vec<usize> = (0..objects.len()).filter(|&i| objects[i].a2l_addr.event == Some(event) && is_vlsd(&objects[i])).collect();
        let large: Vec<usize> = (0..objects.len())
            .filter(|&i| objects[i].a2l_addr.event == Some(event) && !is_vlsd(&objects[i]) && is_large(&objects[i]))
            .collect();
        let mut indices: Vec<usize> = (0..objects.len())
            .filter(|&i| objects[i].a2l_addr.event == Some(event) && !is_vlsd(&objects[i]) && !is_large(&objects[i]))
            .collect();

        // Sort by address, the span record of a context to the front
        let contexts: Vec<&str> = indices.iter().filter_map(|&i| objects[i].name.strip_suffix(".span")).collect();
        let is_span_record = |i: usize| {
            contexts.iter().any(|context| {
                objects[i]
                    .name
                    .strip_prefix(context)
                    .and_then(|s| s.strip_prefix('.'))
                    .is_some_and(|s| SPAN_RECORD_SUFFIXES.contains(&s))
            })
        };
        indices.sort_by_key(|&i| (!is_span_record(i), objects[i].a2l_addr.ext, objects[i].a2l_addr.addr, i));

        // Merge adjacent signals to blocks
        // A block does not cross a 32 KiB boundary of the address: the address may be an encoded value with a signed offset
        // in its lower bits (XCPlite event relative addressing), where consecutive addresses are not adjacent in memory
        let mut blocks: Vec<(DaqBlock, Vec<usize>)> = Vec::new();
        for i in indices {
            let A2lAddr { ext, addr, .. } = objects[i].a2l_addr;
            let size = objects[i].size();
            if let Some((block, signals)) = blocks.last_mut() {
                let end = addr as u64 + size as u64;
                if block.ext == ext
                    && block.addr as u64 + block.size as u64 == addr as u64
                    && block.size + size <= max_block_size
                    && end > 0
                    && (block.addr as u64 >> 15) == ((end - 1) >> 15)
                    && is_span_record(signals[0]) == is_span_record(i)
                {
                    block.size += size;
                    signals.push(i);
                    continue;
                }
            }
            blocks.push((DaqBlock { ext, addr, size }, vec![i]));
        }

        // Fill the DAQ lists with the blocks
        let new_daq_list = || DaqListPlan {
            event,
            blocks: Vec::new(),
            odt_blocks: Vec::new(),
            signals: Vec::new(),
            size: 0,
            vlsd: false,
        };
        let one_odt = |mut daq_list: DaqListPlan| {
            daq_list.odt_blocks = vec![daq_list.blocks.len()];
            daq_list
        };
        let mut daq_list = new_daq_list();
        for (block, signals) in blocks {
            if daq_list.blocks.len() >= max_odt_entry_count || daq_list.size + block.size > max_odt_size {
                daq_lists.push(one_odt(std::mem::replace(&mut daq_list, new_daq_list())));
            }
            for i in signals {
                daq_list.signals.push((i, daq_list.size + (objects[i].a2l_addr.addr - block.addr) as usize));
            }
            daq_list.blocks.push(block);
            daq_list.size += block.size;
        }
        if !daq_list.blocks.is_empty() {
            daq_lists.push(one_odt(daq_list));
        }

        // Large signals: a dedicated DAQ list with as many ODTs as needed
        for i in large {
            let (blocks, odt_blocks) = split_large_signal(&objects[i], max_odt_entry_count, max_odt_entry_size, max_odt_size)?;
            daq_lists.push(DaqListPlan {
                event,
                blocks,
                odt_blocks,
                signals: vec![(i, 0)],
                size: objects[i].size(),
                vlsd: false,
            });
        }

        // VLSD objects: a dedicated VLSD DAQ list, the ODT entry is the length field
        for i in vlsd {
            let Some(A2lAddr { ext, addr, .. }) = objects[i].vlsd_length else { continue };
            daq_lists.push(DaqListPlan {
                event,
                blocks: vec![DaqBlock {
                    ext,
                    addr,
                    size: VLSD_LENGTH_SIZE,
                }],
                odt_blocks: vec![1],
                signals: vec![(i, VLSD_LENGTH_SIZE)],
                size: VLSD_LENGTH_SIZE + objects[i].size(),
                vlsd: true,
            });
        }
    }
    for daq_list in &mut daq_lists {
        daq_list.signals.sort_unstable();
    }

    if daq_lists.len() > MAX_DAQ_COUNT {
        return Err(format!("Too many DAQ lists needed: {}, limit is {}", daq_lists.len(), MAX_DAQ_COUNT));
    }
    Ok(daq_lists)
}

/// Description of a measurable object
#[derive(Debug, Clone)]
pub struct XcpMeasurementInfo {
    /// Name in the A2L file
    pub name: String,
    /// Address with the fixed or default event, if there is one
    pub a2l_addr: A2lAddr,
    /// Type of one element
    pub a2l_type: A2lType,
    /// Array dimensions x, y (MATRIX_DIM), [1, 1] for a scalar
    pub dim: [u16; 2],
    /// Unit, empty if there is none
    pub unit: String,
    /// Comment (the long identifier of the A2L object), empty if there is none
    pub comment: String,
    /// Name of the event, None if the object has no event or the event is not in the event list
    pub event_name: Option<String>,
    /// The object is a CHARACTERISTIC or an AXIS_PTS with an event
    pub characteristic: bool,
    /// The labels of an enum (COMPU_VTAB): raw value and label, None if the object is no enum
    pub labels: Option<Vec<(i64, String)>>,
}

/// A registry instance is an array of structs which is not unrolled into basic type instances, because it has more elements than
/// the flatten array limit of the registry (--max-struct-array). It can not be measured or calibrated, xcp_client handles basic types only
pub(crate) fn is_struct_array(instance: &xcp_registry::McInstance) -> bool {
    instance.get_typedef_name().is_some()
}

/// A registry instance is a calibration object, if it is a CHARACTERISTIC or an AXIS_PTS (the points of a shared axis of curves and
/// maps), see is_calibration_type, and not an array of structs, see is_struct_array
pub(crate) fn is_characteristic(instance: &xcp_registry::McInstance) -> bool {
    is_calibration_type(instance) && !is_struct_array(instance)
}

/// A registry instance is of a calibration object type: a CHARACTERISTIC or an AXIS_PTS
pub(crate) fn is_calibration_type(instance: &xcp_registry::McInstance) -> bool {
    matches!(instance.object_type(), xcp_registry::McObjectType::Characteristic | xcp_registry::McObjectType::Axis)
}

/// A registry instance is measurable, if it is a MEASUREMENT, or a CHARACTERISTIC or AXIS_PTS with an event
/// and not an array of structs, see is_struct_array
/// (IF_DATA XCP DAQ_EVENT with a fixed event or a default event list, the A2L reader takes the first event of the list)
pub(crate) fn is_measurable(instance: &xcp_registry::McInstance) -> bool {
    if is_struct_array(instance) {
        return false;
    }
    match instance.object_type() {
        xcp_registry::McObjectType::Measurement => true,
        xcp_registry::McObjectType::Characteristic | xcp_registry::McObjectType::Axis => instance.event_id().is_some(),
        _ => false,
    }
}

/// A registry instance is an array, if it has more than one element (MATRIX_DIM)
fn is_array(instance: &xcp_registry::McInstance) -> bool {
    instance.x_dim() > 1 || instance.y_dim() > 1
}

/// A registry instance may be larger than one DAQ list, if it is an array or a BLOB
fn may_exceed_daq_list(instance: &xcp_registry::McInstance) -> bool {
    is_array(instance) || matches!(instance.value_type(), xcp_registry::McValueType::Blob { .. })
}

impl XcpClient {
    //------------------------------------------------------------------------
    // XcpMeasurementObject, XcpMeasurementObjectHandle (index pointer to XcpMeasurementObject)

    /// Find a measurable instance by name in the registry
    /// Returns None and logs the reason, if the instance does not exist or is not measurable, see is_measurable
    fn measurable_instance(&self, name: &str) -> Option<&xcp_registry::McInstance> {
        let registry = self.registry.as_ref()?;
        let Some(instance) = registry.instance_list.get_instance(name, xcp_registry::McObjectType::Unspecified, None) else {
            debug!("Measurement {} not found", name);
            return None;
        };
        if !is_measurable(instance) {
            warn!("{} is a {:?} without event (IF_DATA DAQ_EVENT), it can not be measured", name, instance.object_type());
            return None;
        }
        Some(instance)
    }

    /// Measurement object of a registry instance, the fixed or default event of the instance or the default event of the client
    fn measurement_object_from_instance(&self, name: &str, instance: &xcp_registry::McInstance) -> XcpClientMeasurementObject {
        let registry = self.registry.as_ref().unwrap();
        let (ext, addr) = instance.get_address().get_a2l_addr(registry);
        let event = instance.event_id().or(self.default_event);
        let a2l_addr: A2lAddr = A2lAddr { ext, addr, event };
        let a2l_type: A2lType = A2lType {
            size: instance.value_size(),
            encoding: instance.value_type().into(),
        };
        let conversion = A2lConversion::from(instance);
        XcpClientMeasurementObject::new(name, a2l_addr, a2l_type, conversion)
            .with_dim([instance.x_dim(), instance.y_dim()])
            .with_vlsd_length(self.vlsd_length(name, instance))
    }

    /// Type of the data of the VLSD object of a VLSD DAQ list, from the annotation of its BLOB
    fn vlsd_type(&self, plan: &DaqListPlan) -> VlsdType {
        let registry = self.registry.as_ref();
        let instance = plan.signals.first().and_then(|&(i, _)| {
            registry?
                .instance_list
                .get_instance(&self.measurement_object_list[i].name, xcp_registry::McObjectType::Measurement, None)
        });
        match instance.map(|instance| instance.value_type()) {
            Some(xcp_registry::McValueType::Blob { idl, .. }) => VlsdType::from_annotation(idl.as_str()),
            _ => VlsdType::default(),
        }
    }

    /// Address of the length field of a VLSD object, None if the instance is measured with its maximum size
    /// A BLOB is a VLSD object, if there is a measurement <name>.length (XCPlite, docs/VLSD.md) and the XCP server supports
    /// VLSD DAQ lists (driver version >= 0x25, XCPlite V2.5)
    fn vlsd_length(&self, name: &str, instance: &xcp_registry::McInstance) -> Option<A2lAddr> {
        if !matches!(instance.value_type(), xcp_registry::McValueType::Blob { .. }) || self.driver_version < VLSD_MIN_DRIVER_VERSION {
            return None;
        }
        let registry = self.registry.as_ref()?;
        let length_name = format!("{name}.length");
        let length = registry.instance_list.get_instance(&length_name, xcp_registry::McObjectType::Measurement, None)?;
        if length.value_size() != VLSD_LENGTH_SIZE || length.event_id() != instance.event_id() {
            warn!(
                "{} is not the length of the VLSD object {}, size or event differ, measured with its maximum size",
                length_name, name
            );
            return None;
        }
        let (ext, addr) = length.get_address().get_a2l_addr(registry);
        Some(A2lAddr {
            ext,
            addr,
            event: instance.event_id(),
        })
    }

    /// Maximum payload of a DAQ packet (one ODT): MAX_DTO without the DAQ header and the timestamp, 0 before connect
    fn max_odt_size(&self) -> usize {
        (self.max_dto_size as usize).saturating_sub(self.daq_header_size as usize + DAQ_TIMESTAMP_SIZE)
    }

    /// Maximum size of a signal: the payload of a DAQ list with MAX_ODT_COUNT ODTs, as split_large_signal fills them, 0 before connect
    fn max_signal_size(&self) -> usize {
        let max_odt_size = self.max_odt_size();
        if max_odt_size == 0 {
            return 0;
        }
        let max_entries_size = MAX_ODT_ENTRY_COUNT * self.max_odt_entry_size as usize;
        max_odt_size.min(max_entries_size) + (MAX_ODT_COUNT - 1) * (max_odt_size + DAQ_TIMESTAMP_SIZE).min(max_entries_size)
    }

    /// Arrays and BLOBs are supported up to the maximum payload of a DAQ list, a signal can not be split over DAQ lists
    fn is_supported_size(&self, o: &XcpClientMeasurementObject) -> bool {
        o.size() <= self.max_signal_size()
    }

    /// Create a measurement object by name from the registry
    /// The instance must be measurable (see is_measurable), an array must fit into one DAQ list (max_signal_size)
    /// Returns None and logs the reason, if the instance can not be measured
    pub fn create_measurement_object(&mut self, name: &str) -> Option<XcpMeasurementObjectHandle> {
        let instance = self.measurable_instance(name)?;
        let o = self.measurement_object_from_instance(name, instance);
        if may_exceed_daq_list(instance) && o.vlsd_length.is_none() && !self.is_supported_size(&o) {
            warn!(
                "{} is an array [{}x{}] or BLOB of {} bytes, objects larger than one DAQ list ({} bytes) can not be measured, skipped",
                name,
                instance.x_dim(),
                instance.y_dim(),
                o.size(),
                self.max_signal_size()
            );
            return None;
        }
        // Measurement objects without a fixed event (global variables) are measured with the default event, if specified
        if o.a2l_addr.event.is_none() {
            log::warn!(
                "Measurement object {} has no event and no default event is specified (--default-event), addr = {}:0x{:0X}",
                name,
                o.a2l_addr.ext,
                o.a2l_addr.addr
            );
            return None;
        }
        debug!("Create measurement object {}: addr = {:08X} type = {:?}", name, o.a2l_addr.addr, o.a2l_type);
        debug!("-> {:?} ", o);
        self.measurement_object_list.push(o);
        Some(XcpMeasurementObjectHandle(self.measurement_object_list.len() - 1))
    }

    /// Description of a measurable instance for --list-mea: name, address, event and type of the measurement object,
    /// marked if it is a characteristic or an array, None if it can not be measured
    pub fn describe_measurement(&self, name: &str) -> Option<String> {
        let instance = self.measurable_instance(name)?;
        let o = self.measurement_object_from_instance(name, instance);
        let mut s = format!("{} {} {}", o.get_name(), o.get_a2l_addr(), o.get_a2l_type());
        if is_array(instance) {
            s.push_str(&format!(" [{}x{}]", instance.x_dim(), instance.y_dim()));
        }
        if instance.object_type() == xcp_registry::McObjectType::Characteristic {
            s.push_str(" characteristic");
        } else if instance.object_type() == xcp_registry::McObjectType::Axis {
            s.push_str(" axis");
        }
        if o.vlsd_length.is_some() {
            s.push_str(" VLSD");
        } else if may_exceed_daq_list(instance) && !self.is_supported_size(&o) {
            s.push_str(", larger than one DAQ list, can not be measured");
        }
        Some(s)
    }

    /// Description of a measurable instance as data: address, event, type, dimensions and unit, None if it can not be measured
    pub fn measurement_info(&self, name: &str) -> Option<XcpMeasurementInfo> {
        let instance = self.measurable_instance(name)?;
        let o = self.measurement_object_from_instance(name, instance);
        Some(XcpMeasurementInfo {
            name: o.get_name().to_string(),
            a2l_addr: o.get_a2l_addr(),
            a2l_type: o.get_a2l_type(),
            dim: [instance.x_dim(), instance.y_dim()],
            unit: o.get_conversion().unit().to_string(),
            comment: instance.comment().to_string(),
            event_name: o.get_a2l_addr().event.and_then(|event| self.event_name(event)),
            characteristic: is_calibration_type(instance),
            labels: o.get_conversion().enum_labels().map(<[_]>::to_vec),
        })
    }

    /// The object is a calibration object (CHARACTERISTIC or AXIS_PTS), None if there is no object with this name
    pub fn is_characteristic(&self, name: &str) -> Option<bool> {
        let registry = self.registry.as_ref()?;
        let instance = registry.instance_list.get_instance(name, xcp_registry::McObjectType::Unspecified, None)?;
        Some(is_calibration_type(instance))
    }

    /// Upload the current value of a measurement or calibration object from the XCP server (polling, SHORT_UPLOAD)
    /// Returns the physical values of all elements with the unit, one value for a scalar
    /// The object does not need an event. Whether its address can be uploaded is decided by the XCP server
    pub async fn upload_value(&mut self, name: &str) -> Result<(Vec<A2lValue>, String), Box<dyn Error>> {
        let registry = self.registry()?;
        let Some(instance) = registry.instance_list.get_instance(name, xcp_registry::McObjectType::Unspecified, None) else {
            return Err(Box::new(XcpError::new(ERROR_NOT_FOUND, 0)) as Box<dyn Error>);
        };
        if is_struct_array(instance) {
            return Err(format!("{} is an array of structs which is not unrolled (--max-struct-array), it can not be uploaded", name).into());
        }
        let o = self.measurement_object_from_instance(name, instance);
        let size = o.size();
        if size == 0 {
            return Err(format!("{} has no bytes to upload", name).into());
        }
        let a2l_addr = o.get_a2l_addr();
        let a2l_type = o.get_a2l_type();
        let data = self.upload_bytes(a2l_addr.ext, a2l_addr.addr, size).await?;
        let values: Option<Vec<A2lValue>> = data
            .chunks_exact(a2l_type.size.max(1))
            .map(|bytes| a2l_type.decode(bytes).map(|raw| o.get_conversion().convert(raw)))
            .collect();
        match values {
            Some(values) if !values.is_empty() => Ok((values, o.get_conversion().unit().to_string())),
            _ => Err(format!("{} is not a basic type value ({})", name, a2l_type).into()),
        }
    }

    /// The measurement object of a handle
    pub fn get_measurement_object(&self, handle: XcpMeasurementObjectHandle) -> &XcpClientMeasurementObject {
        &self.measurement_object_list[handle.0]
    }

    /// Unique name of the fixed or default event of a measurable instance, None if it has none or the event is not in the registry event list
    pub fn measurement_event_name(&self, name: &str) -> Option<String> {
        let registry = self.registry.as_ref()?;
        let instance = registry.instance_list.get_instance(name, xcp_registry::McObjectType::Unspecified, None)?;
        if !is_measurable(instance) {
            return None;
        }
        self.event_name(instance.event_id()?)
    }

    //------------------------------------------------------------------------
    // DAQ event names

    /// Unique name of an event from the registry event list (with instance index), None if the event is not in the list
    fn event_name(&self, event: u16) -> Option<String> {
        self.registry
            .as_ref()
            .and_then(|reg| reg.event_list.find_event_id(event).map(|e| e.get_unique_name(reg).into_owned()))
    }

    //------------------------------------------------------------------------
    // DAQ init, start, stop

    /// Get clock resolution in ns
    pub fn get_timestamp_resolution(&self) -> u64 {
        self.timestamp_resolution_ns
    }

    /// Start DAQ
    /// Write the ODT entries of an ODT, the DAQ pointer is set to its first ODT entry
    /// WRITE_DAQ_MULTIPLE with up to (MAX_CTO - 2) / 8 ODT entries per command, WRITE_DAQ if the XCP server does not support it:
    /// the first ERR_CMD_UNKNOWN switches to WRITE_DAQ for the rest of the session, the DAQ pointer is unchanged then
    async fn write_odt_entries(&mut self, daq: u16, odt: usize, blocks: &[DaqBlock]) -> Result<(), Box<dyn Error>> {
        let max_entries = (self.max_cto_size as usize).saturating_sub(2) / 8;
        let mut i = 0;
        while i < blocks.len() {
            if self.write_daq_multiple && max_entries > 1 {
                let chunk: Vec<(u8, u32, u8)> = blocks[i..blocks.len().min(i + max_entries)].iter().map(|b| (b.ext, b.addr, b.size as u8)).collect();
                debug!("WRITE_DAQ_MULTIPLE daq={}, odt={}, idx={}, count={}", daq, odt, i, chunk.len());
                match self.write_daq_multiple(&chunk).await {
                    Ok(()) => {
                        i += chunk.len();
                        continue;
                    }
                    Err(e) if e.downcast_ref::<XcpError>().is_some_and(|e| e.get_error_code() == CRC_CMD_UNKNOWN) => {
                        info!("XCP server does not support WRITE_DAQ_MULTIPLE, using WRITE_DAQ");
                        self.write_daq_multiple = false;
                    }
                    Err(e) => return Err(e),
                }
            }
            let b = &blocks[i];
            debug!("WRITE_DAQ daq={}, odt={}, ext={}, addr=0x{:08X}, size={}", daq, odt, b.ext, b.addr, b.size);
            self.write_daq(b.ext, b.addr, b.size as u8).await?;
            i += 1;
        }
        Ok(())
    }

    /// Set up the DAQ lists for the measurement objects and start the measurement
    pub async fn start_measurement(&mut self) -> Result<(), Box<dyn Error>> {
        debug!("Start measurement");

        // Distribute the signals to DAQ lists, an event may need more than one
        // Limits are checked here, before the DAQ setup of the XCP server is changed
        // Payload of the ODT: MAX_DTO without the DAQ header and the timestamp
        let max_odt_size = self.max_odt_size();
        let daq_list_plan = split_daq_lists(&self.measurement_object_list, MAX_ODT_ENTRY_COUNT, self.max_odt_entry_size as usize, max_odt_size)?;
        let daq_count: u16 = daq_list_plan.len() as u16;
        debug!("daq count = {}", daq_count);
        let mut daq_lists: Vec<XcpDaqList> = Vec::with_capacity(daq_list_plan.len());

        // Alloc the DAQ lists
        self.free_daq().await?;
        self.alloc_daq(daq_count).await?;
        debug!("alloc_daq count={}", daq_count);

        // Alloc the ODTs of each DAQ list, one ODT for a DAQ list with more than one signal, more for a large signal
        for daq in 0..daq_count {
            let odt_count = daq_list_plan[daq as usize].odt_blocks.len();
            self.alloc_odt(daq, odt_count as u8).await?;
            debug!("Alloc daq={}, odt_count={}", daq, odt_count);
        }

        // Alloc ODT entries (block count) for each ODT of each DAQ list
        for daq in 0..daq_count {
            for (odt, &odt_entry_count) in daq_list_plan[daq as usize].odt_blocks.iter().enumerate() {
                self.alloc_odt_entries(daq, odt as u8, odt_entry_count as u8).await?;
                debug!("Alloc odt_entries: daq={}, odt={}, odt_entry_count={}", daq, odt, odt_entry_count);
            }
        }

        // Create all ODT entries for each DAQ list and store information for the DAQ decoder
        for daq in 0..daq_count {
            let plan = &daq_list_plan[daq as usize];

            // Create the ODT entries of each ODT of this daq list, one for each block of adjacent signals or part of a large signal
            // Sizes are within the limits, see split_daq_lists
            let mut blocks = plan.blocks.iter();
            for (odt, &odt_entry_count) in plan.odt_blocks.iter().enumerate() {
                self.set_daq_ptr(daq, odt as u8, 0).await?;
                let odt_blocks: Vec<DaqBlock> = blocks.by_ref().take(odt_entry_count).copied().collect();
                self.write_odt_entries(daq, odt, &odt_blocks).await?;
            }

            // Signals of this daq list, for the DAQ decoder, they start in the first ODT
            let odt = 0;
            let mut odt_entries = Vec::with_capacity(plan.signals.len());
            for &(i, offset) in &plan.signals {
                let m = &mut self.measurement_object_list[i];
                m.daq = daq;
                m.odt = odt;
                m.offset = offset as u16 + 6;
                debug!(
                    "Signal {} daq={}, odt={}, type={:?}, size={}, offset={}",
                    m.name, daq, odt, m.a2l_type.encoding, m.a2l_type.size, m.offset
                );
                odt_entries.push(OdtEntry {
                    name: m.name.clone(),
                    a2l_type: m.a2l_type,
                    dim: m.dim,
                    a2l_addr: m.a2l_addr,
                    conversion: m.conversion.clone(),
                    offset: offset as u16,
                });
            }

            // Event name from the registry event list, for the DAQ decoder
            daq_lists.push(XcpDaqList {
                event_id: plan.event,
                event_name: self.event_name(plan.event),
                entries: odt_entries,
                odt_sizes: if plan.odt_blocks.len() > 1 { plan.odt_sizes() } else { Vec::new() },
                size: plan.size,
                vlsd: if plan.vlsd { Some(self.vlsd_type(plan)) } else { None },
            });
        }

        // Set DAQ list events
        for daq in 0..daq_count {
            let plan = &daq_list_plan[daq as usize];
            let (event, vlsd) = (plan.event, plan.vlsd);
            match self.set_daq_list_mode(daq, event, vlsd).await {
                Err(e) if vlsd && e.downcast_ref::<XcpError>().is_some_and(|e| e.get_error_code() == CRC_OUT_OF_RANGE) => {
                    let name = plan.signals.first().map(|&(i, _)| self.measurement_object_list[i].name.clone()).unwrap_or_default();
                    return Err(format!("{name}: the XCP server does not support VLSD DAQ lists, it is built without OPTION_DAQ_VLSD").into());
                }
                res => res?,
            }
            debug!("Set event: daq={}, event={}, vlsd={}", daq, event, vlsd);
        }

        // Select and prepare all DAQ lists
        for daq in 0..daq_count {
            self.select_daq_list(daq).await?;
        }
        self.prepare_selected_daq_lists().await?;

        // Reset the DAQ decoder and set measurement start time
        let (daq_clock, _) = self.get_daq_clock_raw().await?;
        let (Some(daq_decoder), Some(tx_task_control)) = (self.daq_decoder.as_ref(), self.tx_task_control.as_ref()) else {
            return Err(Box::new(XcpError::new(ERROR_NOT_CONNECTED, CC_START_STOP_SYNCH)) as Box<dyn Error>);
        };
        daq_decoder.lock().start(daq_lists, daq_clock)?;

        // Send running=true throught the DAQ control channel to the receive task
        self.task_control.running = true;
        tx_task_control.send(self.task_control).await?;

        // Start DAQ
        self.start_selected_daq_lists().await?;

        Ok(())
    }

    /// Stop DAQ
    pub async fn stop_measurement(&mut self) -> Result<(), Box<dyn Error>> {
        debug!("Stop measurement");

        // Stop DAQ
        let res = self.stop_all_daq_lists().await;

        // Send running=false throught the DAQ control channel to the receive task
        // If the receive task has terminated (connection closed), the measurement is completed locally all the same
        self.task_control.running = false;
        if let Some(tx_task_control) = self.tx_task_control.as_ref() {
            let _ = tx_task_control.send(self.task_control).await;
        }

        // Stop the DAQ decoder
        if let Some(daq_decoder) = self.daq_decoder.as_ref() {
            daq_decoder.lock().stop();
        }

        // Clear the measurement object list
        self.measurement_object_list.clear();

        res
    }

    /// Complete a measurement locally, without commands to the XCP server: for a measurement which could not be started and
    /// for a connection which is lost. The DAQ decoder is stopped, its writers complete their files
    pub fn abort_measurement(&mut self, started: bool) {
        self.task_control.running = false;
        if let Some(tx_task_control) = self.tx_task_control.as_ref() {
            let _ = tx_task_control.try_send(self.task_control);
        }
        if started && let Some(daq_decoder) = self.daq_decoder.as_ref() {
            daq_decoder.lock().stop();
        }
        self.measurement_object_list.clear();
    }

    /// Number of measurement objects created for the next measurement
    pub fn measurement_object_count(&self) -> usize {
        self.measurement_object_list.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(name: &str, event: u16, ext: u8, addr: u32, size: usize) -> XcpClientMeasurementObject {
        let a2l_addr = A2lAddr { ext, addr, event: Some(event) };
        let a2l_type = A2lType {
            size,
            encoding: A2lTypeEncoding::Unsigned,
        };
        XcpClientMeasurementObject::new(name, a2l_addr, a2l_type, A2lConversion::default())
    }

    // Event, ODT entries as (addr, size) and signals as (index, offset) of each DAQ list
    type Plan = Vec<(u16, Vec<(u32, usize)>, Vec<(usize, usize)>)>;
    fn plan(objects: &[XcpClientMeasurementObject], max_odt_entry_count: usize, max_odt_entry_size: usize, max_odt_size: usize) -> Plan {
        split_daq_lists(objects, max_odt_entry_count, max_odt_entry_size, max_odt_size)
            .unwrap()
            .into_iter()
            .map(|d| {
                assert_eq!(d.size, d.blocks.iter().map(|b| b.size).sum::<usize>());
                (d.event, d.blocks.iter().map(|b| (b.addr, b.size)).collect(), d.signals)
            })
            .collect()
    }

    #[test]
    fn test_split_daq_lists() {
        // One DAQ list per event, sorted by event id, signals which are not adjacent are not merged
        let objects = vec![object("b1", 7, 0, 0x100, 4), object("a1", 2, 0, 0x200, 8), object("b2", 7, 0, 0x110, 1)];
        assert_eq!(
            plan(&objects, 123, 248, 1016),
            vec![(2, vec![(0x200, 8)], vec![(1, 0)]), (7, vec![(0x100, 4), (0x110, 1)], vec![(0, 0), (2, 4)])]
        );

        // Adjacent signals are merged to one ODT entry, in address order, the signals of a DAQ list are in object order
        // A gap, an overlap and another address extension start a new ODT entry
        let objects = vec![
            object("y", 1, 0, 0x104, 4),
            object("x", 1, 0, 0x100, 4),
            object("z", 1, 0, 0x108, 2),
            object("gap", 1, 0, 0x10C, 4),
            object("overlap", 1, 0, 0x10C, 2),
            object("ext", 1, 1, 0x110, 4),
        ];
        assert_eq!(
            plan(&objects, 123, 248, 1016),
            vec![(
                1,
                vec![(0x100, 10), (0x10C, 4), (0x10C, 2), (0x110, 4)],
                vec![(0, 4), (1, 0), (2, 8), (3, 10), (4, 14), (5, 16)]
            )]
        );

        // An ODT entry is limited to the maximum ODT entry size, it is cut at a signal boundary
        let objects: Vec<_> = (0..100).map(|i| object(&format!("s{}", i), 3, 0, 0x1000 + i * 4, 4)).collect();
        let daq_lists = plan(&objects, 123, 10, 1016);
        assert_eq!(daq_lists.len(), 1);
        assert_eq!(daq_lists[0].1.len(), 50);
        assert!(daq_lists[0].1.iter().enumerate().all(|(i, b)| *b == (0x1000 + i as u32 * 8, 8)));
        assert_eq!(daq_lists[0].2, (0..100).map(|i| (i, i * 4)).collect::<Vec<_>>());
        // It is limited to the ODT size as well
        assert_eq!(plan(&objects, 123, 248, 16).len(), 25);

        // Split by ODT entry count: 250 signals which are not adjacent
        let objects: Vec<_> = (0..250).map(|i| object(&format!("s{}", i), 3, 0, i * 2, 1)).collect();
        let daq_lists = plan(&objects, 123, 248, 1016);
        assert_eq!(
            daq_lists.iter().map(|d| (d.0, d.1.len(), d.2.len())).collect::<Vec<_>>(),
            vec![(3, 123, 123), (3, 123, 123), (3, 4, 4)]
        );
        assert_eq!(daq_lists.iter().flat_map(|d| d.2.iter().map(|s| s.0)).collect::<Vec<_>>(), (0..250).collect::<Vec<_>>());

        // Split by ODT size: 8+8 fits exactly, the offsets start again in the next DAQ list
        let objects = vec![
            object("a", 1, 0, 0x00, 8),
            object("b", 1, 0, 0x10, 8),
            object("c", 1, 0, 0x20, 4),
            object("d", 1, 0, 0x30, 8),
        ];
        assert_eq!(
            plan(&objects, 123, 248, 16),
            vec![(1, vec![(0x00, 8), (0x10, 8)], vec![(0, 0), (1, 8)]), (1, vec![(0x20, 4), (0x30, 8)], vec![(2, 0), (3, 4)])]
        );

        // The span record of a context is in the first DAQ list and not merged with other signals
        let objects = vec![
            object("x", 1, 0, 0x00, 8),
            object("ctx.span", 1, 0, 0x10, 1),
            object("y", 1, 0, 0x08, 8),
            object("ctx.level", 1, 0, 0x11, 1),
            object("ctx.span_dt", 1, 0, 0x14, 4),
            object("ctx.other", 1, 0, 0x18, 4),
        ];
        assert_eq!(
            plan(&objects, 123, 248, 16),
            vec![
                (1, vec![(0x10, 2), (0x14, 4)], vec![(1, 0), (3, 1), (4, 2)]),
                (1, vec![(0x00, 16)], vec![(0, 0), (2, 8)]),
                (1, vec![(0x18, 4)], vec![(5, 0)])
            ]
        );

        // No merge over a 32 KiB boundary of the address (signed offset of XCPlite event relative addressing)
        let objects = vec![object("a", 1, 2, 0x0005_7FFC, 4), object("b", 1, 2, 0x0005_8000, 4), object("c", 1, 2, 0x0005_8004, 4)];
        assert_eq!(plan(&objects, 123, 248, 1016)[0].1, vec![(0x0005_7FFC, 4), (0x0005_8000, 8)]);

        // A signal larger than an ODT entry or an ODT is split, up to MAX_ODT_COUNT ODTs: 16 + 250 * (16 + 4) bytes
        assert!(split_daq_lists(&[object("big", 1, 0, 0, 249)], 123, 248, 1016).is_ok());
        assert!(split_daq_lists(&[object("big", 1, 0, 0, 1017)], 123, 248, 1016).is_ok());
        assert!(split_daq_lists(&[object("big", 1, 0, 0, 5016)], 123, 255, 16).is_ok());
        assert!(split_daq_lists(&[object("big", 1, 0, 0, 5017)], 123, 255, 16).is_err());

        // Too many DAQ lists
        let objects: Vec<_> = (0..MAX_DAQ_COUNT as u32 + 1).map(|i| object(&format!("s{}", i), 1, 0, i * 2, 1)).collect();
        assert!(split_daq_lists(&objects, 1, 255, 1016).is_err());
        assert!(split_daq_lists(&objects[..MAX_DAQ_COUNT], 1, 255, 1016).is_ok());
    }

    //------------------------------------------------------------------------
    // Measurable registry instances: MEASUREMENTs and CHARACTERISTICs with an event, arrays are skipped

    // Registry with measurements and characteristics, with and without event, scalars and arrays
    fn measurable_registry() -> xcp_registry::Registry {
        use xcp_registry::{McAddress, McDimType, McEvent, McInstance, McObjectType, McSupportData, McValueType};
        let mut reg = xcp_registry::Registry::new();
        reg.event_list.add_event(McEvent::new("mainloop", 0, 1, 0)).unwrap();
        reg.event_list.add_event(McEvent::new("batch_done", 0, 2, 0)).unwrap();
        let mut add = |name: &'static str, object_type: McObjectType, x_dim: u16, y_dim: u16, address: McAddress| {
            reg.instance_list.push(McInstance::new(
                name,
                McDimType::new(McValueType::Ubyte, x_dim, y_dim),
                McSupportData::new(object_type),
                address,
            ));
        };
        // Measurement on the stack, fixed event 1
        add("counter", McObjectType::Measurement, 1, 1, McAddress::new_event_dyn(0, 1, -16));
        // Global measurement without event
        add("global", McObjectType::Measurement, 1, 1, McAddress::new_a2l(0x2000, 1));
        // Characteristic with an event, as written by xcplib for a measurement array (absolute, DEFAULT_EVENT_LIST)
        add("value", McObjectType::Characteristic, 1, 1, McAddress::new_a2l_with_event(2, 0x3000, 1));
        add("pixels", McObjectType::Characteristic, 2048, 1536, McAddress::new_a2l_with_event(2, 0x28068, 1));
        // Measurement arrays, one dimensional, and two dimensional with the maximum size of an ODT entry (248 bytes) and one byte more
        add("curve", McObjectType::Measurement, 16, 1, McAddress::new_event_dyn(0, 1, -64));
        add("map", McObjectType::Measurement, 8, 31, McAddress::new_a2l_with_event(1, 0x4000, 1));
        // Arrays larger than a DAQ packet (MAX_DTO 1024 - 8), with the maximum size of a DAQ list (1016 + 250 * 1020) and one larger
        add("large", McObjectType::Measurement, 1017, 1, McAddress::new_a2l_with_event(1, 0x6000, 1));
        add("max_signal", McObjectType::Measurement, 16001, 16, McAddress::new_a2l_with_event(1, 0x10_0000, 1));
        add("map_too_large", McObjectType::Measurement, 1020, 251, McAddress::new_a2l_with_event(1, 0x20_0000, 1));
        // Calibration parameter without event
        add("params.delay_us", McObjectType::Characteristic, 1, 1, McAddress::new_a2l(0x8001_0000, 0));
        reg
    }

    // Client with the maximum ODT entry size and the default DTO size of XCPlite, a DAQ packet holds 1016 bytes
    fn measurable_client() -> XcpClient {
        let addr: std::net::SocketAddr = "127.0.0.1:5555".parse().unwrap();
        let mut client = XcpClient::new(TransportProtocol::Udp, addr, addr);
        client.set_registry(measurable_registry());
        client.max_odt_entry_size = 248;
        client.max_dto_size = 1024;
        client
    }

    // Characteristics with an event are found like measurements, characteristics without event are not, arrays are included
    #[test]
    fn test_find_measurements_includes_characteristics_with_event() {
        let client = measurable_client();
        let mut names = client.find_measurements(".*");
        names.sort();
        assert_eq!(names, vec!["counter", "curve", "global", "large", "map", "map_too_large", "max_signal", "pixels", "value"]);
        assert_eq!(client.find_measurements("^val"), vec!["value"]);
        assert!(client.find_measurements("(").is_empty()); // Invalid regular expression
    }

    // Arrays of structs larger than the flatten array limit stay instances of their typedef: they are left out of the measurement
    // and calibration objects and of the object counts, they can not be measured, uploaded or calibrated
    #[tokio::test]
    async fn test_struct_array_not_unrolled() {
        use xcp_registry::{McAddress, McDimType, McEvent, McObjectType, McSupportData, McValueType};
        let mut reg = xcp_registry::Registry::new();
        reg.set_flatten_array_limit(Some(2));
        reg.event_list.add_event(McEvent::new("mainloop", 0, 1, 0)).unwrap();
        reg.add_typedef("Point", 8).unwrap();
        let mea = McSupportData::new(McObjectType::Measurement);
        reg.add_typedef_field("Point", "x", McDimType::new(McValueType::Float32Ieee, 1, 1), mea.clone(), 0).unwrap();
        reg.add_typedef_field("Point", "y", McDimType::new(McValueType::Float32Ieee, 1, 1), mea.clone(), 4).unwrap();
        let mut add = |name: &'static str, object_type: McObjectType, x_dim: u16, offset: u32| {
            reg.instance_list
                .add_instance(
                    name,
                    McDimType::new(McValueType::new_typedef("Point"), x_dim, 1),
                    McSupportData::new(object_type),
                    McAddress::new_a2l_with_event(1, offset, 1),
                )
                .unwrap();
        };
        add("pair", McObjectType::Measurement, 2, 0x1000);
        add("points", McObjectType::Measurement, 512, 0x2000);
        add("cal_points", McObjectType::Characteristic, 3, 0x3000);
        reg.flatten_typedefs();
        assert_eq!(XcpClient::count_objects(&reg), (4, 0));

        let addr: std::net::SocketAddr = "127.0.0.1:5555".parse().unwrap();
        let mut client = XcpClient::new(TransportProtocol::Udp, addr, addr);
        client.set_registry(reg);
        let mut names = client.find_measurements(".*");
        names.sort();
        assert_eq!(names, vec!["pair._0.x", "pair._0.y", "pair._1.x", "pair._1.y"]);
        assert!(client.find_characteristics(".*").is_empty());
        assert!(client.describe_measurement("points").is_none());
        assert!(client.create_measurement_object("points").is_none());
        let error = client.upload_value("points").await.unwrap_err().to_string();
        assert!(error.contains("array of structs"), "{}", error);
        let error = client.create_calibration_object("cal_points").await.unwrap_err().to_string();
        assert!(error.contains("array of structs"), "{}", error);
    }

    // A characteristic with an event is a measurement object with this event, the default event of the client does not override it
    #[test]
    fn test_create_measurement_object_of_characteristic_with_event() {
        let mut client = measurable_client();
        client.set_default_event(Some(1));
        let h = client.create_measurement_object("value").expect("characteristic with event not measurable");
        let o = client.get_measurement_object(h);
        assert_eq!(o.get_a2l_addr().event, Some(2));
        assert_eq!((o.get_a2l_addr().ext, o.get_a2l_addr().addr), (1, 0x3000));
        assert_eq!(o.get_a2l_type().size, 1);
        assert_eq!(client.measurement_event_name("value").as_deref(), Some("batch_done"));
    }

    // Measurements: with a fixed event, without event only with a default event of the client
    #[test]
    fn test_create_measurement_object_of_measurement() {
        let mut client = measurable_client();
        assert!(client.create_measurement_object("counter").is_some());
        assert!(client.create_measurement_object("global").is_none());
        client.set_default_event(Some(1));
        let h = client.create_measurement_object("global").unwrap();
        assert_eq!(client.get_measurement_object(h).get_a2l_addr().event, Some(1));
    }

    // Characteristics without event are not measurable, also not with a default event of the client, unknown names neither
    #[test]
    fn test_create_measurement_object_not_measurable() {
        let mut client = measurable_client();
        client.set_default_event(Some(1));
        assert!(client.create_measurement_object("params.delay_us").is_none());
        assert!(client.measurement_event_name("params.delay_us").is_none());
        assert!(client.describe_measurement("params.delay_us").is_none());
        assert!(client.create_measurement_object("unknown").is_none());
    }

    // Arrays up to the maximum payload of a DAQ list are measured as a whole, larger arrays are skipped
    #[test]
    fn test_create_measurement_object_of_array() {
        let mut client = measurable_client();
        let h = client.create_measurement_object("curve").expect("small array not measurable");
        let o = client.get_measurement_object(h);
        assert_eq!((o.dim, o.get_a2l_type().size, o.size()), ([16, 1], 1, 16));
        let h = client.create_measurement_object("map").expect("array of 248 bytes not measurable");
        let o = client.get_measurement_object(h);
        assert_eq!((o.dim, o.size()), ([8, 31], 248));
        let h = client.create_measurement_object("large").expect("array of 1017 bytes not measurable");
        assert_eq!(client.get_measurement_object(h).size(), 1017);
        assert_eq!(client.max_signal_size(), 256016);
        let h = client.create_measurement_object("max_signal").expect("array of 256016 bytes not measurable");
        assert_eq!(client.get_measurement_object(h).size(), 256016);
        assert!(client.create_measurement_object("map_too_large").is_none());
        assert!(client.create_measurement_object("pixels").is_none());
        assert_eq!(client.measurement_object_list.len(), 4);
    }

    // --list-mea output: characteristics and arrays are marked, describing does not create measurement objects
    #[test]
    fn test_describe_measurement() {
        let client = measurable_client();
        assert_eq!(
            client.describe_measurement("counter").unwrap(),
            format!("counter 2:0x{:08X} event 1 1 byte unsigned", (1 << 22) | 0xFFF0)
        );
        assert_eq!(client.describe_measurement("value").unwrap(), "value 1:0x00003000 event 2 1 byte unsigned characteristic");
        assert_eq!(
            client.describe_measurement("pixels").unwrap(),
            "pixels 1:0x00028068 event 2 1 byte unsigned [2048x1536] characteristic, larger than one DAQ list, can not be measured"
        );
        assert_eq!(
            client.describe_measurement("curve").unwrap(),
            format!("curve 2:0x{:08X} event 1 1 byte unsigned [16x1]", (1 << 22) | 0xFFC0)
        );
        assert_eq!(client.measurement_object_list.len(), 0);
    }

    // An array is one signal of its complete size: it is merged with adjacent signals into a block, it can not be split
    #[test]
    fn test_split_daq_lists_with_arrays() {
        let array = |name: &str, addr: u32, dim: [u16; 2]| object(name, 1, 0, addr, 2).with_dim(dim);
        // Array of 16 u16 (32 bytes) and an adjacent scalar: one block of 34 bytes
        let objects = vec![array("curve", 0x100, [16, 1]), object("s", 1, 0, 0x120, 2)];
        let plan = split_daq_lists(&objects, 0x7B, 248, 1016).unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].blocks, vec![DaqBlock { ext: 0, addr: 0x100, size: 34 }]);
        assert_eq!(plan[0].signals, vec![(0, 0), (1, 32)]);
        assert_eq!(plan[0].size, 34);
        // Array of 124 u16 (248 bytes, the maximum) and an adjacent scalar: two blocks
        let objects = vec![array("map", 0x100, [4, 31]), object("s", 1, 0, 0x1F8, 2)];
        let plan = split_daq_lists(&objects, 0x7B, 248, 1016).unwrap();
        assert_eq!(plan[0].blocks, vec![DaqBlock { ext: 0, addr: 0x100, size: 248 }, DaqBlock { ext: 0, addr: 0x1F8, size: 2 }]);
    }

    // An array larger than an ODT entry is split into consecutive ODT entries of a dedicated DAQ list, behind the DAQ list of
    // the other signals of its event, it is not merged with adjacent signals
    #[test]
    fn test_split_daq_lists_with_large_arrays() {
        let array = |name: &str, event: u16, addr: u32, dim: [u16; 2]| object(name, event, 0, addr, 2).with_dim(dim);
        // 250 byte array, adjacent to a scalar before and after it, and a 1016 byte array (the maximum), event 1, a scalar of event 2
        let objects = vec![
            object("before", 1, 0, 0x0FE, 2),
            array("large", 1, 0x100, [125, 1]),
            object("after", 1, 0, 0x1FA, 2),
            array("max", 1, 0x1000, [254, 2]),
            object("other", 2, 0, 0x2000, 2),
        ];
        let plan = split_daq_lists(&objects, 0x7B, 248, 1016).unwrap();
        type DaqListSummary = (u16, Vec<(u32, usize)>, Vec<(usize, usize)>, usize); // Event, blocks (addr, size), signals, size
        let summary: Vec<DaqListSummary> = plan
            .iter()
            .map(|d| (d.event, d.blocks.iter().map(|b| (b.addr, b.size)).collect(), d.signals.clone(), d.size))
            .collect();
        assert_eq!(
            summary,
            vec![
                (1, vec![(0x0FE, 2), (0x1FA, 2)], vec![(0, 0), (2, 2)], 4),
                (1, vec![(0x100, 248), (0x1F8, 2)], vec![(1, 0)], 250),
                (1, vec![(0x1000, 248), (0x10F8, 248), (0x11F0, 248), (0x12E8, 248), (0x13E0, 24)], vec![(3, 0)], 1016),
                (2, vec![(0x2000, 2)], vec![(4, 0)], 2),
            ]
        );
        // A large array alone gets no empty DAQ list for the other signals
        let plan = split_daq_lists(&objects[1..2], 0x7B, 248, 1016).unwrap();
        assert_eq!(plan.len(), 1);
        // One byte larger than a DAQ packet: a second ODT
        let plan = split_daq_lists(&[array("odts", 1, 0x100, [254, 2])], 0x7B, 248, 1015).unwrap();
        assert_eq!((plan[0].odt_blocks.clone(), plan[0].odt_sizes()), (vec![5, 1], vec![1015, 1]));
    }

    // A BLOB is a VLSD object, if there is a measurement <name>.length of 4 bytes with the same event and the XCP server
    // has driver version 0x25 or higher, otherwise it is measured with its maximum size
    #[test]
    fn test_vlsd_detection() {
        use xcp_registry::{McAddress, McDimType, McEvent, McInstance, McObjectType, McSupportData, McValueType};
        let mut reg = xcp_registry::Registry::new();
        reg.event_list.add_event(McEvent::new("step", 0, 1, 0)).unwrap();
        let mut add = |name: &'static str, value_type: McValueType, x_dim: u16, event: u16, addr: u32| {
            reg.instance_list.push(McInstance::new(
                name,
                McDimType::new(value_type, x_dim, 1),
                McSupportData::new(McObjectType::Measurement),
                McAddress::new_a2l_with_event(event, addr, 8),
            ));
        };
        add("cloud", McValueType::new_blob("idl", 1000), 1, 1, 0x4);
        add("cloud.length", McValueType::Ulong, 1, 1, 0x0);
        add("plain", McValueType::new_blob("idl", 100), 1, 1, 0x1000);
        add("other", McValueType::new_blob("idl", 100), 1, 1, 0x2004);
        add("other.length", McValueType::Uword, 1, 1, 0x2000);
        add("huge", McValueType::new_blob("idl", 400000), 1, 1, 0x10004); // Larger than 64 KiB and than one DAQ list (about 367 KB)
        add("huge.length", McValueType::Ulong, 1, 1, 0x10000);
        let addr: std::net::SocketAddr = "127.0.0.1:5555".parse().unwrap();
        let mut client = XcpClient::new(TransportProtocol::Udp, addr, addr);
        client.set_registry(reg);
        client.max_odt_entry_size = 248;
        client.max_dto_size = 1464;

        let vlsd = |client: &mut XcpClient, name: &str| {
            let h = client.create_measurement_object(name).unwrap();
            client.get_measurement_object(h).vlsd_length.map(|a| (a.ext, a.addr, a.event))
        };
        client.driver_version = 0x24;
        assert_eq!(vlsd(&mut client, "cloud"), None);
        assert!(client.create_measurement_object("huge").is_none()); // Maximum size does not fit into one DAQ list
        client.driver_version = 0x25;
        assert_eq!(vlsd(&mut client, "huge"), Some((8, 0x10000, Some(1))));
        assert_eq!(vlsd(&mut client, "cloud"), Some((8, 0x0, Some(1))));
        assert!(client.describe_measurement("cloud").unwrap().ends_with(" VLSD"));
        assert_eq!(vlsd(&mut client, "plain"), None); // No length measurement
        assert_eq!(vlsd(&mut client, "other"), None); // Length is not 4 bytes
    }

    // A VLSD object gets a dedicated VLSD DAQ list with one ODT entry for its length field, it is not split or merged,
    // the object is behind the length in the payload, the size is the maximum
    #[test]
    fn test_split_daq_lists_with_vlsd() {
        let length = A2lAddr {
            ext: 2,
            addr: 0x100,
            event: Some(1),
        };
        let blob = |name: &str, addr: u32| object(name, 1, 2, addr, 1).with_dim([5000, 1]).with_vlsd_length(Some(length));
        let objects = vec![object("before", 1, 2, 0xFC, 4), blob("cloud", 0x104), object("other", 2, 0, 0x2000, 2)];
        let plan = split_daq_lists(&objects, 0x7B, 248, 1016).unwrap();
        type DaqListSummary = (u16, Vec<DaqBlock>, Vec<usize>, Vec<(usize, usize)>, usize, bool); // Event, blocks, ODT entries per ODT, signals, size, VLSD
        let summary: Vec<DaqListSummary> = plan
            .iter()
            .map(|d| (d.event, d.blocks.clone(), d.odt_blocks.clone(), d.signals.clone(), d.size, d.vlsd))
            .collect();
        assert_eq!(
            summary,
            vec![
                (1, vec![DaqBlock { ext: 2, addr: 0xFC, size: 4 }], vec![1], vec![(0, 0)], 4, false),
                (1, vec![DaqBlock { ext: 2, addr: 0x100, size: 4 }], vec![1], vec![(1, 4)], 5004, true),
                (2, vec![DaqBlock { ext: 0, addr: 0x2000, size: 2 }], vec![1], vec![(2, 0)], 2, false),
            ]
        );
    }

    // A signal larger than an ODT gets a dedicated DAQ list with more ODTs: the first holds max_odt_size bytes, the others
    // 4 bytes more (no timestamp), each ODT is split into ODT entries of up to max_odt_entry_size bytes
    #[test]
    fn test_split_daq_lists_with_more_odts() {
        let array = |name: &str, addr: u32, dim: [u16; 2]| object(name, 1, 0, addr, 1).with_dim(dim);
        let objects = vec![object("s", 1, 0, 0x10, 4), array("image", 0x1000, [100, 30])];
        let plan = split_daq_lists(&objects, 0x7B, 248, 1016).unwrap();
        assert_eq!(plan.len(), 2);
        assert_eq!((plan[0].odt_blocks.clone(), plan[0].size), (vec![1], 4));
        let image = &plan[1];
        assert_eq!(image.signals, vec![(1, 0)]);
        assert_eq!(image.size, 3000);
        assert_eq!(image.odt_blocks, vec![5, 5, 4]);
        assert_eq!(image.odt_sizes(), vec![1016, 1020, 964]);
        let sizes: Vec<usize> = image.blocks.iter().map(|b| b.size).collect();
        assert_eq!(sizes, vec![248, 248, 248, 248, 24, 248, 248, 248, 248, 28, 248, 248, 248, 220]);
        // Consecutive addresses over all ODTs
        let mut addr = 0x1000;
        for b in &image.blocks {
            assert_eq!(b.addr, addr);
            addr += b.size as u32;
        }
        // The ODT entry count of an ODT limits its size
        let plan = split_daq_lists(&objects[1..], 2, 248, 1016).unwrap();
        assert_eq!(plan[0].odt_sizes(), vec![496, 496, 496, 496, 496, 496, 24]);
        // At most MAX_ODT_COUNT ODTs: 1016 + 250 * 1020 = 256016 bytes = 16001 x 16
        assert!(split_daq_lists(&[array("x", 0, [16001, 16])], 0x7B, 248, 1016).is_ok());
        assert!(split_daq_lists(&[array("x", 0, [16002, 16])], 0x7B, 248, 1016).is_err());
    }
}
