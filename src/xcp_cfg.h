#pragma once
#define __XCP_CFG_H__

/*----------------------------------------------------------------------------
| File:
|   xcp_cfg.h
|
| Description:
|   Parameter configuration for XCP protocol layer parameters
|
| Code released into public domain, no attribution required
 ----------------------------------------------------------------------------*/

#include "platform.h"   // for CLOCK_TICKS_PER_xx
#include "xcplib_cfg.h" // for OPTION_xxx

/*----------------------------------------------------------------------------*/
/* Version */

// Driver version (GET_COMM_MODE_INFO, BYTE)
#define XCP_DRIVER_VERSION (((OPTION_VERSION_MAJOR << 4) & 0xF0) | (OPTION_VERSION_MINOR & 0x0F))

// Enable Ethernet specific protocol layer commands
#define XCP_ENABLE_PROTOCOL_LAYER_ETH

// Protocol layer version
// #define XCP_PROTOCOL_LAYER_VERSION 0x0101
// #define XCP_PROTOCOL_LAYER_VERSION 0x0103  // GET_DAQ_CLOCK_MULTICAST, GET_TIME_CORRELATION_PROPERTIES
#define XCP_PROTOCOL_LAYER_VERSION 0x0104 // PACKED_MODE, CC_START_STOP_SYNCH prepare

// Maximum length of EPK string (excluding null terminator), must be odd
#define XCP_EPK_MAX_LENGTH 31

// Maximum length of the project name (excluding null terminator), must be odd
#define XCP_PROJECT_NAME_MAX_LENGTH 31

// Maximum length of A2L filename with extension (excluding null terminator)
#define XCP_A2L_FILENAME_MAX_LENGTH 255

/*----------------------------------------------------------------------------*/
/* DAQ event management */

// Maximum length of event name without the trailing 0
#define XCP_MAX_EVENT_NAME 15

// Maximum length of a context name without the trailing 0
// An event which belongs to a context is named <context name>.<event name>
#define XCP_MAX_CONTEXT_NAME 15

// Enable event list (Always enable for XCPlite, disabled for Rust xcp-lite)
#ifdef OPTION_DAQ_EVENT_LIST

#define XCP_ENABLE_DAQ_EVENT_LIST

#if defined(OPTION_DAQ_EVENT_COUNT) && (OPTION_DAQ_EVENT_COUNT > 0)
#define XCP_MAX_EVENT_COUNT OPTION_DAQ_EVENT_COUNT
#else
#error "Please define OPTION_DAQ_EVENT_COUNT"
#endif
#if OPTION_DAQ_EVENT_COUNT > 1000
#error "OPTION_DAQ_EVENT_COUNT is large, would need >20KB memory"
#endif

// Enable XCP_GET_EVENT_INFO, if this is enabled, event information can be queried by the XCP client tool
#define XCP_ENABLE_DAQ_EVENT_INFO

#else // XCP_ENABLE_DAQ_EVENT_LIST

#if defined(OPTION_DAQ_EVENT_COUNT) && (OPTION_DAQ_EVENT_COUNT > 0)

// If XCP_MAX_EVENT_COUNT is defined and DAQ event management is not used, DAQ list to event association lookup will be optimized
// Set the maximum number of DAQ events (the highest DAQ event number used), XCP_MAX_EVENT_COUNT must be even
// Requires XCP_MAX_EVENT_COUNT * 2 bytes of memory
#define XCP_MAX_EVENT_COUNT OPTION_DAQ_EVENT_COUNT

// Enable XCP_GET_EVENT_INFO, if this is enabled, event information can be queried by the XCP client tool
#define XCP_ENABLE_DAQ_EVENT_INFO

#else
#error "Please define OPTION_DAQ_EVENT_COUNT, remove this error if you want arbitrary event numbers without a maximum count"
#endif

#endif // !defined(OPTION_DAQ_EVENT_LIST)

// Enable the context list and the span name list (contexts and spans, see ctx.h and xcplib_context.hpp)
#ifdef OPTION_DAQ_CONTEXT_LIST

#ifndef OPTION_DAQ_EVENT_LIST
#error "OPTION_DAQ_CONTEXT_LIST requires OPTION_DAQ_EVENT_LIST"
#endif

