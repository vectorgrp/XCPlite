#pragma once
#define __XCPLIB_CFG_H__

/*----------------------------------------------------------------------------
| File:
|   xcplib_cfg.h
|
| Description:
|   General configuration and build options for XCPlite / libxcplite
|
 ----------------------------------------------------------------------------*/

/*
  More specific XCP configuration is in xcp_cfg.h (Protocol Layer) and xcptl_cfg.h (Transport Layer))
  The values for XCP_xxx and XCPTL_xxx define constants (in xcp_cfg.h and xcptl_cfg.h) may depend on options
*/

// XCPlite version, currently V2.4.x
// Keep in sync with project(xcplite VERSION ...) in CMakeLists.txt, which is what
// find_package(xcplite) reports to a consuming project.
#define OPTION_VERSION_MAJOR 2
#define OPTION_VERSION_MINOR 5
#define OPTION_VERSION_PATCH 0

// CANape version compatibility
// Disable workarounds for CANape versions < 24SP2
// (Disable COPY_CAL_PAGE bug workaround and enable .this references to shared calibration axis)
#define OPTION_CANAPE_24

// Legacy trap
// @@@@ TODO: Remove this
#if defined(XCPLIB_FOR_RUST) // Set by the Rust build script
#error "XCPLIB_FOR_RUST is deprecated, use configuration override instead"
#endif

//-------------------------------------------------------------------------------
//-------------------------------------------------------------------------------
// Default settings
// For 64 bit targets with on-target A2L generation and file system support

//-------------------------------------------------------------------------------
// Logging

// Enable debug prints
#define OPTION_ENABLE_DBG_PRINTS
// Enable debug print errors and warnings go to stderr
#define OPTION_ENABLE_DBG_STDERR
// Default log level: 1 - Error, 2 - Warn, 3 - Info, 4 - Trace (used to print all XCP commands), 5 - Debug, 6 - Very verbose
#define OPTION_DEFAULT_DBG_LEVEL 3
// Optimize code size, higher levels than OPTION_MAX_DBG_LEVEL are optimized out
#define OPTION_MAX_DBG_LEVEL 4
// Optimize code size, fixed log level, not changeable at runtime
// #define OPTION_FIXED_DBG_LEVEL 4

//-------------------------------------------------------------------------------
// Clock

// Epoch options (only one must be defined)
#define OPTION_CLOCK_EPOCH_ARB // Arbitrary epoch -> uses CLOCK_MONOTONIC_RAW on Linux, CLOCK_MONOTONIC on QNX
// #define OPTION_CLOCK_EPOCH_PTP // Precision Time Protocol epoch (since 1.1.1970) -> uses CLOCK_REALTIME, which may be disciplined by NTP, PTP, ...

// Resolution 1ns or 1us, granularity depends on platform (only one must be defined)
#define OPTION_CLOCK_TICKS_1NS
// #define OPTION_CLOCK_TICKS_1US

//-------------------------------------------------------------------------------
// Enable atomic emulation for Windows
// Used for testing on Windows
#if defined(_WIN32) || defined(_WIN64)
#define OPTION_ATOMIC_EMULATION
#endif

//-------------------------------------------------------------------------------
// XCP server options

#define OPTION_ENABLE_TCP
#define OPTION_ENABLE_UDP
#define OPTION_MTU 1500
// #define OPTION_MTU 8000     // IP MTU; jumbo frames support depends on path MTU in your network
#define OPTION_SERVER_FORCEFULL_TERMINATION // Don't wait for the rx and tx thread to finish, just terminate them

// Use a CRC-16/CCITT lookup table for a small performance optimization in checksum calculation (kept for compatibility)
// #define OPTION_CRC16_CCITT_TABLE

//-------------------------------------------------------------------------------
// Calibration segments management

// Enable calibration segments management and API for thread-safe calibration
#define OPTION_CAL_SEGMENTS
#ifdef OPTION_CAL_SEGMENTS

// Maximum number of calibration segments
#define OPTION_CAL_SEGMENT_COUNT 8

// Total memory pool size for all calibration segments (header + 4 pages each)
// Must be large enough for all XcpCreateCalSeg() calls combined
#define OPTION_CAL_MEM_SIZE (1024 * 5) // 5 KB default

