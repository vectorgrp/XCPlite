# xcpclient library API

Compact overview of the public API of the `xcpclient` library, version 4.5. The reference with all details is the rustdoc: `cargo doc --no-deps --open` in `tools/xcpclient`. Runnable programs are in [examples](../examples).

The library is a client for XCPlite targets, not a generic XCP client. Until xcpclient is published on crates.io, the API may change with any version.

## Use

```toml
[dependencies]
xcpclient = { path = "<XCPlite>/tools/xcpclient", default-features = false }
tokio = { version = "1", features = ["full"] }
```

```rust
use xcpclient::{Session, TransportProtocol, parse_dest_addr};

#[tokio::main]
async fn main() -> xcpclient::Result<()> {
    let mut session = Session::new(TransportProtocol::Udp, parse_dest_addr("127.0.0.1", 5555)?);
    session.connect().await?;
    session.upload_a2l().await?;

    let parameter = session.read_parameter("params.counter_max").await?;
    session.write_parameter("params.counter_max", 500).await?;

    let values = session.start_measurement(&["counter"]).await?;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    println!("counter = {:?}", values.last_value("counter"));
    session.stop_measurement().await?;
    session.disconnect().await
}
```

- The methods of a `Session` which talk to the target are `async` and need a tokio runtime.
- Cargo features: `cli` (default) and `mcp` belong to the command line tool, a program which uses the library needs neither.
- The library reports through its results and the `log` crate. It writes to stdout only on request (`A2lOptions::verbose`, `MeasurementOptions::console`).
- Names are the names of the A2L file. Struct members are objects of their own: `params.counter_max`.
- Values are physical values (after the conversion of the A2L file), if not said otherwise.

## Overview

| Item | Purpose |
|---|---|
| `Session` | A session with one XCP server: connect, A2L, calibration, measurement. The entry point |
| `Error`, `Result<T>` | Error type of the session level |
| `A2lOptions`, `A2lInfo`, `A2lSource`, `EpkCheck`, `DefaultEvent` | Where the A2L file comes from, what was loaded |
| `TargetInfo`, `TransportProtocol` | Target identification and connection |
| `ParameterInfo`, `ParameterValue`, `XcpParameterInfo`, `XcpAxis` | Calibration parameters |
| `MeasurementOptions`, `MeasurementSummary`, `XcpMeasurementInfo` | Measurement |
| `ValueStore` (`value_writer`) | Last values and window statistics of a running measurement |
| `DaqWriter` (`daq_writer`) | Trait for an own measurement data writer |
| `A2lValue`, `A2lType`, `A2lTypeEncoding`, `A2lLimits`, `A2lConversion` | Values, types, limits, conversions |
| `console_writer`, `csv_writer`, `mdf_writer`, `mcap_writer`, `perfetto_writer` | The built-in writers |
| `xcp_client` | Low level XCP client, `Session` is built on it |
| `xcp_registry` | Re-export of the registry crate, type of `Session::registry` |
| `parse_dest_addr`, `a2l_file_path`, `format_values`, `format_rows`, `set_udp_recv_buffer_size`, `VERSION` | Helpers |

## Session

### Connection

| Method | |
|---|---|
| `new(protocol, dest_addr) -> Session` | Not connected. `protocol` is `TransportProtocol::Udp` or `Tcp` |
| `set_bind_addr(addr)` | Local address of the UDP socket, before the connect |
| `async connect()` | Connect and read ECU name, A2L name and EPK. SERV_TEXT of the target is logged at info level |
| `async connect_with(connect_mode, text_decoder)` | Other XCP connect mode or an own `XcpTextDecoder` for SERV_TEXT |
| `async disconnect()` | Does nothing if not connected |
| `is_connected() -> bool` | |
| `async check_connection() -> bool` | GET_STATUS, while measuring GET_DAQ_CLOCK. Call it about once a second while measuring, the timestamps then follow the clock of the target |
| `target_info() -> TargetInfo` | `ecu_name`, `dest_addr`, `protocol`, `epk`, `xcp` (`XcpConnectInfo`), `connected_for` |
| `ecu_name()`, `a2l_name()`, `ecu_epk()` `-> &str` | Empty if not connected or not provided |

`set_udp_recv_buffer_size(bytes)` sets the receive buffer the UDP socket of the next connect asks for (default 8 MiB).

### A2L description

One of these must succeed before parameters or signals are used. Loading from a file and creating from an ELF file also work without a connection.

| Method | |
|---|---|
| `async upload_a2l()` | Upload the A2L file from the target into the working directory and load it. An existing file of this name is kept, the upload goes to `<name>_upload.a2l` |
| `async load_a2l(path)` | Load an A2L file. Connected: another EPK is an error |
| `async create_a2l(elf_path)` | Create an A2L file from an ELF file and load it. Connected: events and calibration segments come from the target, another EPK is an error |
| `async load_a2l_with(&A2lOptions, confirm_epk_mismatch)` | All of the above with all options. The callback `Fn(file_epk, target_epk) -> Result<()>` decides on an EPK mismatch, an error aborts |
| `async create_a2l_file(&A2lOptions, confirm_epk_mismatch) -> A2lInfo` | Create an A2L file without loading it into the session |
| `a2l_info() -> Option<&A2lInfo>` | `a2l_path`, `source`, `epk_check`, counts of events, segments, measurements and parameters |
| `a2l_path() -> &Path` | The A2L file used |
| `registry() -> Option<&xcp_registry::Registry>` | Events, calibration segments and instances of the loaded A2L file |