#define XCP_ENABLE_DAQ_CONTEXT_LIST

#if defined(OPTION_DAQ_CONTEXT_COUNT) && (OPTION_DAQ_CONTEXT_COUNT > 0)
#define XCP_MAX_CONTEXT_COUNT OPTION_DAQ_CONTEXT_COUNT
#else
#error "Please define OPTION_DAQ_CONTEXT_COUNT"
#endif

// With OPTION_DAQ_SPAN_SECTION_REGISTRATION, the span names are in the linker section xcp_spans, there is no span name list
#ifndef OPTION_DAQ_SPAN_SECTION_REGISTRATION
#if defined(OPTION_DAQ_SPAN_COUNT) && (OPTION_DAQ_SPAN_COUNT > 1)
#define XCP_MAX_SPAN_COUNT OPTION_DAQ_SPAN_COUNT
#else
#error "Please define OPTION_DAQ_SPAN_COUNT"
#endif
#endif

#endif // OPTION_DAQ_CONTEXT_LIST

// Enable VLSD DAQ lists (DAQ_MODE_VLSD, see docs/VLSD.md)
#ifdef OPTION_DAQ_VLSD
#define XCP_ENABLE_DAQ_VLSD
#endif

/*----------------------------------------------------------------------------*/
// Enable calibration segments

#ifdef OPTION_CAL_SEGMENTS
#define XCP_ENABLE_CALSEG_LIST
#if OPTION_CAL_SEGMENT_COUNT > 0
#define XCP_MAX_CALSEG_COUNT OPTION_CAL_SEGMENT_COUNT
#endif
#ifdef OPTION_CAL_MEM_SIZE
#define XCP_CAL_MEM_SIZE OPTION_CAL_MEM_SIZE
#else
#error "Please define OPTION_CAL_MEM_SIZE"
#endif
#endif // OPTION_CAL_SEGMENTS

/*----------------------------------------------------------------------------*/
/*

Address extensions and addressing modes:

XCPlite absolute addressing: XCPLITE__CASDD (default)
0x00        - Calibration segment relative addressing mode (XCP_ADDR_EXT_SEG with u16 offset)
0x01        - Absolute addressing mode (XCP_ADDR_EXT_ABS)
0x02        - Stackframe relative (Event based relative addressing mode with asynchronous access)
0x03.       - Pointer relative (Event based relative addressing mode with asynchronous access)
...
0x0F
0xFD        - File upload memory space (XCP_ADDR_EXT_FILE)
0xFE        - MTA pointer address space (XCP_ADDR_EXT_PTR)
0xFF        - Undefined address extension (XCP_UNDEFINED_ADDR_EXT)

XCPlite relative addressing: XCPLITE__ACSDD (for use case with external A2L generation)
0x00        - Absolute addressing mode (XCP_ADDR_EXT_ABS)
0x01        - Calibration segment relative addressing mode (XCP_ADDR_EXT_SEG)
... same as above

XCPlite multi application absolute addressing: XCP_ADDRESS_MODE_XCPLITE__CXSDD (for SHM mode)
0x00        - Absolute addressing mode (XCP_ADDR_EXT_ABS)
0x01        - Memory access via application callbacks
... same as above
0x80 + app_id - Absolute addressing mode for application with id app_id (XCP_ADDR_EXT_ABS + app_id)

*/

