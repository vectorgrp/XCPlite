/*----------------------------------------------------------------------------
| File:
|   persistence.c
|
| Description:
|   Read and write binary file for calibration segment persistence
|
| Copyright (c) Vector Informatik GmbH. All rights reserved.
| Licensed under the MIT license. See LICENSE file in the project root for details.
|
 ----------------------------------------------------------------------------*/

#include "xcplib_cfg.h" // for OPTION_xxx

#ifdef OPTION_ENABLE_PERSISTENCE

#include "persistence.h"

#include <assert.h>   // for assert
#include <inttypes.h> // for PRIu64
#include <stdarg.h>   // for va_
#include <stdbool.h>  // for bool
#include <stdint.h>   // for uintxx_t
#include <stdio.h>    // for fclose, fopen, fread, fseek, ftell
#include <string.h>   // for strlen, strncpy

#include "a2l.h"       // for A2lGetAppFilename
#include "dbg_print.h" // for DBG_PRINTF3, DBG_PRINT4, DBG_PRINTF4, DBG...
#include "platform.h"  // for platform defines (WIN_, LINUX_, MACOS_) and specific implementation of sockets, clock, thread, mutex
#include "xcp.h"       // for CRC_XXX
#include "xcp_cfg.h"   // for XCP_xxx
#include "xcplite.h"   // for tXcpDaqLists, XcpXxx, ApplXcpXxx, XcpGetEcuEpk
#include "xcptl_cfg.h" // for XCPTL_xxx
#ifdef OPTION_SHM_MODE
#include "shm.h" // for shared memory management
#endif
#ifdef OPTION_DAQ_CONTEXT_LIST
#include "ctx.h" // for XcpCreateContext, XcpGetContextName
#endif

#if !defined(XCP_ENABLE_DAQ_EVENT_LIST) || !defined(XCP_ENABLE_CALSEG_LIST)
#error "XCP_ENABLE_DAQ_EVENT_LIST and XCP_ENABLE_CALSEG_LIST must be enabled for calibration segment persistence"
#endif

#define BIN_SIGNATURE "XCPLITE__BINARY"
#define BIN_VERSION 0x0206        // Context list after the header, events reference their context by id
// Version 0x0205 has no context list and is still loaded, the layout is the same with context_count = 0:
// context_count is in header bytes which were reserved and always written as 0, a nonzero tBinEvent.context is the index of an
// anonymous event instance, which is not supported anymore and fails as an invalid context
#define BIN_VERSION_LEGACY 0x0205

// File layout:
//   tBinHeader
//   tBinContext[context_count]                 in context id order
//   tBinEvent[event_count]                     in event id order
//   (tBinCalSeg + page data)[calseg_count]     in calibration segment index order
//   tBinApp[app_count]                         SHM mode only

#pragma pack(push, 1)

typedef struct {
    char signature[16];                              // File signature "XCPLITE__BINARY"
    uint16_t version;                                // File version
    uint16_t event_count;                            // Number of events, tBinEvent
    uint16_t calseg_count;                           // Number of calibration segments, tBinCalSeg
    uint16_t app_count;                              // Number of applications (processes) in SHM mode, 0 in local mode
    uint16_t context_count;                          // Number of contexts, tBinContext, 0 in version 0x0205
    uint8_t reserved[128 - 16 - 2 - 2 - 2 - 2 - 2];  // Reserved for future use
    char Epk[XCP_EPK_MAX_LENGTH + 1];                // EPK string, 0 terminated
    uint8_t padding[128 - (XCP_EPK_MAX_LENGTH + 1)]; // Reserved for longer EPK strings up to 128 bytes
} tBinHeader;

static_assert(sizeof(tBinHeader) == 256, "Size of tBinHeader must be 256 bytes");

typedef struct {
    uint16_t id;                                     // Event ID
    uint16_t context;                                // Context id of the event, 0 = no context (version 0x0205: index of an event instance, not supported anymore)
    uint32_t cycle_time_ns;                          // Cycle time in ns
    uint8_t priority;                                // Priority 0 = queued, 1 = pushing, 2 = realtime
    uint8_t app_id;                                  // App ID of the event owner in SHM mode, 0 in local mode
    uint8_t reserved[128 - 2 - 2 - 4 - 1 - 1];       // Reserved for future use
    char name[XCP_MAX_EVENT_NAME + 1];               // Event name without the context name, 0 terminated
    uint8_t padding[128 - (XCP_MAX_EVENT_NAME + 1)]; // Reserved for longer event names up to 128 bytes
} tBinEvent;

