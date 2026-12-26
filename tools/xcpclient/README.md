# xcpclient

XCP test client and A2L generator for XCPlite, implemented in Rust

XCP client v4.x for testing XCP servers and managing A2L and HEX files. Changes are documented in [CHANGELOG.md](CHANGELOG.md).


## Scope

xcpclient has three purposes:

- **Testing xcplib**: integration tests, test sequences, measurement and calibration from the command line and in scripts.
- **Generating A2L files** for XCPlite applications: upload from the target or creation from ELF/DWARF debug information.
- **Library** for own XCP clients for XCPlite targets, the command line tool is built on it, see [Library](#library).

What it is not:

- It is not a general purpose XCP client. It is a partial XCP implementation with protocol settings hard-coded for XCPlite, and it does not promise to work with other XCP implementations.
- It is not a replacement for a full featured measurement and calibration tool like CANape.


## Features

- Connect to XCP on Ethernet servers via TCP or UDP and show information about the XCP protocol and the target ECU
- Upload A2L or ELF files from XCP servers (GET_ID command)
- Create A2L files from ELF/DWARF debug information including event and memory segment information obtained from the XCP server or from an ELF file
- Create A2L file templates from a XCPlite ELF/DWARF
- Fix A2L files with event and memory segment information from the XCP server
- Read and write calibration variables (CAL)
- Upload (from target) and download (to target) binary files (Intel-HEX) with calibration segment data
- List available measurement variables and parameters with regex patterns
- Test data acquisition (DAQ)
- Execute test sequences
- Check the EPK of the A2L file against the EPK reported by the target, abort on mismatch unless `--yes` is given
- Load options from a TOML configuration file (`--config`, see `xcpclient.toml`)
- Run as MCP server for AI assistants (`--mcp`), see [MCP server mode](#mcp-server-mode)


## Offline A2L generation

xcpclient contains the XCPlite specific ELF/DWARF to A2L generator: `xcpclient --create-a2l --elf <binary>` reads the markers the XCPlite instrumentation macros leave in the ELF file (events, calibration segments, trigger points, metadata) and the DWARF debug information, and writes a complete A2L file without any runtime A2L code in the application. The workflow, the rules for the application code, the naming of types and variables, the supported types and the diagnostics are described in
[docs/OFFLINE_A2L.md](../../docs/OFFLINE_A2L.md), the markers in [docs/TECHNICAL.md](../../docs/TECHNICAL.md#instrumentation-markers-for-offline-a2l-tools).

The generator reads ELF files with DWARF debug information (Linux, QNX, embedded targets). macOS and Windows are not supported.  

xcpclient exits with status 1 on any error (connection failed, ELF or A2L file not found or not usable, test failed), so scripts can
detect failures by the exit status.



## Build and Install

```bash
cd tools/xcpclient
cargo install --path . --locked
```

With the [MCP server mode](#mcp-server-mode):

```bash
cargo install --path . --locked --features mcp
```

## Test

```bash
cd tools/xcpclient
cargo test
```

The MCP server mode has end-to-end scenarios against a running target (`build/hello_xcp`) in addition, see [tests/mcp/README.md](tests/mcp/README.md):

```bash
python3 tests/mcp/run_all.py
```


## Command line examples

### Usage

```bash
# Print usage 
xcpclient -h
# Print usage verbose
xcpclient --help
```

### List all calibration or measurement variables

```bash
xcpclient --dest-addr 192.168.0.206 --udp --list-cal .
xcpclient --dest-addr 192.168.0.206 --udp --list-mea .
```

### Set a calibration variable

Set variable counter_max to 1000
```bash
xcpclient --dest-addr 192.168.0.206 --port 5555 --tcp --cal counter_max 1000
```

### Measure variables

Measure everything from uploaded A2L file for 5 seconds with detailed log to terminal:  

```bash
xcpclient --dest-addr=127.0.0.1  --udp --upload-a2l --mea ".*" --time 5 --verbose 2
```

With A2L file given:  

```bash
xcpclient --dest-addr=192.168.0.206  --tcp --a2l hello_xcp.a2l  --mea ".*" 
```

Variables without a fixed event (global variables in an A2L file generated from an ELF file) are measured with the event given by `--default-event`. The event is given by its id or by its name (a C identifier, looked up in the event list of the XCP server, the ELF file or the A2L file, xcpclient aborts if the name is not found). When the A2L file is created from an ELF file, `--default-event` assigns the event to such variables in the A2L file:

```bash
xcpclient --dest-addr=192.168.0.146 --udp --a2l freertos_demo.a2l --default-event 0 --mea global_counter --time 5
xcpclient --dest-addr=192.168.0.146 --udp --a2l freertos_demo.a2l --default-event mainloop --mea global_counter --time 5
```

With ELF file given, creates an A2L file from the ELF file and XCP server information about events and memory segments, then measures the specified variable:  

```bash
xcpclient --udp --elf build/hello_xcp --mea "counter" --verbose 2
```

### Upload the A2L file to be used from the target

```bash
xcpclient --dest-addr=192.168.0.206:5555 --tcp --upload-a2l   
```

### Create an A2L file for a target from ELF without on-target A2L generation support

Create an A2L file from the ELF file (and optional XCP server information about events and memory segments), then save the A2L file as hello_xcp.a2l:
```bash

# offline
xcpclient --offline --elf examples/no_a2l_demo/CANape/no_a2l_demo.elf --a2l examples/no_a2l_demo/CANape/no_a2l_demo_template.a2l --create-a2l-template 
xcpclient --offline --elf examples/no_a2l_demo/CANape/no_a2l_demo.elf --a2l examples/no_a2l_demo/CANape/no_a2l_demo.a2l --create-a2l

# online with XCP server information about events and memory segments
xcpclient --dest-addr=192.168.0.206:5555 --udp  --create-a2l --elf no_a2l_demo.elf --a2l no_a2l_demo.a2l 
```

Upload the ELF file into hello_xcp.elf and create an A2L file from the ELF file and XCP server information about events and memory segments, then save the A2L file as hello_xcp.a2l:
```bash
xcpclient --dest-addr=192.168.0.206:5555 --udp --create-a2l --upload-elf --elf hello_xcp.elf --a2l hello_xcp.a2l 
```

### Upload the current calibration data from the target into an Intel-HEX file

```bash
xcpclient --dest-addr=192.168.0.206:5555 --udp --a2l hello_xcp.a2l --upload-bin --bin hello_xcp.hex
```


#### Demo

```bash
# A2L from the ELF file of no_a2l_demo, offline
cargo r -- --elf no_a2l_demo.elf --log-level 3 --create-a2l --a2l no_a2l_demo.a2l --offline

# A2L with the event and segment information of the running target
cargo r -- --dest-addr 192.168.0.206 --udp --elf no_a2l_demo.elf --log-level 3 --create-a2l --a2l no_a2l_demo.a2l

cargo r -- --dest-addr 192.168.0.206 --udp --elf no_a2l_demo.elf --log-level 3 --create-a2l --a2l no_a2l_demo.a2l --list-mea 'counter'

cargo r -- --dest-addr 192.168.0.206 --udp --elf no_a2l_demo.elf --log-level 3 --create-a2l --a2l no_a2l_demo.a2l --mea 'counter' --time 5 --verbose 2
```



## Save measurement data to MDF4

`--mdf <file>` writes the measurement to an ASAM MDF 4.1 file, which can be opened with CANape, asammdf and other MDF tools.

```bash
xcpclient --udp --mea '.*' --time 5 --mdf measurement.mf4
```

The payload of the DAQ packets is stored as received, without decoding, the MDF metadata describes its binary layout. Each DAQ list is a channel group with the event name as acquisition name and the ECU name as source. A record is the DAQ list number (2 byte record id), the timestamp (64 bit, ticks since the measurement start, the master channel `time` in s) and the payload of the DAQ packet. The signals are raw values with their conversion: factor and offset as linear conversion, enums as value to text conversion, and the unit.

The start time of the file (HD block) is the time of the PC. The time 0 of the records is the DAQ clock of the target at the measurement start, which has its own epoch. This value and the resolution of the DAQ clock are in the comment of the HD block, as `start_time_ns` and `timestamp_resolution_ns` in its `<common_properties>`, the same names and values as in the metadata of the MCAP file. A tool needs them to place an absolute DAQ clock value among the signals, such as `<context>.link_time` of a span link, on the time axis.

### The DAQ clock of the target and the MDF file

The timestamps of a measurement come from the DAQ clock of the target. XCPlite has two clocks to choose from, in `src/xcplib_cfg.h` (see [docs/xcplib_cfg.md](../../docs/xcplib_cfg.md)). An application may also provide its own clock with `ApplXcpRegisterGetClockCallback`, as the `ptp` configuration does.

| | `OPTION_CLOCK_EPOCH_ARB` (default) | `OPTION_CLOCK_EPOCH_PTP` |
|---|---|---|
| Clock | `CLOCK_MONOTONIC_RAW` (`CLOCK_MONOTONIC` on QNX) | `CLOCK_REALTIME` |
| Value | Time since an arbitrary point, on Linux and macOS the system start | Time since 1.1.1970 |
| Adjusted by the operating system | Never. It always runs forward at the rate of the oscillator | Yes, by NTP, PTP or a user who sets the time. It may run slower or faster and may jump, also backwards |
| Comparable between targets | No | Yes, as far as their clocks are synchronized |

`OPTION_CLOCK_EPOCH_ARB` is the default because its clock is monotonic: the timestamps of a thread never decline and a time difference is not distorted by an adjustment. Speed is not a reason for either of them, a clock read costs the same with both:

| | `CLOCK_MONOTONIC_RAW` | `CLOCK_REALTIME` |
|---|---|---|
| macOS 26, Apple silicon | 14 ns | 13 ns |
| Linux 6.12, Raspberry Pi 5 (aarch64) | 35 ns | 33 ns |

Measured with 20 million calls of `clock_gettime` in a loop. Not measured on x86.

What is the same in the MDF file with both clocks:

- The start time of the file (HD block) is the time of the PC at the measurement start, not a time of the target.
- The time of a record is the DAQ clock relative to the measurement start, so the time axis starts at 0.
- `start_time_ns` in the comment of the HD block is the DAQ clock of the target at the measurement start. An absolute DAQ clock value among the signals is placed on the time axis by subtracting it.

What differs:

| | `OPTION_CLOCK_EPOCH_ARB` | `OPTION_CLOCK_EPOCH_PTP` |
|---|---|---|
| `start_time_ns` | Time since the system start of the target. It is not a date, the date of the measurement is only the start time of the file, taken from the PC | Date and time of the measurement start as the target knows it. It differs from the start time of the file by the offset between the clocks of the target and the PC |
| Time axis | Even, a difference of two timestamps is the elapsed time | Follows the adjustments of the clock: when the clock of the target is set or stepped during the measurement, the time axis has a jump, and records may be in declining order. The 32 bit timestamps of the DAQ packets are extended to 64 bit relative to the newest timestamp, a jump of more than 2.1 s is not followed correctly |
| Two files of different targets | Have no common time base, they can only be aligned by the start times of the files (PC time) | Can be aligned by `start_time_ns` plus the record time, as exactly as the clocks of the targets are synchronized |
| Absolute DAQ clock values among the signals (`<context>.link_time`) | Below 2^53 ns for 104 days after the system start, so exact as 64 bit float | About 1.8e18 ns, above 2^53: a tool which reads them as 64 bit float loses about 256 ns, read them as 64 bit integer |

The file is unsorted (all channel groups in one data group), MDF tools sort it when they open it. It is finalized when the measurement stops. If xcpclient is terminated without stopping the measurement, the file stays unfinalized (`UnFinMF`), MDF tools can repair it.

Tested with CANape, vSignalyzer and asammdf.  

```bash
~/.venvs/asammdf/bin/pip install "asammdf[gui]==8.8.33"
~/.venvs/asammdf/bin/asammdf
```

## Save measurement data to MCAP

`--mcap <file>` writes the measurement to an [MCAP](https://mcap.dev) file, the container format of Foxglove, Lichtblick and ROS 2 tools.

```bash
xcpclient --udp --mea '.*' --time 5 --mcap measurement.mcap
```

MCAP stores timestamped messages, a schema describes their format. Each DAQ list is a channel, its topic is the event name (`/Mainloop`). A message is the payload of a DAQ packet as received, `log_time` is the DAQ timestamp in ns. The schema is a ROS 1 message definition (`ros1msg`): ros1 serializes packed and little endian, so the definition describes the binary layout of the payload exactly, gaps are `uint8[n]` padding fields. The field names are the signal names with `.` and other characters which are not allowed replaced by `_` (`Mainloop.value1` is the field `Mainloop_value1`).

MCAP has no conversions and units, the values are raw values. Factor and offset, enum labels and the unit of each signal are in the comments of the message definition and in the channel metadata (`<field>.factor`, `<field>.offset`, `<field>.labels`, `<field>.unit`, `<field>.name` is the signal name). A metadata record `xcp` contains the ECU name and the timestamp resolution.

A VLSD object (variable length, see below) is a channel of its own, its topic is the object name (`/foxglove_point_cloud_`). Its schema is the OMG IDL from the A2L file (`omgidl`), with the root type as name (`foxglove::PointCloud`), the message encoding is `cdr` and a message is the data of a sample without the length field. Samples with length 0 are skipped. This is the format of Foxglove for CDR messages, a `foxglove::PointCloud` is shown in its 3D panel.

The messages are written in zstd compressed chunks of 1 MB, the index and statistics are written when the measurement stops. If xcpclient is terminated without stopping the measurement, the last chunk is lost and the file has no index, `mcap recover` from the [MCAP CLI](https://mcap.dev/guides/cli) repairs it.

Tested with PlotJuggler 4.2.1 (<https://app.plotjuggler.io>) and Lichtblick.  

PlotJuggler: in the browser version <https://app.plotjuggler.io>, open the file with "Upload your own..." in the welcome dialog or the open button in Sources. In the MCAP Parser dialog, select the timestamp `log`, it is the DAQ timestamp. The signals are in the tree under the topic (`/Mainloop`), drag them into a plot. PlotJuggler ignores the channel metadata, the plots show raw values.



## Export spans and signals to Perfetto

`--perfetto <file>` writes the measurement as a trace file in the Chrome Trace Event JSON format. Open it with <https://ui.perfetto.dev> ("Open trace file"), the file is processed locally in the browser. See `thread_context_demo` how to instrument an application for Perfetto with context and span information.   

```bash
xcpclient --udp --mea '.*' --time 5 --perfetto trace.json
xcpclient --udp --mea 'Mainloop.channel1' --time 5 --perfetto trace.json
```

The second command measures one signal, xcpclient adds the span and link signals needed for the trace, see "Trace signals" below.

| In Perfetto | From XCP |
|---|---|
| Process | A context (`xcp::Context`, for example `SigGen1`). Signals which do not belong to a context are in a process named after the ECU |
| Thread track | A thread which executed spans in the context (`thread 1`, `thread 2`, ...), from the signal `<context>.thread` |
| Slice | A span (`DaqSpan`), nested spans are stacked |
| Counter track | A numeric signal as physical value, with its unit |
| State track | An enum signal, one slice per state, named with the enum label |
| Flow (arrow) | A span link (`xcp::LinkSpan`), from the producer span to the consumer span |

- A context is found in the A2L file by its signals `<context>.span`, `.level` and `.span_dt`. A signal belongs to the context which is the prefix of its name or, if none, of the name of its event (`<context>.<name>`). Each context is a process, also when its spans are not measured.
- `<context>.thread` needs `OPTION_DAQ_SPAN_THREAD` on the target (not defined by default). Without it, there is one track `spans` per context. This is correct as long as a context is executed by one thread at a time, otherwise spans are cut and xcpclient prints a warning with the number of samples which did not fit.
- Lost samples and a measurement which starts inside a span are handled: the open spans are resynchronised to the nesting level of the next sample, a span the begin of which was not seen is named `(unknown)`. Spans which are still open at the end of the measurement end at the last sample of their track.
- A span link is a sample of the event `<context>.links` of the consumer context, with the signals `<context>.link_context` (enum `conv.contexts`), `.link_time` and, if available, `.link_span`, `.link_thread` and `.link_consumer_thread`. It is written as a flow in format v1: `"ph":"s"` on the track of the producer context at the producer timestamp, and `"ph":"f"` with `"bp":"e"` on the track of the consumer at the time of the sample. Perfetto binds each end to the innermost slice which encloses its timestamp. The span signals of the producer context must be measured as well (added with `--trace-auto links`), links which can not be resolved (producer context not measured, captured before the measurement start) are counted and reported. In the Perfetto UI, click a slice to see its arrows.
- Timestamps are relative to the start of the measurement, with ns resolution.
- A span is written when it ends, so the file is not sorted by time. Perfetto sorts on import.

See `examples/thread_context_demo` for contexts and spans.


### Trace signals

With `--perfetto`, it is enough to select the signals of interest with `--mea`. The span and link signals of the contexts are added to the measurement, depending on `--trace-auto`:

| `--trace-auto` | Added |
|---|---|
| `off` | Nothing. Warns which signals are missing for spans and arrows |
| `context` | The spans of the contexts of the selected signals |
| `links` (default) | Also the span links of these contexts and, if there are any, the spans of all contexts. The producer of a span link is only known at runtime, so every context is a possible producer |
| `all` | The spans and span links of all contexts |

The added signals are listed in the log and are not written to the CSV file. The spans of a context with a fast task add data rate, in `thread_context_demo` the spans of `SigGen1` (three nested spans every 25 µs) are most of the measured data. Use `--trace-auto context` to keep them out, the arrows from these contexts are then counted as not resolved.




## MCP server mode

With `--mcp`, xcpclient is a server for the Model Context Protocol (MCP): an AI assistant such as Claude Code operates the target in natural language ("connect to 192.168.0.206", "what is counter_max", "set it to 2000", "record all signals for a minute"). xcpclient keeps the XCP connection between the requests. [docs/MCP.md](../../docs/MCP.md) explains MCP, the tools and their limits.

The MCP host starts xcpclient, it is not started by hand. For Claude Code, in the directory of the project:

```bash
claude mcp add xcp -- xcpclient --mcp --dest-addr 192.168.0.206 --udp
```

Tools:

| Tool | |
|---|---|
| `xcp_status` | State of the connection, target, EPK, A2L, running measurement |
| `xcp_connect`, `xcp_disconnect` | Connect to a target and load its A2L description |
| `xcp_list_measurements`, `xcp_list_parameters` | Find signals and parameters by regular expression |
| `xcp_read` | Current values of parameters and signals |
| `xcp_write` | Set a calibration parameter, not available with `--mcp-read-only` |
| `xcp_sample` | Observe signals for some seconds: count, rate, min, max, mean, last value |
| `xcp_measure_start`, `xcp_measure_stop` | Record signals into a file (MDF, MCAP, CSV, Perfetto) in the background |
| `xcp_load_a2l` | Load or replace the A2L description of the connected target: from an A2L file, created from an ELF file, or uploaded |
| `xcp_create_a2l` | Create an A2L file from an ELF file, offline or with the events and calibration segments of the connected target |
| `xcp_save_parameters` | Save all calibration segments of the target into a `.hex` or `.bin` file |
| `xcp_load_parameters` | Load a `.hex` file into the target, not available with `--mcp-read-only` |

A recording without a given file name is written to the working directory as `<target>_<date>_<time>.mf4`, a parameter file as `<target>_<date>_<time>.hex`. Measurement and parameter files are never overwritten, an A2L file only with `overwrite`. The warnings xcpclient logs while a tool runs (variables of an ELF file which can not be described, an A2L file which differs from the target) are part of the tool result.

The target options (`--dest-addr`, `--port`, `--udp`/`--tcp`, `--a2l`, `--elf`, `--default-event`) are the defaults of `xcp_connect`, the default protocol is UDP. The uploaded A2L file and `XCP_104.aml` are written into a directory of their own (`--mcp-dir`, default `~/Library/Caches/xcpclient` on macOS and `~/.cache/xcpclient` on Linux), so the server can run in the working directory of the application without touching its files. `xcp_status` shows the path of the A2L file. File names in tool arguments (`a2l`, `elf`) are relative to the working directory the host starts xcpclient in. The log output is on stderr.

The scope of xcpclient is the same in this mode, see [Scope](#scope).

The MCP mode is not in the default features, xcpclient with the MCP mode is built with `cargo install --path . --locked --features mcp`. Without it, the `--mcp` options do not exist.


## Library

xcpclient is also a Rust library for own XCP clients for XCPlite targets: test programs, calibration scripts or converters of measurement data. A `Session` connects to a target, gets the A2L file (uploaded from the target, loaded from a file or created from an ELF file), reads and writes calibration parameters and measures signals, into MDF, MCAP, CSV or Perfetto files or into an own writer.

The library and the command line tool have one version. Until xcpclient is published on crates.io, the library API may change with any version; after that, a breaking change of the library or of the command line raises the major version.

A program may use the library from the XCPlite repository. The methods of a `Session` are `async`, the program needs a tokio runtime:

```toml
[dependencies]
xcpclient = { path = "<XCPlite>/tools/xcpclient", default-features = false }
tokio = { version = "1", features = ["full"] }
```

The cargo feature `cli` (on by default) builds the command line tool with clap, figment and env_logger, `mcp` (off by default) adds its MCP server mode. The MCP server is part of the command line tool, not of the library. A program which uses the library needs neither: `default-features = false`.

[docs/API.md](docs/API.md) is a compact overview of the library API. The API documentation is built with `cargo doc --no-deps --open` in `tools/xcpclient`, its first page shows a short program.

### Example programs

| Example | Shows | Target |
|---|---|---|
| [hello_xcp_client](examples/hello_xcp_client.rs) | Connect, upload the A2L file, read and write a parameter, measure a signal | `hello_xcp`, `hello_xcp_cpp`, `c_demo`, `cpp_demo` |
| [custom_writer](examples/custom_writer.rs) | An own measurement data writer which gets every sample, here to compute a cycle time | the same |
| [a2l_from_elf](examples/a2l_from_elf.rs) | Create an A2L file from an ELF file and list its events, calibration segments, signals and parameters | none |
| [elf_upload](examples/elf_upload.rs) | Upload the ELF file from the target, create the A2L file from it, then read a parameter and measure a signal | `no_a2l_demo` in the configuration `no_a2l`, on Linux |
| [perfetto_trace](examples/perfetto_trace.rs) | Measure the spans of all contexts into a trace file and open it in the Perfetto UI in the default browser | `thread_context_demo` |

```bash
cd tools/xcpclient
# Target on 127.0.0.1:5555 with UDP
cargo run --example hello_xcp_client
# No target
cargo run --example a2l_from_elf fixtures/c_captures.elf
# Target on another machine
cargo run --example elf_upload 192.168.0.206
```

The comment at the top of each example describes its arguments and the target it fits.


## Notes

- The CSV file has the columns `time_ns,daq,name,value,unit`, the values are physical values or enum labels.
- At least one sample of any event is needed every 2.147 s (with 1 ns ticks), otherwise the 64 bit
  timestamp is ambiguous.
- Maybe add a `--raw` switch in xcpclient for unconverted values in console and CSV.




## Measurement limits

The console output shows each sample with the name of its event:

```
EVENT: SigGen1.clip (id=2, daq=2), lost=0, t=3855188843115083ns (+3473us)
 SigGen1.input = -17.514199949800968 Volt
 SigGen1.clipped = -17.514199949800968 Volt
```

Signals of an event which are adjacent in memory (same address extension, no gap between them) are merged and measured with one ODT entry, for example the members of a struct or the elements of an array. This saves DAQ memory and copy operations in the XCP server. Gaps are not bridged, a struct with members which are not measured needs an ODT entry for each run of measured members.

xcpclient uses one DAQ list with one ODT (one DAQ packet) for up to 123 ODT entries of an event. An event with more ODT entries, or with more signal bytes than fit into one DAQ packet, gets as many DAQ lists as needed. The XCP server samples all DAQ lists of an event with the same timestamp. In the console output and in the CSV file such an event appears once per DAQ list, with the same event name and timestamp and a different `daq` number.

A large signal (an array larger than one ODT entry) is measured with a dedicated DAQ list, it is not merged or mixed with other signals. It is split into consecutive ODT entries, in as many ODTs as needed. The packets of the first ODT have the timestamp, the others not. xcpclient reassembles the packets of a sample, the outputs get the complete signal with the timestamp of the first ODT. A sample with a lost ODT (a gap of the transport layer counter, or an ODT out of sequence) is dropped as a whole, the measurement summary shows the number of DAQ packets and of dropped samples.

The ODT entries are written with `WRITE_DAQ_MULTIPLE`, up to (`MAX_CTO` - 2) / 8 = 30 ODT entries per command with the 248 byte `MAX_CTO` of XCPlite. If the XCP server answers `ERR_CMD_UNKNOWN`, xcpclient uses `WRITE_DAQ` for the rest of the session.

A signal can not be split over several DAQ lists. xcpclient reports a signal which is too large as an error and does not start the measurement. The limits are properties of the XCP server:

- The maximum size of an ODT entry (`MAX_ODT_ENTRY_SIZE_DAQ` from `GET_DAQ_RESOLUTION_INFO`). In XCPlite this is `XCP_MAX_ODT_ENTRY_SIZE` (248 bytes), the protocol limit is 255 bytes. It is the limit for merged signals and for the parts of a large signal.
- The payload of a DAQ packet, `MAX_DTO` without the 4 byte header and the 4 byte timestamp (the timestamp only in the first ODT of a DAQ list). In XCPlite this is `XCPTL_MAX_DTO_SIZE - 8`, 1016 bytes by default and 240 bytes with `OPTION_QUEUE_64_FIX_SIZE`. `XCPTL_MAX_DTO_SIZE` can be increased up to `XCPTL_MAX_SEGMENT_SIZE - 8`, jumbo frames with a larger `OPTION_MTU`.
- 251 ODTs per DAQ list: the ODT number is the PID of the DAQ packet, 0xFC..0xFF are reserved. A large signal can have 1016 + 250 * 1020 = 256016 bytes with the default `XCPTL_MAX_DTO_SIZE` of 1024, about 2 MB with 7960 (`OPTION_MTU` 8000).
- The DAQ memory of the XCP server (`OPTION_DAQ_MEM_SIZE` in XCPlite, 12 KiB by default): 12 bytes per DAQ list, 8 per ODT and 6 per ODT entry, a large signal needs about 6 bytes per 248 bytes. A setup which does not fit is rejected by the server with a memory overflow error.

Structs are not affected, they are measured as their basic type members (`points_._0.x`, `parameters.counter_max`). An array of structs is unrolled into one variable per element and member (`points_._3.x`) up to `--max-struct-array` elements (default 16, 0 = no limit). A larger array of structs stays one variable of the struct type, which is not listed and can not be measured or calibrated, xcpclient warns about it when the A2L file is loaded.

Measurable are MEASUREMENTs and CHARACTERISTICs with an event (`IF_DATA XCP DAQ_EVENT` with a fixed event or a default event list, as xcplib writes measurement arrays). A characteristic without event, for example a calibration parameter, can not be measured, also not with `--default-event`. `--list-mea` marks characteristics and arrays (`[x x y]`).

An array (`MATRIX_DIM`) is measured as one signal with all its elements, so it has to fit into one DAQ list (see above), larger arrays are skipped with a warning. The elements are in memory order, x varies fastest (a C array `[y][x]` has `MATRIX_DIM x y`):

- Console: the first 16 elements, `curve = [0 1 2 ...]`
- CSV: arrays are skipped
- MDF: one channel of the element type with a CA block (fixed size array), the dimensions are row oriented (last varies fastest), so `MATRIX_DIM x y` is `[y, x]` in the MDF file
- MCAP: a fixed size ros1 array of the elements, `float32[32] matrix_f32`, the dimensions are in the channel metadata (`matrix_f32.dim` = `8x4`)
- Perfetto: arrays are skipped

A `BLOB` with a measurement `<name>.length` is a variable length object (VLSD, experimental, XCPlite V2.5, see [docs/VLSD.md](../../docs/VLSD.md)). It is measured with a VLSD DAQ list, which transfers only the actual length per event. `--list-mea` marks it with `VLSD`, the console shows the length and the first 16 bytes in hex, MCAP writes CDR messages with the OMG IDL schema (see above). The other outputs (MDF, CSV, Perfetto) do not support VLSD objects yet, a measurement of VLSD objects with one of them is an error. The MCP tools `xcp_read` and `xcp_sample` leave VLSD objects out. A `BLOB` without length measurement, or with an XCP server older than V2.5, is measured with its maximum size.

### Lost packets and UDP receive buffer

The XCP server numbers its messages with a 16 bit transport layer counter. xcpclient detects lost DAQ packets from the gaps of this counter and reports them every second and at the end of the measurement. A packet is lost when the transmit queue of the XCP server overflows (XCPlite counts these packets in the counter, it prints `Transmit queue overflow`) or when the UDP receive buffer of xcpclient is full and the system drops a whole datagram (up to about 75 packets with MTU 1500, about 400 with MTU 8000). A gap of 65536 or more packets can not be detected.

xcpclient requests an 8 MB UDP receive buffer and logs the size it got. The system default is too small for high data rates (Linux 208 KB, macOS 768 KB). On Linux the size is limited by `net.core.rmem_max` (default 208 KB, xcpclient then gets 416 KB, Linux reports twice the set size) and xcpclient warns. To allow 8 MB:

```bash
sudo sysctl -w net.core.rmem_max=8388608
```

Add `net.core.rmem_max=8388608` to `/etc/sysctl.conf` to keep it after a reboot.



### DAQ memory

The number of signals which can be measured at the same time is limited by the DAQ memory of the XCP server. XCPlite needs 6 bytes per ODT entry and 20 bytes per DAQ list of `OPTION_DAQ_MEM_SIZE` (default 12288 bytes, about 2000 signals when no signals can be merged). The server rejects a larger measurement with a memory overflow error. xcpclient uses at most 1024 DAQ lists.