`A2lOptions` (has `Default`) has the fields of the command line options of the same names: `a2l`, `a2l_dir`, `upload_a2l`, `create_a2l`, `create_a2l_template`, `fix_a2l`, `embed_aml`, `max_struct_array`, `elf`, `upload_elf`, `elf_unit_limit_min`, `elf_unit_limit`, `elf_var_filter`, `elf_unit_filter`, `elf_skip_no_metadata`, `default_event` (`DefaultEvent::Id(u16)` or `Name(String)`), `verbose`.

ELF files only: an executable built on macOS (Mach-O) is rejected.

### Calibration

| Method | |
|---|---|
| `find_parameters(regex) -> Vec<String>` | Names of the matching calibration parameters |
| `is_parameter(name) -> Option<bool>` | None if there is no object with this name |
| `parameter_info(name) -> Option<XcpParameterInfo>` | Description from the A2L file: type, `dim`, axes, unit, limits, conversion. Needs no connection |
| `describe_parameter(name) -> Option<String>` | Layout of an array, curve or map as text, None for a scalar |
| `async read_parameter(name) -> ParameterInfo` | Description and `value: Option<ParameterValue>` of a scalar |
| `async read_value(name) -> (Vec<A2lValue>, String)` | All elements and the unit, of a parameter or a signal (polling) |
| `async write_parameter(name, value)` | `value` is a number of any type or a `ParameterValue` |
| `async write_parameter_elements(name, &[(index, f64)])` | Elements of an array, curve or map, index row-major: `y * x_dim + x` |
| `async write_parameters(&[(name, &[(index, f64)])])` | Several parameters, applied together by the target (modify group) |
| `check_parameter_elements(name, elements)` | The checks of a write without writing, needs no connection |
| `async modified_parameters(changes) -> Vec<String>` | Names of the parameters which do not have their default value. `changes` are values not written yet, as for `write_parameters` |
| `async reset_parameters() -> usize` | All calibration segments back to their default values, returns the number of segments |
| `can_freeze() -> bool`, `async freeze_parameters() -> usize` | The target stores the present values permanently, they are the default values from its next start on |
| `async upload_parameters(file) -> usize` | Working pages of all calibration segments from the target into a file (`.hex` or `.bin`) |
| `async download_parameters(file) -> usize` | From a file to the target |

- A written value is checked against the limits of the A2L file and against the range of the type. All elements of a call are checked before anything is written.
- A parameter inside a calibration segment is read from the target once in a connection, then the session keeps its value. A parameter outside the segments is read each time.
- Do not drop the future of `read_parameter` before it is ready.
- `ParameterValue` is `Signed(i64)`, `Unsigned(u64)` or `Float(f64)`, with `as_f64()` and `From` for all number types.

### Measurement

| Method | |
|---|---|
| `find_measurements(regex) -> Vec<String>` | Names of the matching measurable objects |
| `measurement_info(name) -> Option<XcpMeasurementInfo>` | Address, type, `dim`, unit, comment, event name, enum labels |
| `describe_measurement(name) -> Option<String>` | The same as text |
| `async start_measurement(&[names]) -> ValueStore` | No output files. An unknown name is an error |
| `async start_measurement_with(Vec<String>, &MeasurementOptions, Vec<Box<dyn DaqWriter>>)` | Output files, console output and own writers. Unknown names are skipped, `Error::NothingToMeasure` if none is left |
| `async stop_measurement() -> Option<MeasurementSummary>` | Completes the output files, also when the stop command fails |
| `abort_measurement()` | Completes the measurement locally, for a lost connection |
| `is_measuring() -> bool` | |
| `measurement_progress() -> Option<MeasurementSummary>` | Statistics so far |
| `measurement_counts() -> (signals, daq_lists)` | |
| `measurement_stall() -> Option<Duration>` | The receive task stood still for 2 s or more: packets may be lost, stop the measurement |

- `MeasurementOptions` (has `Default`): file names `csv`, `mdf`, `mcap`, `perfetto` (empty: no output in this format), `trace_auto` (`off`, `context`, `links`, `all`), `console`.
- `MeasurementSummary`: `elapsed_us`, `event_count`, `byte_count`, `packet_count`, `lost_count`, `dropped_count`, and `log()`.

## ValueStore

The current values of a running measurement, returned by `start_measurement`. For `start_measurement_with`, create one with `ValueStore::new()` and pass `Box::new(store.writer())` as a writer.

| Method | |
|---|---|
| `last_value(name) -> LastValue` | `NotMeasured`, `NoSample { event_name }` or `Value { values, unit, age }` |
| `contains(name)`, `is_running()`, `counts()`, `last_sample_age()` | State of the measurement |
| `begin_window(&[String]) -> Vec<String>` | Start a statistics window, returns the names which are not measured |
| `end_window() -> (Duration, Vec<WindowStatistics>)` | Per signal: `count`, `min_max_mean`, `first`, `last`, `name`, `unit`, `event_name` |

