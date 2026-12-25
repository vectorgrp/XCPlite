//--------------------------------------------------------------------------------------------------------------------------------------------------
// types.rs — A2L address/type descriptors and calibration/measurement object wrappers

#![allow(dead_code)]

use xcp_registry::{McInstance, McSupportData, McValueType};

use super::XcpClient;

//--------------------------------------------------------------------------------------------------------------------------------------------------
// A2L address

/// Address of an object in the XCP server
#[derive(Debug, Clone, Copy)]
pub struct A2lAddr {
    /// Address extension
    pub ext: u8,
    /// Address
    pub addr: u32,
    /// Event id, None for an object without an event
    pub event: Option<u16>,
}

impl std::fmt::Display for A2lAddr {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if let Some(event) = self.event {
            write!(f, "{}:0x{:08X} event {}", self.ext, self.addr, event)
        } else {
            write!(f, "{}:0x{:08X}", self.ext, self.addr)
        }
    }
}

//--------------------------------------------------------------------------------------------------------------------------------------------------
// A2L type encoding and descriptor

/// How the bytes of a basic type value are read
#[derive(Debug, Clone, Copy)]
pub enum A2lTypeEncoding {
    /// Signed integer
    Signed,
    /// Unsigned integer
    Unsigned,
    /// Floating point number
    Float,
    /// Not a basic type value
    Blob,
}

impl From<&McValueType> for A2lTypeEncoding {
    fn from(value_type: &McValueType) -> A2lTypeEncoding {
        match value_type {
            McValueType::Bool | McValueType::Ubyte | McValueType::Uword | McValueType::Ulong | McValueType::Ulonglong => A2lTypeEncoding::Unsigned,
            McValueType::Sbyte | McValueType::Sword | McValueType::Slong | McValueType::Slonglong => A2lTypeEncoding::Signed,
            McValueType::Float32Ieee | McValueType::Float64Ieee => A2lTypeEncoding::Float,
            _ => A2lTypeEncoding::Blob,
        }
    }
}

/// Size and encoding of a basic type value
#[derive(Debug, Clone, Copy)]
pub struct A2lType {
    /// Size in bytes
    pub size: usize,
    /// Encoding
    pub encoding: A2lTypeEncoding,
}

impl std::fmt::Display for A2lType {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.encoding {
            A2lTypeEncoding::Signed => write!(f, "{} byte signed", self.size),
            A2lTypeEncoding::Unsigned => write!(f, "{} byte unsigned", self.size),
            A2lTypeEncoding::Float => write!(f, "{} byte float", self.size),
            A2lTypeEncoding::Blob => write!(f, "{} byte blob", self.size),
        }
    }
}

impl A2lType {
    /// Decode a raw value from little endian bytes
    /// Returns None for a blob or an unsupported size
    pub fn decode(&self, bytes: &[u8]) -> Option<A2lValue> {
        if bytes.len() < self.size || self.size == 0 || self.size > 8 {
            return None;
        }
        let mut buf = [0u8; 8];
        buf[..self.size].copy_from_slice(&bytes[..self.size]);
        let value = u64::from_le_bytes(buf);
        match (self.encoding, self.size) {
            (A2lTypeEncoding::Unsigned, _) => Some(A2lValue::Unsigned(value)),
            (A2lTypeEncoding::Signed, 1) => Some(A2lValue::Signed(value as u8 as i8 as i64)),
            (A2lTypeEncoding::Signed, 2) => Some(A2lValue::Signed(value as u16 as i16 as i64)),
            (A2lTypeEncoding::Signed, 4) => Some(A2lValue::Signed(value as u32 as i32 as i64)),
            (A2lTypeEncoding::Signed, 8) => Some(A2lValue::Signed(value as i64)),
            // The shortest decimal representation of a f32 is kept ("0.1", not "0.10000000149011612")
            (A2lTypeEncoding::Float, 4) => Some(A2lValue::Float(f32::from_bits(value as u32).to_string().parse().unwrap_or(f64::NAN))),
            (A2lTypeEncoding::Float, 8) => Some(A2lValue::Float(f64::from_bits(value))),
            _ => None,
        }
    }