static_assert(sizeof(tBinEvent) == 256, "Size of tBinEvent must be 256 bytes");

typedef struct {
    uint16_t index;                                   // Index of the calibration segment in the list, 0..<XCP_MAX_CALSEG_COUNT
    uint16_t size;                                    // Size of the calibration segment in bytes, multiple of 4
    uint32_t addr;                                    // Address of the calibration segment
    uint8_t app_id;                                   // App ID of the calibration segment owner in SHM mode, 0 in local mode
    uint8_t number;                                   // Memory segment number
    uint8_t reserved[128 - 2 - 2 - 4 - 1 - 1];        // Reserved for future use
    char name[XCP_MAX_CALSEG_NAME + 1];               // Calibration segment name, 0 terminated
    uint8_t padding[128 - (XCP_MAX_CALSEG_NAME + 1)]; // Reserved for longer calibration segment names up to 128 bytes
} tBinCalSeg;

static_assert(sizeof(tBinCalSeg) == 256, "Size of tBinCalSeg must be 256 bytes");

typedef struct {
    uint8_t app_id;                                                                      // App ID of the application owner in SHM mode, 0 in local mode
    uint8_t xcp_init_mode;                                                               // Bitfield of XCP_MODE_XXX (for XcpInit())
    uint8_t reserved[128 - 2];                                                           // Reserved for future use
    char project_name[XCP_PROJECT_NAME_MAX_LENGTH + 1];                                  // Application name, 0 terminated
    char epk[XCP_EPK_MAX_LENGTH + 1];                                                    // build version  (null-terminated)
    uint8_t padding[128 - (XCP_PROJECT_NAME_MAX_LENGTH + 1) - (XCP_EPK_MAX_LENGTH + 1)]; // Reserved for longer application names up to 128 bytes
} tBinApp;

static_assert(sizeof(tBinApp) == 256, "Size of tBinApp must be 256 bytes");

// The context list follows the header, the contexts are stored in id order and loaded before the events
// The context ids are restored exactly, because they are visible in the A2L file (conv.contexts) and in measurement data
typedef struct {
    uint16_t id;                                       // Context id 1..n, the position in the list + 1
    uint8_t app_id;                                    // App ID of the context owner (the scope of the context name) in SHM mode, 0 in local mode
    uint8_t reserved[128 - 2 - 1];                     // Reserved for future use
    char name[XCP_MAX_CONTEXT_NAME + 1];               // Context name, 0 terminated
    uint8_t padding[128 - (XCP_MAX_CONTEXT_NAME + 1)]; // Reserved for longer context names up to 128 bytes
} tBinContext;

static_assert(sizeof(tBinContext) == 256, "Size of tBinContext must be 256 bytes");

#pragma pack(pop)

static tBinHeader gBinHeader;

//--------------------------------------------------------------------------------------------------------------------------------

#define XCP_BIN_FILENAME_MAX_LENGTH 255 // Maximum length of BIN filename with extension

// Build BIN filename from project name and epk, e.g. "app_name_V100.bin" (or "ecu_name.bin" in SHM mode, written by the server)
const char *XcpBinGetFilename(void) {
    static char gXcpBinFilename[XCP_BIN_FILENAME_MAX_LENGTH + 1] = "";
#ifdef OPTION_SHM_MODE // generate BIN filename without EPK postfix
    // Only server creates the persistence file with unique name
    SNPRINTF(gXcpBinFilename, XCP_BIN_FILENAME_MAX_LENGTH, "%s.bin", XcpShmGetEcuProjectName());
    return gXcpBinFilename;
#else
    SNPRINTF(gXcpBinFilename, XCP_BIN_FILENAME_MAX_LENGTH, "%s_%s.bin", XcpGetProjectName(), XcpGetEcuEpk());
    return gXcpBinFilename;
#endif
}