## Own writer: DaqWriter

A writer gets every sample of a measurement. It is called from the receive task: keep it short, do not block. A writer which returns an error is removed, the measurement goes on. See [custom_writer.rs](../examples/custom_writer.rs).

```rust
pub trait DaqWriter: Send {
    fn name(&self) -> &'static str;
    fn start(&mut self, layout: &DaqLayout, start_ns: u64) -> io::Result<()>;
    fn write(&mut self, sample: &DaqSample) -> io::Result<()>;
    fn stop(&mut self, stop_ns: u64) -> io::Result<()>;
    fn tick(&mut self) -> io::Result<()> { Ok(()) }   // about every 10 ms
    fn supports_vlsd(&self) -> bool { false }         // variable size samples
}
```

- `DaqLayout`: `daq_lists: Vec<XcpDaqList>`, `header_size`, `timestamp_size`, `timestamp_resolution_ns`.
- `XcpDaqList`: `event_id`, `event_name`, `entries: Vec<OdtEntry>`, `size`, `odt_sizes`, `vlsd`.
- `OdtEntry`: `name`, `a2l_type`, `dim`, `a2l_addr`, `conversion`, `offset` into the payload. `decode(data)` gives the physical value of the first element, `decode_array(data)` of all, `decode_raw(data)` the raw value.
- `DaqSample`: `daq`, `daq_list`, `time_ns`, `timestamp` (raw ticks, 64 bit), `lost` (packets lost before this one), `data` (payload), `packet` (as received).

## Built-in writers

`MeasurementOptions` creates them from file names. They can also be created directly and passed as own writers, each implements `DaqWriter`:

| Writer | Constructors |
|---|---|
| `csv_writer::CsvWriter<W>` | `create(filename)`, `new(writer)`, `with_skip(names)` |
| `mdf_writer::MdfWriter<W>` | `create(filename)`, `new(writer)`, `with_ecu_name(name)` |
| `mcap_writer::McapWriter<W>` | `create(filename)`, `new(writer)`, `with_ecu_name(name)` |
| `perfetto_writer::PerfettoWriter<W>` | `create(filename)`, `new(writer)`, `set_contexts`, `set_ecu_name` |
| `console_writer::ConsoleWriter<W>` | `new(writer)` |
| `value_writer::ValueWriter` | `ValueStore::writer()` |

`perfetto_writer::open::open_trace(file, timeout)` serves a trace file to the Perfetto UI and opens it in the default browser, `check_trace_file(path)` checks it.

## Values and types

| Type | |
|---|---|
| `A2lValue` | `Signed(i64)`, `Unsigned(u64)`, `Float(f64)`, `Label(String)` (enum). `as_f64()`, `as_label()`, `Display` |
| `A2lType` | `size`, `encoding: A2lTypeEncoding` (`Signed`, `Unsigned`, `Float`, `Blob`). `decode(bytes)`, `encode(raw)` |
| `A2lAddr` (`xcp_client`) | `ext`, `addr`, `event: Option<u16>` |
| `A2lLimits` | `lower`, `upper`, physical. `contains(physical)` |
| `A2lConversion` | Linear or enum. `factor()`, `offset()`, `unit()`, `enum_labels()`, `convert(raw)`, `to_physical_f64(raw)`, `to_raw(physical, type)` |
| `XcpAxis` | `Shared(name)` (COM_AXIS), `Fixed(conversion name)` (FIX_AXIS) |

`format_values(&[A2lValue], unit)` and `format_rows(&[A2lValue], x_dim)` format values as text, as the command line tool prints them.

## Errors

`xcpclient::Result<T>` is `Result<T, Error>`. `Error` is `#[non_exhaustive]`, `Send + Sync`, its `Debug` is the text:

| Variant | |
|---|---|
| `Xcp(XcpError)` | Error response of the target or command timeout, `get_error_code()`, codes in `xcp_client::xcp` |
| `NotConnected` | The operation needs a connection |
| `EpkMismatch { file, target }` | EPK of an A2L or ELF file differs from the target |
| `NotAvailable(String)` | The target does not provide this file for an upload |
| `NothingToMeasure` | None of the signals can be measured |
| `UnknownName(String)` | Not a signal or parameter of the A2L file |
| `Io(std::io::Error)` | File or network |
| `Message(String)` | Everything else, also `From<String>` and `From<&str>` |

## Low level: xcp_client

`xcp_client::XcpClient` is the XCP client a `Session` owns: commands, calibration and measurement objects by handle, DAQ setup, with `Box<dyn Error>` results. It is public, but a `Session` gives no access to its client and the level is less stable than `Session`. `xcp_client::xcp` has the constants of the XCP protocol, `XcpError` and `XcpCommandBuilder`.

Not public: the ELF/DWARF reader, the reader of the XCPlite persistence file and the A2L fix. They are reached through `A2lOptions` and `download_parameters`.