// RCU algorithm for calibration segment updates, see docs/CAL_RCU.md
// Defined: Publishing does not depend on reader progress
//  - Changes are visible with the next lock
//  - The lock is lock-free (but not wait-free, retries when a publish happens concurrently)
//  - Slightly more complex cache synchronisation
//  - Not recommended for micro controller (FreeRTOS) use cases due to potential performance issues
//  - Recommended for slow reader, configuration parameter use-cases, not typical calibration use-cases
// Undefined (default): Publishing depends on the lock count returning to zero
//  - Changes are visible with the first or second first level lock
//  - The lock is wait-free
// The reader API is identical, except XcpUnlockCalSeg() needs the page pointer returned by XcpLockCalSeg()
// The C++ API is not affected, the C examples have not been adapted for the API change, the tests are adapted
// #define OPTION_CAL_RCU_REFCOUNT

// Single page mode
// #define OPTION_CAL_SEGMENTS_SINGLE_PAGE

// Enable persistence, a binary (.BIN) file is used to store events and calibration segments
// This allows to safely build the A2L file only once per build, even if the creation order of events and segments changes
#define OPTION_ENABLE_PERSISTENCE

// Enable EPK calibration segment to check HEX/BIN file compatibility
// If the EPK is included in the HEX/BIN file, the version of the data structure can be checked using the EPK address specified in the A2L file
#define OPTION_CAL_SEGMENT_EPK

// Enable absolute addressing for calibration segments and calibration blocks
// Default is segment relative addressing, uses address extension 0 for segment relative and 1 for absolute and encodes the segment number in the address high word
// As this is not compatible to most well known tools to update, modify and create A2L files, this option switches to absolute addressing on address extension 0
// Requirement is, that the address of all default/reference pages must be stable and in address range of 0x0000_0000 to 0xFFFF_FFFF
// #define OPTION_CAL_SEGMENTS_ABS

// Start on reference/default page instead of on working page
// #define OPTION_CAL_SEGMENTS_START_ON_REFERENCE_PAGE

// Automatically persist the working page on XCP disconnect
// #define OPTION_CAL_PERSIST_ON_DISCONNECT

#endif // OPTION_CAL_SEGMENTS

//-------------------------------------------------------------------------------
// DAQ settings

// Enable DAQ event management
// Mandatory for some of the standard examples in XCPlite, rust xcp-lite has its own DAQ event management
// Enables dynamic event creation
// Enables tXcpEvent, XcpCreateIndexedEvent, XcpCreateEvent, XcpGetEventCount, XcpFindEvent, XcpGetEventName, XcpGetEventContext, XcpGetEvent
#define OPTION_DAQ_EVENT_LIST

// Maximum number of DAQ events (integer value, must be even)
// If OPTION_DAQ_EVENT_LIST is off, event number is still bound and used for lookup optimization
#define OPTION_DAQ_EVENT_COUNT (32)

// Enable DAQ contexts and spans
// A context is a named identity ("who is executing"), for example a class instance or a worker thread.
// An event may belong to a context, it is then named <context name>.<event name>.
// Enables XcpCreateContext, XcpCreateContextEvent, XcpRegisterSpanName and the C++ API in xcplib_context.hpp (xcp::Context, xcp::Scope, DaqSpan, DaqEventCtxVar)
// (Needs OPTION_DAQ_EVENT_LIST and on-target A2L generation, enabled in the default and the shm configuration only)
#define OPTION_DAQ_CONTEXT_LIST

#ifdef OPTION_DAQ_CONTEXT_LIST

// Maximum number of contexts
// Needs 16 bytes of memory per context
#define OPTION_DAQ_CONTEXT_COUNT (8)

// Register the span names at link time in the linker section xcp_spans, instead of at runtime in a span name list
// DaqSpan emits a constant descriptor with the span name, the span id is the position of the descriptor in the section + 1
// - The span ids depend on the link order only, they are the same in every run of a binary (required for A2L_MODE_WRITE_ONCE)
// - The conversion conv.spans is complete, also for spans which have not been executed yet
// - No registration at runtime, no memory, the number of span names is not limited (OPTION_DAQ_SPAN_COUNT is not used)
// - A span name used at several code locations may get several span ids
// - With GCC, DaqSpan must not be used in inline functions, templates and member functions defined in the class body ("section type conflict")
// Requires ELF or Mach-O sections, not available on Windows and in SHM mode, the option is ignored when it is not available
// See docs/NAMELIST.md chapter 13
// (Needs OPTION_DAQ_CONTEXT_LIST)
#define OPTION_DAQ_SPAN_SECTION_REGISTRATION