// Addressing schemes
#ifdef OPTION_SHM_MODE // define addressing scheme for SHM mode
// Multi application absolute addressing mode
// Enable segment relative, application callback and absolute addressing mode
// The address extension for absolute addressing depends on the application id 0x80+app_id
#define XCP_ADDRESS_MODE_XCPLITE__CXSDD
#define XCP_ADDRESS_MODE "XCPLITE__CXSDD" // used as A2L PROJECT_NO to indicate the addressing mode to A2L creators or updaters
#define XCP_ENABLE_ABS_ADDRESSING
#define XCP_ADDR_EXT_ABS 0x80 // + application id (0-MAX_APP_ID-1)
#define XCP_ENABLE_SEG_ADDRESSING
#define XCP_ADDR_EXT_SEG 0x00
#define XCP_ENABLE_APP_ADDRESSING
#define XCP_ADDR_EXT_APP 0x01
#else
#if !defined(XCP_ENABLE_CALSEG_LIST)
// Absolute and application addressing mode without calibration segment management
#define XCP_ADDRESS_MODE_XCPLITE__AXSDD
#define XCP_ADDRESS_MODE "XCPLITE__AXSDD" // used as A2L PROJECT_NO to indicate the addressing mode to A2L creators or updaters
#define XCP_ENABLE_ABS_ADDRESSING
#define XCP_ADDR_EXT_ABS 0x00
#define XCP_ENABLE_APP_ADDRESSING
#define XCP_ADDR_EXT_APP 0x01
#else
#if defined(OPTION_CAL_SEGMENTS_ABS)
// Absolute calibration segment addressing mode
#define XCP_ADDRESS_MODE_XCPLITE__ACSDD
#define XCP_ADDRESS_MODE "XCPLITE__ACSDD" // used as A2L PROJECT_NO to indicate the addressing mode to A2L creators or updaters
#define XCP_ENABLE_ABS_ADDRESSING
#define XCP_ADDR_EXT_ABS 0x00
#define XCP_ENABLE_SEG_ADDRESSING
#define XCP_ADDR_EXT_SEG 0x01
#else
// Relative calibration segment addressing mode (Default)
#define XCP_ADDRESS_MODE_XCPLITE__CASDD
#define XCP_ADDRESS_MODE "XCPLITE__CASDD" // used as A2L PROJECT_NO to indicate the addressing mode to A2L creators or updaters
#define XCP_ENABLE_SEG_ADDRESSING
#define XCP_ADDR_EXT_SEG 0x00
#define XCP_ENABLE_ABS_ADDRESSING
#define XCP_ADDR_EXT_ABS 0x01
#define XCP_ENABLE_APP_ADDRESSING
#define XCP_ADDR_EXT_APP 0x80
#endif
#endif // XCP_ENABLE_CALSEG_LIST
#endif // !OPTION_SHM_MODE

// --- Dynamic addressing mode is always enabled
#define XCP_ENABLE_DYN_ADDRESSING
#define XCP_ADDR_EXT_DYN 0x02     // Address extensions from 0x02 to 0x0F are used for dynamic event based relative addressing with asynchronous access
#define XCP_ADDR_EXT_DYN_COUNT 14 // Size of the base pointer array - 2
#define XCP_ADDR_EXT_DYN_MAX (0x02 + XCP_ADDR_EXT_DYN_COUNT - 1) // Maximum value for dynamic address extensions

// Relative addr format (dyn_base + (((10 Bit event | 22 Bit signed offset))
#define XCP_DYN_ADDR_EVENT_BITS 10
#define XCP_DYN_ADDR_EVENT_MASK 0x3FF
#define XCP_DYN_ADDR_OFFSET_BITS 22
#define XCP_DYN_ADDR_OFFSET_MASK 0x3FFFFF

// --- Relative addressing modes without asynchronous access and uint32_t offset
#ifdef XCP_ENABLE_REL_ADDRESSING

// Use addr_ext XCP_ADDR_EXT_REL to indicate relative addr format (rel_base + (offset as uint32_t))
// Used for stack frame relative addressing
#define XcpAddrIsRel(addr_ext) ((addr_ext) == XCP_ADDR_EXT_REL)
#define XcpAddrEncodeRel(offset) ((uint32_t)(offset & 0xFFFFFFFF))
#define XcpAddrDecodeRelOffset(addr) (uint32_t)(addr)

#endif // XCP_ENABLE_REL_ADDRESSING

// --- Event based relative addressing modes with asynchronous access and uint32_t offset
#ifdef XCP_ENABLE_DYN_ADDRESSING

#define XcpAddrIsDyn(addr_ext) (((addr_ext) >= XCP_ADDR_EXT_DYN && (addr_ext) <= XCP_ADDR_EXT_DYN_MAX))