    /// Encode a raw value as little endian bytes of this type
    /// Returns None for a blob, an unsupported size, or a value of another kind than the type: a raw value from
    /// A2lConversion::to_raw has the right kind and fits
    pub fn encode(&self, raw: &A2lValue) -> Option<Vec<u8>> {
        let bits: u64 = match (self.encoding, self.size, raw) {
            (A2lTypeEncoding::Unsigned, 1..=8, A2lValue::Unsigned(v)) => *v,
            (A2lTypeEncoding::Signed, 1..=8, A2lValue::Signed(v)) => *v as u64,
            (A2lTypeEncoding::Float, 4, A2lValue::Float(v)) => (*v as f32).to_bits() as u64,
            (A2lTypeEncoding::Float, 8, A2lValue::Float(v)) => v.to_bits(),
            _ => return None,
        };
        Some(bits.to_le_bytes()[..self.size].to_vec())
    }
}

//--------------------------------------------------------------------------------------------------------------------------------------------------
// A2L value and conversion from raw to physical values

/// A raw or physical value
/// A physical value is a number with a unit or the label of an enum value
#[derive(Debug, Clone, PartialEq)]
pub enum A2lValue {
    /// Signed integer
    Signed(i64),
    /// Unsigned integer
    Unsigned(u64),
    /// Floating point number
    Float(f64),
    /// Label of an enum value
    Label(String),
}

impl A2lValue {
    /// Get the value as a number, None for a label
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            A2lValue::Signed(v) => Some(*v as f64),
            A2lValue::Unsigned(v) => Some(*v as f64),
            A2lValue::Float(v) => Some(*v),
            A2lValue::Label(_) => None,
        }
    }

    /// Get the label of an enum value, None for a number
    pub fn as_label(&self) -> Option<&str> {
        match self {
            A2lValue::Label(s) => Some(s),
            _ => None,
        }
    }
}

impl std::fmt::Display for A2lValue {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            A2lValue::Signed(v) => write!(f, "{}", v),
            A2lValue::Unsigned(v) => write!(f, "{}", v),
            A2lValue::Float(v) => write!(f, "{}", v),
            A2lValue::Label(s) => write!(f, "{}", s),
        }
    }
}

/// Conversion of a raw value to a physical value
///
/// Created from the metadata of a registry instance (McSupportData): factor, offset and unit.
/// The unit of an enum is a list of pairs `<int> "<label>"` separated by spaces (`0 "OFF" 1 "ON"`), it is not a physical unit.
///
/// - Enum: The physical value is the label of the raw value, a raw value without a label is not converted
/// - Linear, when there is a factor or an offset: physical = raw * factor + offset, the result is a float
/// - Otherwise the physical value is the raw value, integers are not converted to float
#[derive(Debug, Clone, Default, PartialEq)]
pub struct A2lConversion {
    factor: Option<f64>,
    offset: Option<f64>,
    unit: String,
    enum_labels: Option<Vec<(i64, String)>>,
}

impl From<&McSupportData> for A2lConversion {
    fn from(mc_support_data: &McSupportData) -> A2lConversion {
        A2lConversion::new(mc_support_data.get_factor(), mc_support_data.get_offset(), mc_support_data.get_unit())
    }
}

/// Like the conversion from the metadata, a boolean without labels of its own has the labels "false" and "true"
impl From<&McInstance> for A2lConversion {
    fn from(instance: &McInstance) -> A2lConversion {
        let conversion = A2lConversion::from(instance.get_mc_support_data());
        if *instance.value_type() == McValueType::Bool && !conversion.is_enum() {
            A2lConversion::new(None, None, r#"0 "false" 1 "true""#)
        } else {
            conversion
        }
    }
}

impl A2lConversion {
    /// Create a conversion from factor, offset and unit
    /// A unit in enum format makes it an enum conversion, factor and offset are ignored then
    pub fn new(factor: Option<f64>, offset: Option<f64>, unit: &str) -> A2lConversion {
        match Self::parse_enum_unit(unit) {
            Some(enum_labels) => A2lConversion {
                factor: None,
                offset: None,
                unit: String::new(),
                enum_labels: Some(enum_labels),
            },
            None => A2lConversion {
                factor: factor.filter(|f| *f != 1.0),
                offset: offset.filter(|o| *o != 0.0),
                unit: unit.to_string(),
                enum_labels: None,
            },
        }
    }

    /// Parse a unit string in enum format, one or more pairs `<int> "<label>"` separated by spaces
    /// Returns None, if the string is not in enum format
    fn parse_enum_unit(unit: &str) -> Option<Vec<(i64, String)>> {
        let mut rest = unit.trim();
        let mut pairs = Vec::new();
        while !rest.is_empty() {
            let sep = rest.find(' ')?;
            let value = rest[..sep].parse::<i64>().ok()?;
            rest = rest[sep..].trim_start().strip_prefix('"')?;
            let end = rest.find('"')?;
            pairs.push((value, rest[..end].to_string()));
            rest = rest[end + 1..].trim_start();
        }
        if pairs.is_empty() { None } else { Some(pairs) }
    }

