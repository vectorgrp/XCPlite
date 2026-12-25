# Components: libraries, binaries and crates of XCPlite

What the XCPlite repository contains, how the parts depend on each other and who talks to whom at runtime.

## 1. Build dependencies

```mermaid
flowchart LR
  subgraph C["C/C++ (CMake)"]
    direction TB
    libx["libxcplite<br/>C/C++ library, CMake package xcplite::xcplite"]
    ctools["C/C++ tools<br/>shmtool, xcpdaemon, ptptool"]
    cex["C/C++ examples and tests"]
  end

  subgraph R["Rust (Cargo workspace tools/)"]
    direction TB
    xcpclient["xcpclient 4.5.0<br/>lib + bin"]
    bintool["bintool 0.2.0<br/>bin"]
  end

  reg["xcp_registry 0.2<br/>(crates.io)"]

  ctools --> libx
  cex --> libx
  xcpclient -- "a2l_reader" --> reg
```

The C/C++ library and the Rust tools share no code: the Rust tools speak XCP to an application built with `libxcplite`, read its ELF file or its `.bin` persistence file.

## 2. Who talks to whom at runtime

```mermaid
flowchart LR
  subgraph target["Target (Linux, QNX, macOS, Windows, FreeRTOS)"]
    capp["C/C++ application<br/>+ libxcplite"]
    shmapps["several applications (SHM)<br/>+ xcpdaemon"]
  end

  canape["CANape / CANoe"]
  client["xcpclient<br/>CLI or MCP server"]

  canape -- "XCP on Ethernet + A2L" --> target
  client -- "XCP on Ethernet" --> target

  elf["ELF / DWARF"] --> client
  client --> outfiles["A2L, MDF, MCAP, CSV, Perfetto"]
  bintool["bintool"] --> binfile[".bin persistence, Intel-Hex"]
```

## 3. What each component does

### 3.1 C/C++

| Component | Kind | Functionality |
|---|---|---|
| `libxcplite` | C/C++ library (CMake target `xcplite`, package `xcplite::xcplite`) | XCP protocol layer, XCP on Ethernet server (UDP/TCP), raw Ethernet transport, lock-free transmit queues, calibration segments (RCU), DAQ events and triggers, contexts and spans, runtime A2L generation, `.bin` persistence, shared-memory multi-application mode, platform abstraction (Linux, QNX, macOS, Windows, FreeRTOS). Public API `inc/xcplib.h`, `inc/a2l.h`, C++ `inc/xcplib.hpp`, `inc/a2l.hpp`. Six build configurations (`default`, `no_a2l`, `ptp`, `shm`, `rtos`, `raw`), see [BUILDING.md](BUILDING.md). |
| `shmtool` | C++ binary (`shm` configuration) | Inspect, validate and clean the shared memory regions `/xcpdata` and `/xcpqueue`. |
| `xcpdaemon` | C binary (`shm` configuration) | XCP server for several SHM-instrumented applications: master A2L file, `.bin` persistence, own monitoring objects; systemd service files. |
| `ptptool` | C++ binary (`ptp` configuration, Linux) | PTP observer or PTP master with XCP instrumentation, for testing PTP synchronization. |
| examples | C/C++ binaries (`examples/`) | `hello_xcp(_cpp)`, `c_demo`, `cpp_demo`, `struct_demo`, `multi_thread_demo`, `thread_context_demo`, `point_cloud_demo`, `no_a2l_demo(_cpp)`, `ptp4l_demo`, `bpf_demo`, `udp_raw_demo`, `freertos_demo` (host emulation, ESP32, STM32); standalone projects `external_example`, `fetchcontent_example`, `cmp_demo`, `silkit_demo`. See [examples/README.md](../examples/README.md). |
| tests | C/C++ binaries (`test/`) | Unit and integration tests, run by CTest, see [test/README.md](../test/README.md). |

### 3.2 Rust tools (`tools/`, one Cargo workspace: one `Cargo.lock`, binaries in `tools/target/`)

| Crate | Kind | Functionality | Depends on |
|---|---|---|---|
| `xcpclient` 4.5.0 | lib + bin `xcpclient` | Library: XCP on Ethernet client (`xcp_client`: protocol, transport, DAQ, calibration, A2L upload), `Session` (connect, read and write parameters, measure), ELF/DWARF reader (offline A2L generation from the `xcp_evts`/`xcp_cals` markers, see [OFFLINE_A2L.md](OFFLINE_A2L.md)), `.bin` reader, A2L fix-up of event ids and segment numbers, measurement writers (`DaqWriter` trait; MDF, MCAP, CSV, Perfetto, console, value store). Binary: the command line tool (feature `cli`, default); feature `mcp` adds an MCP server mode for AI assistants, see [MCP.md](MCP.md). Prepared for crates.io (`cargo publish --dry-run` passes), not published yet. | `xcp_registry` 0.2 (crates.io, `a2l_reader`), tokio, gimli, object, mcap |
| `bintool` 0.2.0 | bin `bintool` | `.bin` persistence files: dump, BIN → Intel-Hex, Intel-Hex → BIN. | clap, ihex, thiserror |

The C/C++ library and tools are MIT licensed, the Rust tools MIT OR Apache-2.0. `build.sh` builds them with the targets `xcpclient`, `bintool` or `rust_tools`; see [BUILDING.md](BUILDING.md).