#define XcpAddrEncodeDyn(offset, event) (uint32_t)(((uint32_t)(event) << XCP_DYN_ADDR_OFFSET_BITS) | (uint32_t)((offset) & XCP_DYN_ADDR_OFFSET_MASK))
#define XcpAddrDecodeDynEvent(addr) (uint16_t)((addr) >> XCP_DYN_ADDR_OFFSET_BITS) // event number as uint16_t
#define XcpAddrDecodeDynOffset(addr) (uint32_t)((addr) & XCP_DYN_ADDR_OFFSET_MASK) // address offset as uint32_t

#if !defined(XCP_MAX_EVENT_COUNT) || XCP_MAX_EVENT_COUNT > (1 << XCP_DYN_ADDR_EVENT_BITS)
#error "XCP_MAX_EVENT_COUNT too large for XCP_DYN_ADDR_EVENT_BITS!"
#endif

#endif // XCP_ENABLE_DYN_ADDRESSING

// --- Asynchronous absolute addressing mode (not thread safe)
#ifdef XCP_ENABLE_ABS_ADDRESSING
// Absolute addr format (xcp_get_base_addr() + (addr as uint32_t))
// Used for global data, address range 4GB from the base address returned by xcp_get_base_addr() or ApplXcpGetBaseAdd   r()
#ifdef OPTION_SHM_MODE // define absolute address encoding for SHM mode
#define XcpAddrIsAbs(addr_ext) ((addr_ext) >= XCP_ADDR_EXT_ABS && (addr_ext) < (XCP_ADDR_EXT_ABS + SHM_MAX_APP_COUNT))
#define XcpAddrEncodeAbs(p) ApplXcpGetAddr(p) // Calculate absolute address encoding from a pointer
#define XcpAddrDecodeAbsOffset(addr) (uint32_t)(addr)
#define XcpAddrExtDecodeAppId(addr_ext) ((addr_ext) - XCP_ADDR_EXT_ABS) // Decode application id from address extension, only used in SHM mode
#else
#define XcpAddrIsAbs(addr_ext) ((addr_ext) == XCP_ADDR_EXT_ABS)
#define XcpAddrEncodeAbs(p) ApplXcpGetAddr(p) // Calculate absolute address encoding from a pointer
#define XcpAddrDecodeAbsOffset(addr) (uint32_t)(addr)
#endif
#else
// #define XcpAddrIsAbs(addr_ext) false
#define XcpAddrEncodeAbs(p) 0
#define XcpAddrDecodeAbsOffset(addr) 0
#endif

// --- Calibration segment relative addressing mode
#ifdef XCP_ENABLE_SEG_ADDRESSING

#ifndef XCP_ENABLE_CALSEG_LIST
#error "XCP_ENABLE_SEG_ADDRESSING requires XCP_ENABLE_CALSEG_LIST"
#endif

#define XcpAddrIsSeg(addr_ext) ((addr_ext) == XCP_ADDR_EXT_SEG)

// Enable the EPK calibration segment to detect HEX file incompatibility
#ifdef OPTION_CAL_SEGMENT_EPK
#define XCP_ENABLE_EPK_CALSEG
#define XCP_EPK_CALSEG_INDEX 0    // Reserve segment index 0 for the EPK segment
#define XCP_EPK_CALSEG_NAME "epk" // Name of the EPK calibration segment, must be unique, used to store the EPK string for HEX file compatibility check
#endif

#if defined(XCP_ENABLE_EPK_CALSEG) && XCP_ADDR_EXT_SEG == 0

#define XCP_ADDR_EPK 0x80000000 // Segment relative EPK address
#define XcpAddrEncodeSegIndex(seg_index, offset) (uint32_t)(0x80000000 + ((uint32_t)((seg_index)) << 16) + (offset))
// Assuming the EPK calibration segment has the lowest segment index (0)

#else

#define XCP_ADDR_EPK 0xFFFFFF00 // Absolute EPK address
#define XcpAddrEncodeSegIndex(seg_index, offset) ((uint32_t)(0x80000000 + (((uint32_t)(seg_index)) << 16) + (offset)))

#endif

#define XcpAddrEncodeSegNumber(seg_number, offset) (0x80000000 + (((uint32_t)((seg_number))) << 16) + (offset))
#define XcpAddrDecodeSegNumber(addr) (uint16_t)(((addr) >> 16) & 0x7FFF)
#define XcpAddrDecodeSegOffset(addr) (uint16_t)((addr) & 0xFFFF)