// Print the content of a calibration segment page for debugging
#ifdef OPTION_ENABLE_DBG_PRINTS
static void printCalsegPage(const uint8_t *page, uint16_t size) {
    printf(ANSI_COLOR_GREY);
    for (uint16_t i = 0; i < size; i++) {
        printf("%02X ", page[i]);
        if ((i + 1) % 16 == 0) {
            printf("\n");
        }
    }
    if (size % 16 != 0) {
        printf("\n");
    }
    printf(ANSI_COLOR_RESET);
}
#endif

// Write the BIN file header
static bool writeHeader(FILE *file, const char *epk, uint16_t context_count, uint16_t event_count, uint16_t calseg_count, uint8_t app_count) {

    memset(&gBinHeader, 0, sizeof(tBinHeader));
    strncpy(gBinHeader.signature, BIN_SIGNATURE, sizeof(gBinHeader.signature) - 1);
    gBinHeader.signature[sizeof(gBinHeader.signature) - 1] = '\0'; // Ensure null termination
    gBinHeader.version = BIN_VERSION;
    strncpy(gBinHeader.Epk, epk, XCP_EPK_MAX_LENGTH);
    gBinHeader.Epk[XCP_EPK_MAX_LENGTH] = '\0';
    gBinHeader.event_count = event_count;
    gBinHeader.calseg_count = calseg_count;
    gBinHeader.app_count = app_count;
    gBinHeader.context_count = context_count;
    size_t written = fwrite(&gBinHeader, sizeof(tBinHeader), 1, file);
    if (written != 1) {
        DBG_PRINT_ERROR("Failed to write header to BIN file\n");
        return false;
    }
    return true;
}

// Write an event descriptor to the BIN file
static bool writeEvent(FILE *file, tXcpEventId event_id, const tXcpEvent *event) {
    tBinEvent desc;
    memset(&desc, 0, sizeof(tBinEvent));
    memcpy(desc.name, event->name, sizeof(desc.name));
    // In SHM mode, save the app_id of the event owner
#ifdef OPTION_SHM_MODE // initialized app-id in event descriptor
    desc.app_id = event->app_id;
#endif // SHM_MODE
    desc.cycle_time_ns = event->cycle_time_ns;
    desc.priority = event->flags & XCP_DAQ_EVENT_FLAG_PRIORITY ? 0xFF : 0x00;
    desc.id = event_id;
    // An event which belongs to a context references it by context id, the context list is written before the events
    desc.context = event->context;
    size_t written = fwrite(&desc, sizeof(tBinEvent), 1, file);
    if (written != 1) {
        DBG_PRINT_ERROR("Failed to write event descriptor to BIN file\n");
        return false;
    }
    DBG_PRINTF4("Writing event %u:'%s' cycle_time_ns=%u %s\n", event_id, event->name, event->cycle_time_ns, desc.priority == 0xFF ? "high priority" : "normal priority");
    return true;
}

// Write a calibration segment descriptor and page data to the BIN file
static bool writeCalseg(FILE *file, tXcpCalSegIndex calseg, const tXcpCalSeg *seg, uint8_t page) {
    tBinCalSeg desc;
    memset(&desc, 0, sizeof(tBinCalSeg));
    memcpy(desc.name, seg->h.name, sizeof(desc.name)); // src and dst are same size, null-terminated
    desc.size = seg->h.size;
    desc.addr = XcpGetCalSegBaseAddress(calseg);
    desc.index = calseg;
    desc.number = seg->h.calseg_number;
    // In SHM mode, save the app_id of the calibration segment owner
#ifdef OPTION_SHM_MODE // initialize app-id in calibration segment descriptor
    desc.app_id = seg->h.app_id;
#endif // SHM_MODE
    // Descriptor position, as load() records it: XcpBinFreezeCalSeg() writes at file_pos + sizeof(tBinCalSeg)
    uint32_t desc_pos = (uint32_t)ftell(file);
    size_t written = fwrite(&desc, sizeof(tBinCalSeg), 1, file);
    if (written != 1) {
        DBG_PRINT_ERROR("Failed to write calibration segment descriptor to BIN file\n");
        return false;
    }
    // @@@@ TODO: Cast away const, improve design to avoid this
    ((tXcpCalSeg *)seg)->h.file_pos = desc_pos;
    DBG_PRINTF4("Writing calibration segment %u:'%s' size=%u %s page data:\n", calseg, seg->h.name, seg->h.size, page == XCP_CALPAGE_DEFAULT_PAGE ? "default" : "working");
#ifdef OPTION_ENABLE_DBG_PRINTS
    if (DBG_LEVEL >= 5)
        printCalsegPage(page == XCP_CALPAGE_DEFAULT_PAGE ? CalSegDefaultPage(seg) : CalSegEcuPage(seg), seg->h.size);
#endif

    // Write the calibration segment page data to the file, either default page or working page, depending on the specified page parameter
    // This is safe, because XCP is not connected
    const uint8_t *page_ptr = (page == XCP_CALPAGE_DEFAULT_PAGE) ? CalSegDefaultPage(seg) : CalSegEcuPage(seg);
    written = fwrite(page_ptr, seg->h.size, 1, file);
    if (written != 1) {
        DBG_PRINT_ERROR("Failed to write calibration segment data to BIN file\n");
        return false;
    }
    return true;
}