    /// Factor of a linear conversion, None if there is none (1.0) or for an enum
    pub fn factor(&self) -> Option<f64> {
        self.factor
    }

    /// Offset of a linear conversion, None if there is none (0.0) or for an enum
    pub fn offset(&self) -> Option<f64> {
        self.offset
    }

    /// Physical unit, empty if there is none or for an enum
    pub fn unit(&self) -> &str {
        &self.unit
    }

    /// True for an enum conversion
    pub fn is_enum(&self) -> bool {
        self.enum_labels.is_some()
    }

    /// Labels of an enum conversion
    pub fn enum_labels(&self) -> Option<&[(i64, String)]> {
        self.enum_labels.as_deref()
    }

    /// True for a linear conversion, a factor other than 1 or an offset other than 0
    pub fn is_linear(&self) -> bool {
        self.factor.is_some() || self.offset.is_some()
    }

    /// The raw value of a physical value, the inverse of a linear conversion, the value itself otherwise (an enum is written
    /// by its number)
    /// A raw value for an integer type is rounded to the nearest integer and must fit into the type
    pub fn to_raw(&self, physical: f64, a2l_type: A2lType) -> Result<A2lValue, String> {
        if !physical.is_finite() {
            return Err(format!("{} is not a finite number", physical));
        }
        let raw = if self.is_linear() {
            let factor = self.factor.unwrap_or(1.0);
            if factor == 0.0 {
                return Err("the conversion has the factor 0, a physical value can not be converted to a raw value".to_string());
            }
            (physical - self.offset.unwrap_or(0.0)) / factor
        } else {
            physical
        };
        let out_of_range = || format!("the raw value {} does not fit into a {}", raw, a2l_type);
        match (a2l_type.encoding, a2l_type.size) {
            (A2lTypeEncoding::Float, 4) if raw.abs() > f32::MAX as f64 => Err(out_of_range()),
            (A2lTypeEncoding::Float, 4 | 8) => Ok(A2lValue::Float(raw)),
            (A2lTypeEncoding::Unsigned, size @ 1..=8) => {
                let rounded = raw.round();
                let max = if size == 8 { u64::MAX as f64 } else { ((1u64 << (8 * size)) - 1) as f64 };
                if rounded < 0.0 || rounded > max {
                    return Err(out_of_range());
                }
                Ok(A2lValue::Unsigned(rounded as u64))
            }
            (A2lTypeEncoding::Signed, size @ 1..=8) => {
                let rounded = raw.round();
                let (min, max) = if size == 8 {
                    (i64::MIN as f64, i64::MAX as f64)
                } else {
                    (-((1i64 << (8 * size - 1)) as f64), ((1i64 << (8 * size - 1)) - 1) as f64)
                };
                if rounded < min || rounded > max {
                    return Err(out_of_range());
                }
                Ok(A2lValue::Signed(rounded as i64))
            }
            _ => Err(format!("values of type {} can not be written", a2l_type)),
        }
    }

    /// The physical value of a raw value as a number, the raw value itself for an enum
    pub fn to_physical_f64(&self, raw: A2lValue) -> Option<f64> {
        if self.is_enum() {
            return raw.as_f64();
        }
        self.convert(raw).as_f64()
    }