#else

#define XCP_ADDR_EPK 0xFFFFFF00

#endif // XCP_ENABLE_SEG_ADDRESSING

// --- Application specific addressing mode for external calibration segment management and memory access
// If built-in calibration segment management is disabled
#ifdef XCP_ENABLE_APP_ADDRESSING

// Application specific address format
// Memory access and calibration segments are handled by the application, calls ApplXcpReadMemory and ApplXcpWriteMemory
#define XcpAddrIsApp(addr_ext) ((addr_ext) == XCP_ADDR_EXT_APP)
#define XcpAddrEncodeApp(p) ApplXcpGetAddr(p) // Calculate application specific address encoding from a pointer
#define XcpAddrDecodeAppOffset(addr) (uint32_t)(addr)

#endif // XCP_ENABLE_APP_ADDRESSING

// --- Internally used address extensions
// Use addr_ext XCP_ADDR_EXT_EPK to indicate EPK upload memory space
// A2L specification does not allow to specify the address extension for the EPK address, we use a virtual calibration segment (number 0, address ext 0)
#define XCP_ADDR_EXT_EPK 0x00 // must be 0
// Use addr_ext XCP_ADDR_EXT_FILE to indicate file upload memory space
#define XCP_ADDR_EXT_FILE 0xFD
// Use addr_ext XCP_ADDR_EXT_PTR to indicate MtaPtr is valid
#define XCP_ADDR_EXT_PTR 0xFE

// Undefined address extension
#define XCP_UNDEFINED_ADDR_EXT 0xFF // Undefined address extension

/*----------------------------------------------------------------------------*/
/* Protocol features and commands */

// Enable calibration page commands (GET/SET_CAL_PAGE and COPY_CAL_PAGE) and 2 explicit pages (reference and working page) per segment
#ifndef OPTION_CAL_SEGMENTS_SINGLE_PAGE

// Enable calibration page management with 2 pages (reference and working)
#define XCP_ENABLE_CAL_PAGE
#define XCP_ENABLE_COPY_CAL_PAGE

// Enable calibration page initialization (COPY_CAL_PAGE, FLASH->RAM copy only)
// Activate workaround for CANape <24SP2 issue with COPY_CAL_PAGE command
// COPY_CAL_PAGE always copies all segments from default to working, this is not compliant to the XCP specification
#ifndef OPTION_CANAPE_24
#define XCP_ENABLE_COPY_CAL_PAGE_WORKAROUND
#endif
#endif
#ifdef XCP_ENABLE_CAL_PAGE

#ifdef OPTION_CAL_SEGMENTS_START_ON_REFERENCE_PAGE
#define XCP_START_ON_REFERENCE_PAGE
#endif

// Single page mode
#else

#ifdef OPTION_CAL_SEGMENTS_START_ON_REFERENCE_PAGE
#error "START_ON_REFERENCE_PAGE is not supported in single page mode!"
#endif

#endif // XCP_ENABLE_CAL_PAGE

// Enable binary persistence file which keeps deterministic order of events and calibration segments, and can load persisted calibration data on startup
#ifdef OPTION_ENABLE_PERSISTENCE

// Enable persistence of calibration segment data: the default page is loaded from the binary persistence file, XcpFreeze() writes the active page to it
#define XCP_ENABLE_CAL_PERSISTENCE

// Enable the FREEZE_CAL_PAGE command
#define XCP_ENABLE_FREEZE_CAL_PAGE
// #define XCP_ENABLE_FREEZE_ON_DISCONNECT

#endif // OPTION_ENABLE_PERSISTENCE

// Enable checksum calculation command
#define XCP_ENABLE_CHECKSUM
#define XCP_CHECKSUM_TYPE XCP_CHECKSUM_TYPE_CRC16CCITT
// #define XCP_CHECKSUM_TYPE XCP_CHECKSUM_TYPE_ADD44
#ifdef OPTION_CRC16_CCITT_TABLE
#define XCP_ENABLE_CRC16_CCITT_TABLE // CRC-16/CCITT with a 512 byte lookup table, default is table-free
#endif