// In SHM mode, the .BIN file contains an application list
#ifdef OPTION_SHM_MODE // write an application descriptor to BIN file

// Write a application descriptor
static bool writeApp(FILE *file, uint8_t app_id, const char *project_name, const char *epk, uint8_t xcp_init_mode) {
    assert(project_name != NULL);
    assert(epk != NULL);
    tBinApp desc;
    memset(&desc, 0, sizeof(tBinApp));
    strncpy(desc.project_name, project_name, XCP_PROJECT_NAME_MAX_LENGTH);
    desc.project_name[XCP_PROJECT_NAME_MAX_LENGTH] = '\0'; // Ensure null termination
    strncpy(desc.epk, epk, XCP_EPK_MAX_LENGTH);
    desc.epk[XCP_EPK_MAX_LENGTH] = '\0'; // Ensure null termination
    desc.xcp_init_mode = xcp_init_mode;
    desc.app_id = app_id;
    size_t written = fwrite(&desc, sizeof(tBinApp), 1, file);
    if (written != 1) {
        DBG_PRINT_ERROR("Failed to write application descriptor to BIN file\n");
        return false;
    }
    DBG_PRINTF4(ANSI_COLOR_BLUE "Writing application %u:'%s', epk='%s', xcp_init_mode=0x%02X\n" ANSI_COLOR_RESET, app_id, project_name, epk, desc.xcp_init_mode);
    return true;
}

#endif // SHM_MODE

#ifdef OPTION_DAQ_CONTEXT_LIST // write a context descriptor to BIN file

// Write a context descriptor
static bool writeContext(FILE *file, uint16_t context) {
    const char *name = XcpGetContextName(context);
    assert(name != NULL);
    if (name == NULL) {
        return false;
    }
    tBinContext desc;
    memset(&desc, 0, sizeof(tBinContext));
    desc.id = context;
#ifdef OPTION_SHM_MODE // save the app_id of the context owner
    desc.app_id = XcpGetContextAppId(context);
#endif
    strncpy(desc.name, name, XCP_MAX_CONTEXT_NAME);
    size_t written = fwrite(&desc, sizeof(tBinContext), 1, file);
    if (written != 1) {
        DBG_PRINT_ERROR("Failed to write context descriptor to BIN file\n");
        return false;
    }
    DBG_PRINTF4("Writing context %u:'%s', app_id=%u\n", context, name, desc.app_id);
    return true;
}

#endif // OPTION_DAQ_CONTEXT_LIST

//--------------------------------------------------------------------------------------------------------------------------------