// Maximum number of different span names, including the reserved span id 0 for "no span"
// Needs about 45 bytes of memory per span name
// (Not used with OPTION_DAQ_SPAN_SECTION_REGISTRATION)
#define OPTION_DAQ_SPAN_COUNT (32)

// Record the thread with each span begin and end
// Adds the measurement <context name>.thread to the spans event of a context, a small index (1..255) of the thread which began or ended the span
// A context may be attached to several threads at the same time, the thread index is needed to tell their spans apart,
// for example to export the spans to a trace viewer (xcpclient --perfetto)
// The size of the span record does not change, the span nesting level is reduced from 16 to 8 bit
// (Needs OPTION_DAQ_CONTEXT_LIST)
// #define OPTION_DAQ_SPAN_THREAD

// Memory bytes used for XCP DAQ tables
// 6 bytes per measurement signal (ODT entry), 8 bytes per ODT and 12 bytes per DAQ list needed
// 16 KiB are sufficient for about 2600 signals with a DAQ list for each 123 signals, more when the tool merges adjacent signals
// to one ODT entry, or for an array of about 600 KB (6 bytes for each 248 byte ODT entry and 8 bytes for each ODT)
// Larger arrays need more, e.g. the 1600 x 1200 image of multi_thread_demo about 50 KB
#define OPTION_DAQ_MEM_SIZE (1024 * 16)

#endif // OPTION_DAQ_CONTEXT_LIST

// Create an cyclic default DAQ event with event id=0 for asynchronous data acquisition
// May be used as default_event for xcpclient, since xcpclient V4.x explicitly specified as commandline option
// (Needs OPTION_DAQ_EVENT_LIST)
// #define OPTION_DAQ_ASYNC_EVENT

// Enable VLSD DAQ lists (experimental, non-standard XCP extension, see docs/VLSD.md)
// SET_DAQ_LIST_MODE bit 0x80 switches a DAQ list to variable length mode: its single ODT entry points to a 32 bit length field in front of the object,
// only the actual length is transferred per event
// Enabled in the default configuration only
// #define OPTION_DAQ_VLSD

// Transport layer queue, vectored IO, lockless with variable queue entry size
// This is the default queue for 64 bit platforms
#define OPTION_QUEUE_64_VAR_SIZE // (queue64v.c)

// Transport layer queue, vectored IO, lockless with fixed queue entry size
// For maximum performance, but less efficient memory usage with partially filled queue entries
// Entry size is XCPTL_MAX_DTO_SIZE  + XCPTL_TRANSPORT_LAYER_HEADER_SIZE (4) + 4
// Optimal overall queue size is required to be a multiple of the cache line size (so XCPTL_MAX_DTO_SIZE in xcptl_cfg.h currently set to 248)
// Tune XCPTL_MAX_DTO_SIZE for best compromise between memory efficiency and performance
// Larger DTO size may not payoff, rely on transport layer message accumulation
// #define OPTION_QUEUE_64_FIX_SIZE // (queue64f.c)

// Transport layer queue, with variable queue entry size, 32 bit not lockless with mutex or critical_section synchronization
// Mandatory for Windows and 32 bit platforms
// #define OPTION_QUEUE_32 // (queue32.c for Windows or queue32m.c optimized for FreeRTOS)
#if defined(OPTION_ATOMIC_EMULATION) || defined(PLATFORM_32BIT)
#undef OPTION_QUEUE_64_VAR_SIZE
#undef OPTION_QUEUE_64_FIX_SIZE
#define OPTION_QUEUE_32
#endif

//-------------------------------------------------------------------------------
// Runtime A2L generation and upload

#define OPTION_ENABLE_A2L_GENERATOR // Enable A2L generator
#define OPTION_ENABLE_A2L_UPLOAD    // Enable A2L upload via XCP

// Enable socketGetLocalAddr for A2L file generation
// Used for convenience to get an existing ip address in A2L, when bound to ANY 0.0.0.0
// #define OPTION_ENABLE_GET_LOCAL_ADDR

//-------------------------------------------------------------------------------
// Buildtime A2L generation