// Enable seed/key command
// #define XCP_ENABLE_SEED_KEY

#define XCP_ENABLE_SERV_TEXT // Enable SERV_TEXT events

// Enable GET_ID command support for A2L upload
#ifdef OPTION_ENABLE_A2L_UPLOAD
#define XCP_ENABLE_IDT_A2L_UPLOAD
#endif
// Enable GET_ID command support for ELF upload
#ifdef OPTION_ENABLE_ELF_UPLOAD
#define XCP_ENABLE_IDT_ELF_UPLOAD
#endif

// Enable user defined command
// Used for begin and end atomic calibration operation
#define XCP_ENABLE_USER_COMMAND

/*----------------------------------------------------------------------------*/
/* DAQ features and parameters */

// Maximum size in bytes of an object referenced by an ODT entry
#ifndef XCP_MAX_ODT_ENTRY_SIZE
#define XCP_MAX_ODT_ENTRY_SIZE 248 // mod 4 = 0 to optimize DAQ copy granularity
#elif XCP_MAX_ODT_ENTRY_SIZE > 255
#error "XCP_MAX_ODT_ENTRY_SIZE too large"
#endif

// Enable individual address extensions for each ODT entry, otherwise address extension must be unique for each DAQ list
#define XCP_ENABLE_DAQ_ADDREXT

// Static allocated memory for DAQ tables
// Amount of memory for DAQ tables, each ODT entry (e.g. measurement variable) needs 6 bytes, each DAQ list 12 bytes and
// each ODT 8 bytes
#ifdef OPTION_DAQ_MEM_SIZE
#define XCP_DAQ_MEM_SIZE OPTION_DAQ_MEM_SIZE
#else
#define XCP_DAQ_MEM_SIZE (1024 * 6) // Amount of memory for DAQ tables, each ODT entry (e.g. measurement variable or memory block) needs 6 bytes
#endif

// Enable DAQ resume mode, requires XCP_ENABLE_DAQ_EVENT_LIST
// #define XCP_ENABLE_DAQ_RESUME

// Enable prescaler for DAQ events, requires XCP_ENABLE_DAQ_EVENT_LIST
// #define XCP_ENABLE_DAQ_PRESCALER

// Enable event control for DAQ events (enable/disable), requires XCP_ENABLE_DAQ_EVENT_LIST
#define XCP_ENABLE_DAQ_CONTROL

// Overrun indication via PID
// Not needed for Ethernet, client detects data loss via transport layer counter gaps
// #define XCP_ENABLE_OVERRUN_INDICATION_PID

// VLSD DAQ lists (docs/VLSD.md)
// A sample is sent in at most XCP_DAQ_VLSD_MAX_DTO_COUNT DTOs, the ODT number range is limited as for ALLOC_ODT
// XCP_DAQ_VLSD_MAX_LENGTH is the maximum length of the data: each DTO has a 4 byte header, the first one also the 4 byte timestamp and the 4 byte length
#ifdef XCP_ENABLE_DAQ_VLSD
#ifdef XCP_ENABLE_OVERRUN_INDICATION_PID
#define XCP_DAQ_VLSD_MAX_DTO_COUNT 0x7B
#else
#define XCP_DAQ_VLSD_MAX_DTO_COUNT 0xFB
#endif
#define XCP_DAQ_VLSD_MAX_LENGTH ((uint32_t)XCP_DAQ_VLSD_MAX_DTO_COUNT * (XCPTL_MAX_DTO_SIZE - 4) - 8)
#endif

// Timeout waiting for transmit queue to be empty after stopping DAQ
#define XCP_TRANSMIT_QUEUE_FLUSH_TIMEOUT_MS 250

/*----------------------------------------------------------------------------*/
/* Calibration segment management */

#ifdef XCP_ENABLE_CALSEG_LIST

// Enable lazy write mode for calibration segments
// RCU updates of calibration segments are done in a cyclic manner in the background
// Calibration write speed is then independent from the lock rate, but single calibration latencies are higher
// Without this, calibration updates are always delayed by one lock cycle and only one single direct or one atomic calibration change is possible per lock
// If the latency of a single, sporadic calibration change is extremely important, this can be disabled
#define XCP_ENABLE_CALSEG_LAZY_WRITE