// Create the binary persistence file.
// This function writes the current state of the XCP events and calibration segments to a binary file.
// It creates the file XcpBinGetFilename() and writes the header, contexts, events, calibration segments with their default page and in SHM mode the applications.
// It is called from the A2L generator when finalizing the A2L file, so it belongs to and exactly matches the state of the A2L file
// @param epk The EPK string stored in the header
// @return
// Returns true if the file was successfully written, false otherwise.
bool XcpBinWrite(const char *epk) {

    if (!XcpIsActivated()) {
        return false;
    }
    const char *filename = XcpBinGetFilename();
    DBG_PRINTF3("Writing BIN file '%s', epk '%s'\n", filename, epk);

    // Open file for writing
    FILE *file = fopen(filename, "wb");
    if (file == NULL) {
        DBG_PRINTF_ERROR("Failed to open file %s for writing\n", filename);
        return false;
    }

#ifdef OPTION_SHM_MODE // write application count to BIN file header
    uint8_t app_count = XcpShmGetAppCount();
#else
    uint8_t app_count = 0;
#endif
#ifdef OPTION_DAQ_CONTEXT_LIST // write context count to BIN file header
    uint16_t context_count = XcpGetContextCount();
#else
    uint16_t context_count = 0;
#endif
    uint16_t event_count = XcpGetEventCount();
    uint16_t calseg_count = XcpGetCalSegCount();

    if (!writeHeader(file, epk, context_count, event_count, calseg_count, app_count)) {
        fclose(file);
        return false;
    }

    // Write contexts
    // The context list is complete at this point, all contexts referenced by the events exist
#ifdef OPTION_DAQ_CONTEXT_LIST // write context descriptors to BIN file
    for (uint16_t i = 1; i <= context_count; i++) {
        if (!writeContext(file, i)) {
            fclose(file);
            return false;
        }
    }
#endif

    // Write events
    for (tXcpEventId i = 0; i < event_count; i++) {
        const tXcpEvent *event = XcpGetEvent(i);
        if (!writeEvent(file, i, event)) {
            fclose(file);
            return false;
        }
    }

    // Write calibration segments descriptors and page data
    // Iterate cal_seg_list cal_seg_list
    for (tXcpCalSegIndex i = 0; i < calseg_count; i++) {
        const tXcpCalSeg *seg = XcpGetCalSeg(i);
        assert(seg != NULL);
        if (!writeCalseg(file, i, seg, XCP_CALPAGE_DEFAULT_PAGE)) {
            fclose(file);
            return false;
        }
    }

    // In SHM mode, write application list
#ifdef OPTION_SHM_MODE // write application descriptors to BIN file

    // Write application descriptors
    for (uint8_t i = 0; i < app_count; i++) {
        if (!writeApp(file, i, XcpShmGetAppProjectName(i), XcpShmGetAppEpk(i), XcpShmGetInitMode(i))) {
            fclose(file);
            return false;
        }
    }
#endif // SHM_MODE

    if (fclose(file) != 0) {
        DBG_PRINTF_ERROR("Failed to close BIN file '%s' after writing\n", filename);
        return false;
    }

    DBG_PRINTF3(ANSI_COLOR_GREEN "Persistence data written to BIN file '%s'\n" ANSI_COLOR_RESET, XcpBinGetFilename());
#ifdef OPTION_SHM_MODE // debug print application list
#ifdef OPTION_ENABLE_DBG_PRINTS
    if (DBG_LEVEL >= 4) {
        XcpShmDebugPrint();
    }
#endif
#endif

    return true;
}

//--------------------------------------------------------------------------------------------------------------------------------