// Registration at compile and link time for events (data acquisition, section xcp_evts) and calibration segments (calibration, section xcp_cals).
// On:
// The event id and the segment number are the positions of the descriptors in the sections.
// Stable for a build.
// The offline A2L generator (xcpclient --elf) reads the sections.
// Requires a platform with ELF or Mach-O sections (not MSVC), mandatory if OPTION_DAQ_EVENT_LIST is off (configurations no_a2l and rtos).
// Event and calibration segment numbering independant of event creation order
// Off:
// Events and segments are created at runtime (DaqCreateEvent, CalSegCreate) in creation order.
// The trigger macros look up the event by name once, so events may be created anywhere in the application.
// Event and calibration segment numbering is dependant on event creation order (on each application start or once on initial creation order if persistence is enabled)

// #define OPTION_SECTION_REGISTRATION // Default is Off

// With section registration off, the macros for event and calibration segment creation still work, but events and segments are created at runtime at the call site, not at compile
// and link time and in XcpInit This may lead to unstable event and calibration segment numbering across application runs, when OPTION_ENABLE_PERSISTENCE is not enabled. The C
// macros still create static marker variables to help offline A2L generators DaqCreateEvent and its variants:
//   static const tXcpEventDescriptor evt__##event_name = <event_descriptor>; // at the call site of DaqCreateEvent
// DaqTriggerEvent and its variants:
//   static tXcpEventId trg__AAS__##event_name = <event_id>; // at the call site of DaqTriggerEvent
// C and C++ CalSegCreate, CalSegDecl, C++ CalSegDeclRef:
//   static const tXcpCalSegDescriptor cal__##calseg_name = <calseg_descriptor>;

// #define OPTION_ENABLE_ELF_UPLOAD // User defined command: xcpclient can upload ELF via XCP

//-------------------------------------------------------------------------------
// Tests

#if !defined(NDEBUG)

// #define TEST_CLOCK_GET_STATISTIC // Count number of calls to clockGet, print results with clockGetPrintStatistic()
// #define TEST_ACQUIRE_SPIN_COUNT // Get max spin count of the queue acquire operations
// #define TEST_ACQUIRE_LOCK_TIMING // Create a queue acquire time histogram, prints results on queue deinit, significant performance impact, for testing only !!!!!!!!!!
// #define TEST_ENABLE_TL_METRICS  // Enable debug metrics for XCP transport layer packets
// #define TEST_ENABLE_CAL_METRICS // Enable debug metrics for XCP calibration
// #define TEST_ENABLE_BUFFERCOUNT_HISTOGRAM // Enable histogram of the used buffer counts in the transport layer vectored io
// #define TEST_MUTABLE_ACCESS_OWNERSHIP // Enable tracking of mutable access thread ownership to detect overseen potential memory safety problems
// #define TEST_ENABLE_DBG_CHECKS // Enable timing checks in the XCP server
// #define TEST_STACK_SIZE // Enable stack size measurement for the transmit and receive thread

#endif // !defined(NDEBUG)

//-------------------------------------------------------------------------------
// Overrides

// Optional application-specific override — patches any of the above defaults.
// The header is selected at build time and must be seen identically by the library and the application:
//   cmake: -DXCPLITE_CFG_OVERRIDE=/path/to/xcplib_app_cfg.h  (or set(XCPLITE_CFG_OVERRIDE ...) before
//          add_subdirectory/FetchContent_MakeAvailable), which defines XCPLIB_CFG_OVERRIDE as a PUBLIC
//          usage requirement of the xcplite target and adds the header's directory to the include path.
// See xcplib_rtos_cfg.h and xcplib_no_a2l_cfg.h (shipped configurations) and
// examples/fetchcontent_example/config/xcplib_app_cfg.h for example override files.
#ifdef XCPLIB_CFG_OVERRIDE
#include XCPLIB_CFG_OVERRIDE
#endif

//-------------------------------------------------------------------------------
// Configuration checks

#if defined(OPTION_SECTION_REGISTRATION) && (defined(_MSC_VER) || defined(OPTION_SHM_MODE))
#error "OPTION_SECTION_REGISTRATION (link time registration of events and calibration segments) is not supported"
#endif

// Link time registration of span names needs contexts and ELF or Mach-O sections, each process would have its own span ids in SHM mode
// Where it is not available, the span names are registered at runtime
#if defined(OPTION_DAQ_SPAN_SECTION_REGISTRATION) && (!defined(OPTION_DAQ_CONTEXT_LIST) || defined(OPTION_SHM_MODE) || !(defined(__ELF__) || defined(__APPLE__)))
#undef OPTION_DAQ_SPAN_SECTION_REGISTRATION
#endif