// Timeout for acquiring a free calibration segment page
#define XCP_CALSEG_AQUIRE_FREE_PAGE_TIMEOUT 500 // 500 ms timeout

// Number of RCU pages per calibration segment for OPTION_CAL_RCU_REFCOUNT (writer page, published page and reclamation candidates)
// 3 is the structural minimum and needs the same memory as the lock count algorithm
// Each additional page tolerates one more reader which never unlocks and improves the publish rate under a bursting writer, 6 is the maximum
#ifndef XCP_CALSEG_RCU_PAGES
#define XCP_CALSEG_RCU_PAGES 3
#endif

#endif // XCP_ENABLE_CALSEG_LIST

//-------------------------------------------------------------------------------
/* Clock */

// Clock resolution
#define XCP_DAQ_CLOCK_64BIT // Use 64 Bit time stamps for XCP V1.3

#if !defined(CLOCK_TICKS_PER_S)
#error "Please define CLOCK_TICKS_PER_S in platform.h to the number of clock ticks per second for the DAQ clock, e.g. 1000000 for a microsecond resolution clock"
#endif
#if ((1000000000ULL / CLOCK_TICKS_PER_S) > 0xFFFF) // clock ticks per us must fit into a 16 bit value !
#error "CLOCK_TICKS_PER_S is out of range"
#endif
#if ((1000000000ULL % CLOCK_TICKS_PER_S) != 0) // warn on rounding errors and switch to divide mode (CANape specific option)
#error "CLOCK_TICKS_PER_S can not be represented without rounding errors, switched to divide mode"
#if 0                                       // @@@@ TODO Does not work yet, unclear
#if ((CLOCK_TICKS_PER_S % 1000000ULL) != 0) // error if can not be represented without rounding errors even in divide mode
#error "CLOCK_TICKS_PER_S is out of range for both normal and divide mode"
#endif
#define XCP_TIMESTAMP_UNIT DAQ_TIMESTAMP_UNIT_1US            // timestamp unit
#define XCP_TIMESTAMP_TICKS (CLOCK_TICKS_PER_S / 1000000ULL) // timestamp tick resolution given in ticks per unit
#endif
#define XCP_TIMESTAMP_UNIT DAQ_TIMESTAMP_UNIT_1NS               // timestamp unit
#define XCP_TIMESTAMP_TICKS (1000000000ULL / CLOCK_TICKS_PER_S) // timestamp tick duration given in timestamp unit
#else
#define XCP_TIMESTAMP_UNIT DAQ_TIMESTAMP_UNIT_1NS               // timestamp unit
#define XCP_TIMESTAMP_TICKS (1000000000ULL / CLOCK_TICKS_PER_S) // timestamp tick duration given in timestamp unit
#endif

// Enable PTP support in XCP
// Register the necessary callbacks to provide clock, synchronization state and clock info
// If not registered, the configured DAQ clock will be used, and even if it is disciplined by PTP4L, the clock will be considered unsynchronized
#define XCP_ENABLE_PTP
// Default client clock UUID for unsynchronized clocks
#define XCP_DAQ_CLOCK_UUID {0xdc, 0xa6, 0x32, 0xFF, 0xFE, 0x7e, 0x66, 0xdc}

// Enable GET_DAQ_CLOCK_MULTICAST command, requires XCPTL_ENABLE_MULTICAST
// Not recommended
// #define XCP_ENABLE_DAQ_CLOCK_MULTICAST
#ifdef XCP_ENABLE_DAQ_CLOCK_MULTICAST
// XCP default cluster id (multicast addr 239,255,0,1, group 127,0,1 (mac 01-00-5E-7F-00-01)
#define XCP_MULTICAST_CLUSTER_ID 1
#endif

//-------------------------------------------------------------------------------
// Debug

// Enable extended error checks in xcplite.c and cal.c
// Small DAQ performance penalty (base address count and NULL pointer checks) in the inner DAQ loop !
#define XCP_ENABLE_TEST_CHECKS

// @@@@ TODO: Make the protocol check (check_len()) in xcplite.c unconditional