// Freeze the active page of a calibration segment.
// This function writes the active page (ECU page, normally the working page) of the specified calibration segment to the binary persistence file.
// The segment must be in the file: loaded from it in XcpInit() with XCP_MODE_PERSISTENCE or written to it by XcpBinWrite().
// @param calseg Calibration segment index
// @return
// Returns true if the operation was successful.
bool XcpBinFreezeCalSeg(tXcpCalSegIndex calseg) {
    if (calseg >= XcpGetCalSegCount()) {
        DBG_PRINTF_ERROR("Invalid calibration segment index %u\n", calseg);
        return false;
    }
    const tXcpCalSeg *seg = XcpGetCalSeg(calseg);
    if (seg == NULL) {
        DBG_PRINTF_ERROR("Calibration segment '%u' not found!\n", calseg);
        return false;
    }

    // Without a position in the file, there is nothing to overwrite. The file may exist nevertheless, from an earlier run
    if (seg->h.file_pos == 0) {
        DBG_PRINTF_ERROR("Calibration segment '%s' is not in the persistence file, it can not be frozen (XCP_MODE_PERSISTENCE not set or new segment)\n", seg->h.name);
        return false;
    }

    const char *filename = XcpBinGetFilename();
    FILE *file = fopen(filename, "r+b");
    if (file == NULL) {
        DBG_PRINTF_ERROR("Failed to open file '%s', file does not exist or cannot be accessed\n", filename);
        return false;
    }

    // Set position to start of calseg data and write the active page data
    size_t n = 0;
    if (0 == fseek(file, seg->h.file_pos + sizeof(tBinCalSeg), SEEK_SET)) {
        const uint8_t *ecu_page = XcpLockCalSeg(calseg);
#ifdef OPTION_ENABLE_DBG_PRINTS
        DBG_PRINTF4("Freezing calibration segment %u, size=%u active page data to file '%s'+%u\n", calseg, seg->h.size, filename, seg->h.file_pos);
        if (DBG_LEVEL >= 4)
            printCalsegPage(ecu_page, seg->h.size);
#endif
        n = fwrite(ecu_page, seg->h.size, 1, file);
#ifdef OPTION_CAL_RCU_REFCOUNT
        XcpUnlockCalSeg(calseg, ecu_page);
#else
        XcpUnlockCalSeg(calseg);
#endif
    }
    if ((fclose(file) != 0) || (n != 1)) {
        DBG_PRINTF_ERROR("Failed to write calibration segment %u, size=%u active page data to file '%s'+%u\n", calseg, seg->h.size, filename, seg->h.file_pos);
        return false;
    }
    return true;
}

//--------------------------------------------------------------------------------------------------------------------------------

