# XCPlite Documentation

This directory contains detailed documentation for XCPlite.

## Documentation Index

### Getting Started
- **[XCP Introduction](XCP_INTRODUCTION.md)** - Detailed introduction to the XCP protocol
- **[Time, Order and Causality](TIME_AND_CAUSALITY.md)** - XCP and OpenTelemetry compared: time series and traces, clocks, concurrency, common misconceptions
- **[Examples](../examples/README.md)** - Example applications and tutorials

### API Reference
- **[API Overview](API_OVERVIEW.md)** - Index of the public C and C++ API with configuration options and examples, the API is documented in the headers in `inc/`
- **[xcplib_cfg.md](xcplib_cfg.md)** - Configuration options

### Advanced Topics
- **[Technical Details](TECHNICAL.md)** - Instrumentation costs, on-target A2L generation, instrumentation markers, addressing modes, EPK
- **[Offline A2L Generation](OFFLINE_A2L.md)** - A2L generation from the ELF file with xcpclient: workflow, naming rules, supported types
- **[Building](BUILDING.md)** - Detailed build instructions and troubleshooting
- **[SHM](SHM.md)** - Shared memory transport layer details and usage
- **[RCU](CAL_RCU.md)** - Read-Copy-Update (RCU) mechanism details and usage
- **[Persistence](PERSISTENCE.md)** - The binary persistence file: stable event and segment numbering, frozen calibration data, options and limitations
- **[VLSD DAQ lists](VLSD.md)** - Non-standard extension (experimental, work in progress): measurement of variable length objects with their actual length per event
- **[Components](COMPONENTS.md)** - Libraries, binaries and Rust crates of this repository as diagrams: build dependencies, runtime connections, what each one does
- **[Transmit Queue](QUEUE.md)** - The two lock-free 64 bit transmit queues compared: classification aspects, which one to use when, influence of the configuration parameters