    /// Convert a raw value to the physical value
    pub fn convert(&self, raw: A2lValue) -> A2lValue {
        if let Some(enum_labels) = &self.enum_labels {
            let key = match raw {
                A2lValue::Signed(v) => Some(v),
                A2lValue::Unsigned(v) => i64::try_from(v).ok(),
                _ => None,
            };
            return match key.and_then(|k| enum_labels.iter().find(|(v, _)| *v == k)) {
                Some((_, label)) => A2lValue::Label(label.clone()),
                None => raw,
            };
        }
        if self.factor.is_some() || self.offset.is_some() {
            if let Some(v) = raw.as_f64() {
                return A2lValue::Float(v * self.factor.unwrap_or(1.0) + self.offset.unwrap_or(0.0));
            }
        }
        raw
    }
}

/// Limits of a calibration object from the A2L file, physical values
#[derive(Debug, Clone, Copy)]
pub struct A2lLimits {
    /// Lower limit
    pub lower: f64,
    /// Upper limit
    pub upper: f64,
}

impl A2lLimits {
    /// A physical value is within the limits
    /// With a tolerance of 1e-9 of the limit: the raw value of a limit converted back is not always exactly the limit
    /// (-20 with factor 0.1 and offset -40 is raw 200, which is -19.999999999999996)
    pub fn contains(&self, physical: f64) -> bool {
        let tolerance = |limit: f64| 1e-9 * limit.abs().max(1.0);
        physical >= self.lower - tolerance(self.lower) && physical <= self.upper + tolerance(self.upper)
    }
}

//--------------------------------------------------------------------------------------------------------------------------------------------------
// Calibration object

/// Handle of a calibration object of an XcpClient
#[derive(Debug, Clone, Copy)]
pub struct XcpCalibrationObjectHandle(pub(super) usize);

impl XcpCalibrationObjectHandle {
    /// Name of the object
    pub fn get_name(self, xcp_client: &mut XcpClient) -> &str {
        xcp_client.get_calibration_object(self).get_name()
    }
    /// Address of the object
    pub fn get_a2l_addr(self, xcp_client: &mut XcpClient) -> A2lAddr {
        xcp_client.get_calibration_object(self).get_a2l_addr()
    }
    /// Type of the object
    pub fn get_a2l_type(self, xcp_client: &mut XcpClient) -> A2lType {
        xcp_client.get_calibration_object(self).get_a2l_type()
    }
}

/// A calibration object with its value on the working page and its default value on the default page (reference page), the raw bytes
/// of all elements. Both are read when it is created. The calibration data of a target does not change while it is connected,
/// except by a write of the client, which updates the objects, so the object of a parameter inside a calibration segment stays valid
/// until the end of the connection. A parameter outside the calibration segments is a variable of the application: it has no default
/// value, and its value is read from the target whenever it is asked for
#[derive(Debug)]
pub struct XcpClientCalibrationObject {
    pub(super) name: String,
    pub(super) a2l_addr: A2lAddr,
    pub(super) get_type: A2lType,
    pub(super) a2l_limits: A2lLimits,
    pub(super) conversion: A2lConversion,
    /// Number of elements, 1 for a scalar
    pub(super) count: usize,
    /// Inside a calibration segment with calibration pages
    pub(super) in_segment: bool,
    /// The values are the ones in the target
    pub(super) valid: bool,
    pub(super) value: Vec<u8>,
    /// None for a parameter outside the calibration segments, for a target without calibration pages, and if the target refuses to
    /// read it
    pub(super) default_value: Option<Vec<u8>>,
}

impl XcpClientCalibrationObject {
    /// Create a calibration object of a scalar without a value
    /// The limits are physical values, conversion converts the raw value to the physical value
    pub fn new(name: &str, a2l_addr: A2lAddr, get_type: A2lType, a2l_limits: A2lLimits, conversion: A2lConversion) -> XcpClientCalibrationObject {
        XcpClientCalibrationObject {
            name: name.to_string(),
            a2l_addr,
            get_type,
            a2l_limits,
            conversion,
            count: 1,
            in_segment: false,
            valid: false,
            value: Vec::new(),
            default_value: None,
        }
    }