// Load the binary persistence file.
// @param filename The pathname of the file (with extension) to read
// @param epk The expected EPK string for verification or NULL to skip EPK verification (e.g. in case the EPK is not yet known)
// @return
// If the file is successfully loaded, it returns true.
// Returns false, if the file does not exist, has an invalid format, the EPK does not match or any other reason
static bool load(const char *filename, const char *epk) {

    uint32_t error_count = 0;

    assert(filename != NULL);
    FILE *file = fopen(filename, "rb");
    if (file == NULL) {
        DBG_PRINTF3(ANSI_COLOR_YELLOW "Binary file '%s' not found, starting with default pages\n" ANSI_COLOR_RESET, filename);
        return false;
    }

    // Read and verify header
    size_t read = fread(&gBinHeader, sizeof(tBinHeader), 1, file);
    if (read != 1 || strncmp(gBinHeader.signature, BIN_SIGNATURE, sizeof(gBinHeader.signature)) != 0) {
        DBG_PRINTF_ERROR("Invalid file format or signature in '%s'\n", filename);
        fclose(file);
        return false;
    }
    if (gBinHeader.version != BIN_VERSION && gBinHeader.version != BIN_VERSION_LEGACY) {
        DBG_PRINTF_ERROR("Unsupported BIN file version 0x%04X in '%s'\n", gBinHeader.version, filename);
        fclose(file);
        return false;
    }

    // Check EPK match
    if (epk != NULL && strncmp(gBinHeader.Epk, epk, XCP_EPK_MAX_LENGTH) != 0) {
        DBG_PRINTF_WARNING("Persistence file '%s' not loaded, EPK mismatch: file EPK '%s', current EPK '%s'\n", filename, gBinHeader.Epk, epk);
        fclose(file);
        return false; // EPK mismatch
    }

    DBG_PRINTF3("Loading '%s'\n", filename);

    // Load the context list
    // The contexts are created in id order in the empty context list, so they get exactly the ids they had when the file was written
    if (gBinHeader.context_count > 0) {
#ifdef OPTION_DAQ_CONTEXT_LIST
        // Context list must be empty at this point
        if (XcpGetContextCount() != 0) {
            DBG_PRINT_ERROR("Context list not empty prior to loading persistence file\n");
            fclose(file);
            assert(0 && "Sequence problem");
            return false;
        }
        for (uint16_t i = 1; i <= gBinHeader.context_count; i++) {
            tBinContext desc;
            read = fread(&desc, sizeof(tBinContext), 1, file);
            if (read != 1 || desc.id != i) {
                DBG_PRINT_ERROR("Failed to read context descriptor from BIN file\n");
                fclose(file);
                return false;
            }
            desc.name[XCP_MAX_CONTEXT_NAME] = 0;
#ifdef OPTION_SHM_MODE // the context belongs to the application which created it
            uint16_t context = XcpCreateAppContext(desc.name, desc.app_id);
#else
            uint16_t context = XcpCreateContext(desc.name);
#endif
            if (context != desc.id) { // Should not happen, the list was empty, unless the file contains duplicate or invalid names
                DBG_PRINTF_ERROR("Failed to create context %u:'%s' from persistence file\n", desc.id, desc.name);
                fclose(file);
                return false;
            }
            DBG_PRINTF4("Loaded context %u:'%s', app_id=%u\n", desc.id, desc.name, desc.app_id);
        }
#else
        // Written by a build with OPTION_DAQ_CONTEXT_LIST, skip the contexts, the events which belong to a context fail below
        DBG_PRINTF_WARNING("Persistence file '%s' contains %u contexts, OPTION_DAQ_CONTEXT_LIST is not enabled\n", filename, gBinHeader.context_count);
        if (fseek(file, (long)(sizeof(tBinContext) * gBinHeader.context_count), SEEK_CUR) != 0) {
            DBG_PRINT_ERROR("Failed to seek in BIN file\n");
            fclose(file);
            return false;
        }
#endif
    }

    // Load events
    // Event list must be empty at this point
    if (XcpGetEventCount() != 0) {
        DBG_PRINT_ERROR("Event list not empty prior to loading persistence file\n");
        fclose(file);
        return false;
    }
    for (uint16_t i = 0; i < gBinHeader.event_count; i++) {
        tBinEvent desc;
        tXcpEventId event_id;

        // Read event descriptor
        read = fread(&desc, sizeof(tBinEvent), 1, file);
        if (read != 1) {
            DBG_PRINT_ERROR("Failed to read event descriptor from BIN file\n");
            fclose(file);
            assert(0 && "Corrupt file");
            return false;
        }

        // Create the event
        // As it is created in the original order, the event ID must match
        // XcpCreateIndexedEvent does not check for duplicate event names, the application id will be set below
        // Not thread safe, but called in XcpInit() before XCP is activated, so no concurrent access to event list here, and no need to lock the event list mutex
        // @@@@ TODO: Find a process safe solution for SHM mode
        // An event which belongs to a context references it by id, the context list was loaded above
        // Version 0x0205: a nonzero value is the index of an anonymous event instance (<name>_<index>), which is not supported anymore,
        // it is rejected here as an invalid context, because a 0x0205 file has no contexts
        uint16_t context = 0;
        if (desc.context != 0) {
#ifdef OPTION_DAQ_CONTEXT_LIST
            if (desc.context <= gBinHeader.context_count) {
                context = desc.context;
            }
#ifdef OPTION_SHM_MODE // the context must belong to the application of the event
            if (context != 0 && XcpGetContextAppId(context) != desc.app_id) {
                context = 0;
            }
#endif
#endif
            if (context == 0) {
                DBG_PRINTF_ERROR("Invalid context %u of event '%s' in persistence file\n", desc.context, desc.name);
                error_count++;
            }
        }
        event_id = XcpCreateIndexedEvent(desc.name, context, desc.cycle_time_ns, desc.priority);
        if (event_id == XCP_UNDEFINED_EVENT_ID || event_id != desc.id) { // Should not happen
            DBG_PRINTF_ERROR("Failed to create event '%s' from persistence file\n", desc.name);
            error_count++;
        }

        // In SHM mode, set the app_id of the event owner
#ifdef OPTION_SHM_MODE // load app-id in event descriptor
        // @@@@ TODO: Cast away const, improve design to avoid this
        tXcpEvent *event = (tXcpEvent *)XcpGetEvent(event_id);
        event->app_id = desc.app_id;
#endif // SHM_MODE
    }

    // Load calibration segments
    // Calibration segment list must be empty at this point
    if (XcpGetCalSegCount() != 0) {
        DBG_PRINT_ERROR("Calibration segment list not empty prior to loading persistence file\n");
        fclose(file);
        assert(0 && "Sequence problem");
        return false;
    }
    for (uint16_t i = 0; i < gBinHeader.calseg_count; i++) {

        tBinCalSeg desc;

        uint32_t file_pos = (uint32_t)ftell(file);
        read = fread(&desc, sizeof(tBinCalSeg), 1, file);
        if (read != 1) {
            DBG_PRINT_ERROR("Failed to read calibration segment descriptor from BIN file\n");
            fclose(file);
            assert(0 && "Corrupt file");
            return false;
        }

        tXcpCalSegIndex calseg_index = XcpCreateCalSegPreloaded(desc.name, desc.app_id, desc.size, desc.index, desc.number, file, file_pos);
        if (calseg_index == XCP_UNDEFINED_CALSEG) {
            DBG_PRINTF_ERROR("Failed to create calibration segment %u:'%s'\n", i, desc.name);
            error_count++;
        }
#ifdef OPTION_ENABLE_DBG_PRINTS
        else {
            if (DBG_LEVEL >= 5) {
                const uint8_t *page = (uint8_t *)XcpLockCalSeg(calseg_index);
                printCalsegPage(page, desc.size);
#ifdef OPTION_CAL_RCU_REFCOUNT
                XcpUnlockCalSeg(calseg_index, page);
#else
                XcpUnlockCalSeg(calseg_index);
#endif
            }
        }
#endif
    }

// In SHM mode, load application list and pre register applications (assuming the application list is empty at this point)
#ifdef OPTION_SHM_MODE // load all application descriptors and pre register these applications
    for (uint8_t i = 0; i < gBinHeader.app_count; i++) {
        tBinApp desc;
        read = fread(&desc, sizeof(tBinApp), 1, file);
        if (read != 1) {
            DBG_PRINT_ERROR("Failed to read application descriptor from BIN file\n");
            fclose(file);
            assert(0 && "Corrupt file");
            return false;
        }

        // Pre register application by name and epk
        // Don't know who is leader or server yet
        DBG_PRINTF4(ANSI_COLOR_BLUE "Pre registered application %u:'%s', epk='%s'\n" ANSI_COLOR_RESET, desc.app_id, desc.project_name, desc.epk);
        int16_t app_id = XcpShmRegisterApp(desc.project_name, desc.epk, 0, desc.xcp_init_mode, false, false);
        if (app_id < 0 || (uint8_t)app_id != desc.app_id) { // Just created in order, assuming before empty application list, the app_id in the file must match the allocated app_id
            DBG_PRINTF_ERROR("Could not register application %u:'%s'\n", desc.app_id, desc.project_name);
            assert(0 && "Failed to register application"); // Should never happen
            error_count++;
        }

        // If the A2L file already exists, set its the A2L finalized flag
        const char *a2l_filename = A2lGetAppFilename(desc.project_name, desc.epk);
        if (fexists(a2l_filename)) {
            DBG_PRINTF4(ANSI_COLOR_BLUE "Application %u:'%s' A2L file'%s' exists, set A2L finalized flag\n" ANSI_COLOR_RESET, desc.app_id, desc.project_name, a2l_filename);
            XcpShmSetA2lFinalized(desc.app_id, a2l_filename);
        }
    } // for all applications in the file

#endif // SHM_MODE

    fclose(file);
    if (error_count > 0) {
        return false;
    }
    return true;
}

// Load the binary persistence file.
// This function reads the binary file containing calibration segment descriptors with data and event descriptors
// It pre-registers the events and calibration segments
// In SHM mode, it also loads the applications and pre-registers them
// This must be done early, before any event, segment or application was registered
// @return
// If the file is successfully loaded, it returns true.
// Returns false, if the file does not exist, has an invalid format
bool XcpBinLoad(void) {
    if (!XcpIsActivated()) {
        return false;
    }
    const char *filename = XcpBinGetFilename();
    if (load(filename, NULL /* no epk check */)) {
        DBG_PRINTF3(ANSI_COLOR_GREEN "Loaded binary persistence file %s\n" ANSI_COLOR_RESET, filename);
        return true;
    }
    return false;
}

void XcpBinDelete(void) {
    const char *filename = XcpBinGetFilename();
    if (remove(filename) == 0) {
        DBG_PRINTF3("Deleted persistence file '%s'\n", filename);
    }
}

#endif // OPTION_ENABLE_PERSISTENCE

// Suppress -Wpedantic "empty translation unit" warning
typedef int persistence_dummy_t;