    /// Name of the object
    pub fn get_name(&self) -> &str {
        &self.name
    }
    /// Type of an element of the object
    pub fn get_a2l_type(&self) -> A2lType {
        self.get_type
    }
    /// Address of the object
    pub fn get_a2l_addr(&self) -> A2lAddr {
        self.a2l_addr
    }
    /// Size of all elements in bytes
    pub fn get_size(&self) -> usize {
        self.get_type.size * self.count
    }
    /// Limits from the A2L file
    pub fn get_a2l_limits(&self) -> A2lLimits {
        self.a2l_limits
    }
    /// Conversion of the raw value to the physical value
    pub fn get_conversion(&self) -> &A2lConversion {
        &self.conversion
    }
    /// A raw value is within the limits of the A2L file, which are physical values (see A2lLimits::contains)
    pub fn is_within_limits(&self, raw: A2lValue) -> bool {
        self.conversion.to_physical_f64(raw).is_some_and(|physical| self.a2l_limits.contains(physical))
    }
    /// Set the cached value, little endian bytes
    pub fn set_value(&mut self, bytes: &[u8]) {
        self.value = bytes.to_vec();
    }
    /// The cached value of all elements, little endian bytes
    pub fn get_value(&mut self) -> &[u8] {
        &self.value
    }
    /// The value is not the default value, compared byte by byte. False if there is no default value
    pub fn is_modified(&self) -> bool {
        self.default_value.as_ref().is_some_and(|default_value| *default_value != self.value)
    }
    /// As is_modified, after these changes: offset in the object and bytes
    pub(crate) fn is_modified_with(&self, changes: &[(usize, Vec<u8>)]) -> bool {
        let mut value = self.value.clone();
        for (offset, bytes) in changes {
            if let Some(element) = value.get_mut(*offset..offset + bytes.len()) {
                element.copy_from_slice(bytes);
            }
        }
        self.default_value.as_ref().is_some_and(|default_value| *default_value != value)
    }
    /// The physical values of all elements, the label for an enum, None if it is not a basic type value
    pub fn get_physical_values(&self) -> Option<Vec<A2lValue>> {
        if self.get_type.size == 0 || self.value.is_empty() {
            return None;
        }
        let elements = self.value.chunks_exact(self.get_type.size);
        elements.map(|bytes| self.get_type.decode(bytes).map(|raw| self.conversion.convert(raw))).collect()
    }
    /// The part of size bytes at an address which is inside the object: its offsets in the object, and in the bytes
    pub(super) fn overlap(&self, ext: u8, addr: u32, size: usize) -> Option<(std::ops::Range<usize>, std::ops::Range<usize>)> {
        let (object, bytes) = (self.a2l_addr.addr as u64, addr as u64);
        let start = object.max(bytes);
        let end = (object + self.get_size() as u64).min(bytes + size as u64);
        if self.a2l_addr.ext != ext || start >= end {
            return None;
        }
        Some(((start - object) as usize..(end - object) as usize, (start - bytes) as usize..(end - bytes) as usize))
    }
    /// The cached value as an unsigned integer, the first element of an array
    pub fn get_value_u64(&self) -> u64 {
        let mut value = 0u64;
        for i in (0..self.get_type.size).rev() {
            value <<= 8;
            value += self.value[i] as u64;
        }
        value
    }
    /// The cached value as a signed integer, the first element of an array
    pub fn get_value_i64(&self) -> i64 {
        let size = self.get_type.size;
        let mut value: i64 = if self.value[size - 1] & 0x80 != 0 { -1 } else { 0 };
        for i in (0..size).rev() {
            value <<= 8;
            assert!(value & 0xFF == 0);
            value |= self.value[i] as i64;
        }
        value
    }
}

//--------------------------------------------------------------------------------------------------------------------------------------------------
// Measurement object

/// Handle of a measurement object of an XcpClient
#[derive(Debug, Copy, Clone)]
pub struct XcpMeasurementObjectHandle(pub usize);

impl XcpMeasurementObjectHandle {
    /// Name of the object
    pub fn get_name(self, xcp_client: &mut XcpClient) -> &str {
        xcp_client.get_measurement_object(self).get_name()
    }
    /// Address of the object
    pub fn get_a2l_addr(self, xcp_client: &mut XcpClient) -> A2lAddr {
        xcp_client.get_measurement_object(self).get_a2l_addr()
    }
    /// Type of one element of the object
    pub fn get_a2l_type(self, xcp_client: &mut XcpClient) -> A2lType {
        xcp_client.get_measurement_object(self).get_a2l_type()
    }
}

/// A measurement object with its place in the DAQ lists
#[derive(Debug, Clone)]
pub struct XcpClientMeasurementObject {
    pub(super) name: String,
    /// Address with the event
    pub a2l_addr: A2lAddr,
    /// Type of one element
    pub a2l_type: A2lType,
    /// Array dimensions x, y (MATRIX_DIM), [1, 1] for a scalar, the elements are stored x fastest
    pub dim: [u16; 2],
    /// Conversion from raw to physical value
    pub conversion: A2lConversion,
    /// DAQ list number, set at measurement start
    pub daq: u16,
    /// ODT number in the DAQ list, set at measurement start
    pub odt: u8,
    /// Offset in the DAQ packet, set at measurement start
    pub offset: u16,
    /// Address of the 32 bit length field of a VLSD object (a BLOB with a measurement <name>.length), measured with a VLSD DAQ list
    pub vlsd_length: Option<A2lAddr>,
}

impl XcpClientMeasurementObject {
    /// Create a scalar measurement object
    pub fn new(name: &str, a2l_addr: A2lAddr, a2l_type: A2lType, conversion: A2lConversion) -> XcpClientMeasurementObject {
        XcpClientMeasurementObject {
            name: name.to_string(),
            a2l_addr,
            a2l_type,
            dim: [1, 1],
            conversion,
            daq: 0,
            odt: 0,
            offset: 0,
            vlsd_length: None,
        }
    }
    /// Measure as VLSD object, with the address of its length field
    pub fn with_vlsd_length(mut self, vlsd_length: Option<A2lAddr>) -> XcpClientMeasurementObject {
        self.vlsd_length = vlsd_length;
        self
    }
    /// Set the array dimensions x, y
    pub fn with_dim(mut self, dim: [u16; 2]) -> XcpClientMeasurementObject {
        self.dim = dim;
        self
    }
    /// Size of the object in bytes, all elements of an array
    pub fn size(&self) -> usize {
        self.a2l_type.size * self.dim[0] as usize * self.dim[1] as usize
    }
    /// Name of the object
    pub fn get_name(&self) -> &str {
        &self.name
    }
    /// Address with the event
    pub fn get_a2l_addr(&self) -> A2lAddr {
        self.a2l_addr
    }
    /// Type of one element
    pub fn get_a2l_type(&self) -> A2lType {
        self.a2l_type
    }
    /// Conversion from raw to physical value
    pub fn get_conversion(&self) -> &A2lConversion {
        &self.conversion
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a2l_type(size: usize, encoding: A2lTypeEncoding) -> A2lType {
        A2lType { size, encoding }
    }

    #[test]
    fn to_raw_without_conversion_rounds_and_checks_the_type_range() {
        let none = A2lConversion::default();
        assert_eq!(none.to_raw(3.6, a2l_type(2, A2lTypeEncoding::Unsigned)), Ok(A2lValue::Unsigned(4)));
        assert_eq!(none.to_raw(65535.0, a2l_type(2, A2lTypeEncoding::Unsigned)), Ok(A2lValue::Unsigned(65535)));
        assert!(none.to_raw(65536.0, a2l_type(2, A2lTypeEncoding::Unsigned)).is_err());
        assert!(none.to_raw(-1.0, a2l_type(1, A2lTypeEncoding::Unsigned)).is_err());
        assert_eq!(none.to_raw(-128.0, a2l_type(1, A2lTypeEncoding::Signed)), Ok(A2lValue::Signed(-128)));
        assert!(none.to_raw(128.0, a2l_type(1, A2lTypeEncoding::Signed)).is_err());
        assert_eq!(none.to_raw(0.25, a2l_type(4, A2lTypeEncoding::Float)), Ok(A2lValue::Float(0.25)));
        assert!(none.to_raw(1e39, a2l_type(4, A2lTypeEncoding::Float)).is_err());
        assert!(none.to_raw(f64::NAN, a2l_type(8, A2lTypeEncoding::Float)).is_err());
        assert!(none.to_raw(1.0, a2l_type(8, A2lTypeEncoding::Blob)).is_err());
    }

    #[test]
    fn to_raw_inverts_a_linear_conversion() {
        // physical = raw * 0.1 - 40, a temperature in a byte
        let linear = A2lConversion::new(Some(0.1), Some(-40.0), "degC");
        assert!(linear.is_linear());
        assert_eq!(linear.to_raw(-40.0, a2l_type(1, A2lTypeEncoding::Unsigned)), Ok(A2lValue::Unsigned(0)));
        assert_eq!(linear.to_raw(-15.04, a2l_type(1, A2lTypeEncoding::Unsigned)), Ok(A2lValue::Unsigned(250)));
        assert!(linear.to_raw(-14.0, a2l_type(1, A2lTypeEncoding::Unsigned)).is_err(), "raw 260 does not fit into a byte");
        assert_eq!(linear.to_physical_f64(A2lValue::Unsigned(250)), Some(-15.0));
        assert!(A2lConversion::new(Some(0.0), None, "").to_raw(1.0, a2l_type(4, A2lTypeEncoding::Float)).is_err());
    }

    #[test]
    fn to_raw_of_an_enum_is_its_number() {
        let enumeration = A2lConversion::new(None, None, "0 \"OFF\" 1 \"ON\"");
        assert!(enumeration.is_enum() && !enumeration.is_linear());
        assert_eq!(enumeration.to_raw(1.0, a2l_type(1, A2lTypeEncoding::Unsigned)), Ok(A2lValue::Unsigned(1)));
        assert_eq!(enumeration.to_physical_f64(A2lValue::Unsigned(1)), Some(1.0));
    }

    #[test]
    fn limits_of_a_calibration_object_are_physical() {
        let addr = A2lAddr { ext: 0, addr: 0, event: None };
        let o = XcpClientCalibrationObject::new(
            "t",
            addr,
            a2l_type(1, A2lTypeEncoding::Unsigned),
            A2lLimits { lower: -40.0, upper: -20.0 },
            A2lConversion::new(Some(0.1), Some(-40.0), "degC"),
        );
        assert!(o.is_within_limits(A2lValue::Unsigned(0)), "raw 0 is -40 degC, the lower limit");
        assert!(o.is_within_limits(A2lValue::Unsigned(200)), "raw 200 is -20 degC, the upper limit, not -19.999999999999996");
        assert!(!o.is_within_limits(A2lValue::Unsigned(201)), "raw 201 is -19.9 degC");
        assert!(!o.is_within_limits(A2lValue::Unsigned(255)), "raw 255 is -14.5 degC");
    }

    #[test]
    fn encode_is_the_inverse_of_decode() {
        let cases = [
            (a2l_type(1, A2lTypeEncoding::Signed), A2lValue::Signed(-2)),
            (a2l_type(2, A2lTypeEncoding::Unsigned), A2lValue::Unsigned(0xBEEF)),
            (a2l_type(4, A2lTypeEncoding::Float), A2lValue::Float(0.301)),
            (a2l_type(8, A2lTypeEncoding::Float), A2lValue::Float(-1.5e-300)),
        ];
        for (t, v) in cases {
            let bytes = t.encode(&v).unwrap();
            assert_eq!(bytes.len(), t.size);
            assert_eq!(t.decode(&bytes), Some(v));
        }
        assert_eq!(a2l_type(1, A2lTypeEncoding::Signed).encode(&A2lValue::Signed(-1)), Some(vec![0xFF]));
        // A value of another kind than the type is not encoded
        assert_eq!(a2l_type(4, A2lTypeEncoding::Float).encode(&A2lValue::Unsigned(1)), None);
        assert_eq!(a2l_type(2, A2lTypeEncoding::Unsigned).encode(&A2lValue::Label("ON".into())), None);
    }

    #[test]
    fn limits_contain_their_ends_within_a_tolerance() {
        let limits = A2lLimits { lower: -20.0, upper: 1000.0 };
        assert!(limits.contains(-20.0) && limits.contains(1000.0) && limits.contains(-19.999999999999996));
        assert!(!limits.contains(-20.1) && !limits.contains(1000.001));
    }

    #[test]
    fn test_a2l_type_decode() {
        assert_eq!(a2l_type(1, A2lTypeEncoding::Unsigned).decode(&[0xFF]), Some(A2lValue::Unsigned(255)));
        assert_eq!(a2l_type(1, A2lTypeEncoding::Signed).decode(&[0xFF]), Some(A2lValue::Signed(-1)));
        assert_eq!(a2l_type(2, A2lTypeEncoding::Signed).decode(&[0xFE, 0xFF, 0x55]), Some(A2lValue::Signed(-2)));
        assert_eq!(
            a2l_type(4, A2lTypeEncoding::Unsigned).decode(&[0x78, 0x56, 0x34, 0x12]),
            Some(A2lValue::Unsigned(0x12345678))
        );
        assert_eq!(a2l_type(8, A2lTypeEncoding::Unsigned).decode(&u64::MAX.to_le_bytes()), Some(A2lValue::Unsigned(u64::MAX)));
        assert_eq!(a2l_type(8, A2lTypeEncoding::Signed).decode(&i64::MIN.to_le_bytes()), Some(A2lValue::Signed(i64::MIN)));
        assert_eq!(a2l_type(4, A2lTypeEncoding::Float).decode(&0.1f32.to_le_bytes()), Some(A2lValue::Float(0.1)));
        assert_eq!(a2l_type(8, A2lTypeEncoding::Float).decode(&(-2.5f64).to_le_bytes()), Some(A2lValue::Float(-2.5)));
        assert_eq!(a2l_type(4, A2lTypeEncoding::Unsigned).decode(&[0, 0]), None); // too short
        assert_eq!(a2l_type(16, A2lTypeEncoding::Blob).decode(&[0; 16]), None);
    }

    #[test]
    fn test_a2l_conversion() {
        // No conversion, the type of the raw value is kept, also for values a f64 can not represent
        let c = A2lConversion::new(None, None, "");
        assert_eq!(c.convert(A2lValue::Unsigned(u64::MAX)), A2lValue::Unsigned(u64::MAX));
        assert_eq!(c.convert(A2lValue::Signed(-5)).to_string(), "-5");
        assert_eq!(c.unit(), "");
        assert!(!c.is_enum());

        // Unit only, factor 1 and offset 0 are no conversion
        let c = A2lConversion::new(Some(1.0), Some(0.0), "Volt");
        assert_eq!(c.convert(A2lValue::Unsigned(7)), A2lValue::Unsigned(7));
        assert_eq!(c.unit(), "Volt");

        // Linear
        let c = A2lConversion::new(Some(0.5), Some(-10.0), "km/h");
        assert_eq!(c.convert(A2lValue::Unsigned(100)), A2lValue::Float(40.0));
        assert_eq!(c.convert(A2lValue::Signed(-4)), A2lValue::Float(-12.0));
        assert_eq!(c.convert(A2lValue::Float(1.0)), A2lValue::Float(-9.5));
        let c = A2lConversion::new(None, Some(1.5), "");
        assert_eq!(c.convert(A2lValue::Unsigned(1)).to_string(), "2.5");

        // Enum, a value without a label and a float are not converted
        let c = A2lConversion::new(Some(2.0), None, r#"0 "none" 1 "calc" 2 "stand by" -1 "error""#);
        assert!(c.is_enum());
        assert_eq!(c.unit(), "");
        assert_eq!(c.enum_labels().unwrap().len(), 4);
        assert_eq!(c.convert(A2lValue::Unsigned(1)), A2lValue::Label("calc".into()));
        assert_eq!(c.convert(A2lValue::Unsigned(2)).as_label(), Some("stand by"));
        assert_eq!(c.convert(A2lValue::Signed(-1)).to_string(), "error");
        assert_eq!(c.convert(A2lValue::Unsigned(3)), A2lValue::Unsigned(3));
        assert_eq!(c.convert(A2lValue::Unsigned(u64::MAX)), A2lValue::Unsigned(u64::MAX));
        assert_eq!(c.convert(A2lValue::Float(1.0)), A2lValue::Float(1.0));

        // Not in enum format, a physical unit
        for unit in ["m/s", "1 2", r#"0 "a" 1"#, r#"0 "a" x "b""#, r#"0 "a"#, "0", r#""a""#] {
            let c = A2lConversion::new(None, None, unit);
            assert!(!c.is_enum(), "{}", unit);
            assert_eq!(c.unit(), unit);
        }
    }

    #[test]
    fn test_a2l_conversion_from_support_data() {
        use xcp_registry::McObjectType;
        let c = A2lConversion::from(&McSupportData::new(McObjectType::Measurement).set_linear(0.1, 2.0, "Volt"));
        assert_eq!(c.convert(A2lValue::Unsigned(10)), A2lValue::Float(3.0));
        assert_eq!(c.unit(), "Volt");
        let c = A2lConversion::from(&McSupportData::new(McObjectType::Measurement).set_unit(r#"0 "OFF" 1 "ON""#));
        assert_eq!(c.convert(A2lValue::Unsigned(1)), A2lValue::Label("ON".into()));
    }

    #[test]
    fn test_a2l_conversion_bool() {
        use xcp_registry::{McAddress, McDimType, McObjectType, Registry};
        let mut registry = Registry::new();
        let mut conversion = |name: &'static str, value_type, unit: &'static str| {
            let support_data = McSupportData::new(McObjectType::Measurement).set_unit(unit);
            registry
                .instance_list
                .add_instance(name, McDimType::new(value_type, 1, 1), support_data, McAddress::new_event_dyn(0, 1, 0))
                .unwrap();
            A2lConversion::from(registry.instance_list.get_instance(name, McObjectType::Measurement, None).unwrap())
        };
        let c = conversion("flag", McValueType::Bool, "");
        assert_eq!(c.convert(A2lValue::Unsigned(0)), A2lValue::Label("false".into()));
        assert_eq!(c.convert(A2lValue::Unsigned(1)), A2lValue::Label("true".into()));
        let c = conversion("switch", McValueType::Bool, r#"0 "OFF" 1 "ON""#);
        assert_eq!(c.convert(A2lValue::Unsigned(1)), A2lValue::Label("ON".into()));
        assert!(!conversion("byte", McValueType::Ubyte, "").is_enum());
    }
}
