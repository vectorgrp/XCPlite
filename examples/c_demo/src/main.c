// c_demo XCPlite example

#include <assert.h>  // for assert
#include <signal.h>  // for signal handling
#include <stdbool.h> // for bool
#include <stdint.h>  // for uintxx_t
#include <stdio.h>   // for printf
#include <string.h>  // for sprintf

#include "a2l.h"    // for A2l generation
#include "xcplib.h" // for application programming interface

//-----------------------------------------------------------------------------------------------------

// XCP parameters
#define OPTION_PROJECT_NAME "c_demo" // A2L project name
#include "build_number.h"
#define OPTION_PROJECT_VERSION "V2.5." BUILD_NUMBER // EPK version string
#define OPTION_USE_TCP false                        // TCP or UDP
#define OPTION_SERVER_PORT 5555                     // Port
#define OPTION_SERVER_ADDR {0, 0, 0, 0}             // Bind addr, 0.0.0.0 = ANY
#define OPTION_QUEUE_SIZE (1024 * 32)               // Size of the measurement queue in bytes
#define OPTION_LOG_LEVEL 4                          // Log level, 0 = no log, 1 = error, 2 = warning, 3 = info, 4 = debug

// Enable level 4 to observe how asynchronous read/write access to a variable on the stack works, and how the consistent parameter update and measurement works
// See README.md

// #define OPTION_CANAPE_24 // Enable CANape 24 shared axis support for typedefs
// #define XCP_ENABLE_APP_ADDRESSING // Demonstrate application specific memory access

//-----------------------------------------------------------------------------------------------------
// Demo calibration parameters

typedef struct params {
    uint16_t counter_max; // Maximum value for the counters
    uint32_t delay_us;    // Delay in microseconds for the main loop
    int8_t test_byte1;
    int8_t test_byte2;
    int8_t map[8][8];    // A map with 8x8 points and fix axis
    float curve[8];      // A curve with 8 points and shared axis curve_axis
    float curve_axis[8]; // Axis for the curve
} params_t;

const params_t params = {
    .counter_max = 1024,
    .delay_us = 1000,
    .test_byte1 = 1,
    .test_byte2 = -1,
    .map = {{0, 0, 0, 0, 0, 0, 0, 0},
            {0, 1, 1, 1, 1, 1, 0, 0},
            {0, 1, 3, 3, 3, 1, 0, 0},
            {0, 1, 3, 3, 3, 1, 0, 0},
            {0, 1, 3, 3, 3, 1, 0, 0},
            {0, 1, 1, 1, 1, 1, 0, 0},
            {0, 0, 0, 0, 0, 0, 0, 0},
            {0, 0, 0, 0, 0, 0, 0, 0}},
    .curve = {0, 1, 2, 3, 4, 3, 2, 1},
    .curve_axis = {0, 1, 2, 4, 6, 9, 13, 15},
};

// A2lGetTypeId does not work with volatile
uint8_t g_param8 = 8;
uint16_t g_param16 = 16;
uint32_t g_param32 = 32;
uint64_t g_param64 = 64;

//-----------------------------------------------------------------------------------------------------

// Global measurement variables
uint8_t g_counter8 = 0;
uint16_t g_counter16 = 0;
uint32_t g_counter32 = 0;
uint64_t g_counter64 = 0;
int8_t g_counter8s = 0;
int16_t g_counter16s = 0;
int32_t g_counter32s = 0;
int64_t g_counter64s = 0;

uint64_t g_param_sum = 0; // Test variable for the sum of the parameters, updated in the main loop and used for measurement

//-----------------------------------------------------------------------------------------------------
// Demo application specific memory access
// Emulate memory access to a user specific virtual address range, without using a calibration segment
// Could be a file, or flash memory, or a memory-mapped peripheral, etc.
#ifdef XCP_ENABLE_APP_ADDRESSING

#pragma pack(push, 1)
struct AppMemory {
    uint8_t test_byte;
    uint16_t test_word;
    uint32_t test_dword;
} app_memory = {
    .test_byte = 1,
    .test_word = 2,
    .test_dword = 4,
};
#pragma pack(pop)

// Write callback for application specific memory access, called by XCP when the master writes to an address with the application specific address extension
uint8_t cb_read(uint32_t src, uint8_t size, uint8_t *dst) {
    if (src + size > sizeof(app_memory)) {
        printf("ERROR: Read out of bounds: src=%u, size=%u\n", src, size);
        return CRC_ACCESS_DENIED;
    }
    memcpy(dst, (uint8_t *)&app_memory + src, size);
    return CRC_CMD_OK;
}

// Write callback for application specific memory access, called by XCP when the master writes to an address with the application specific address extension
uint8_t cb_write(uint32_t dst, uint8_t size, const uint8_t *src, uint8_t delay) {

    (void)delay; // Not used in this example, but could be used to implement delayed writes for consistent calibration updates

    if (dst + size > sizeof(app_memory)) {
        printf("ERROR: Write out of bounds: dst=%u, size=%u\n", dst, size);
        return CRC_ACCESS_DENIED;
    }
    memcpy((uint8_t *)&app_memory + dst, src, size);
    return CRC_CMD_OK;
}

#endif

//-----------------------------------------------------------------------------------------------------
// Demo main

// Signal handler for clean shutdown
static volatile bool running = true;
static void sig_handler(int sig) { running = false; }

int main(void) {

    printf("\nXCP on Ethernet C demo\n");
    signal(SIGINT, sig_handler);
    signal(SIGTERM, sig_handler);

    // Set log level (1-error, 2-warning, 3-info, 4-show XCP commands)
    XcpSetLogLevel(OPTION_LOG_LEVEL);

    // Initialize the XCP singleton, activate XCP, must be called before starting the server
    // If XCP is not activated, the server will not start and all XCP instrumentation will be passive with minimal overhead
    XcpInit(OPTION_PROJECT_NAME, OPTION_PROJECT_VERSION, XCP_MODE_PERSISTENCE | XCP_MODE_LOCAL);
#ifdef XCP_ENABLE_APP_ADDRESSING
    ApplXcpRegisterReadCallback(cb_read);
    ApplXcpRegisterWriteCallback(cb_write);
#endif

    // Initialize the XCP Server
    uint8_t addr[4] = OPTION_SERVER_ADDR;
    if (!XcpEthServerInit(addr, OPTION_SERVER_PORT, OPTION_USE_TCP, OPTION_QUEUE_SIZE)) {
        return 1;
    }

    // Enable A2L generation and prepare the A2L file, finalize the A2L file on XCP connect
    if (!A2lInit(addr, OPTION_SERVER_PORT, OPTION_USE_TCP, A2L_MODE_WRITE_ONCE | A2L_MODE_FINALIZE_ON_CONNECT | A2L_MODE_AUTO_GROUPS)) {
        return 1;
    }

    // Create a calibration segment for the calibration parameter struct
    // This segment has a working page (RAM) and a reference page (FLASH), it creates a MEMORY_SEGMENT in the A2L file
    // It provides safe (thread safe against XCP modifications), lock-free and consistent access to the calibration parameters
    // It supports XCP/ECU independent page switching, checksum calculation and reinitialization (copy reference page to working page)
    tXcpCalSegIndex calseg = XcpCreateCalSeg("params", &params, sizeof(params));
    assert(calseg != XCP_UNDEFINED_CALSEG); // Ensure the calibration segment was created successfully

    // Create a typedef struct for the calibration parameters
    A2lTypedefBegin(params_t, &params, "Calibration parameters typedef");
    A2lTypedefParameterComponent(test_byte1, "Test byte for calibration consistency test", "", -128, 127);
    A2lTypedefParameterComponent(test_byte2, "Test byte for calibration consistency test", "", -128, 127);
    A2lTypedefParameterComponent(counter_max, "", "", 0, 10000);
    A2lTypedefParameterComponent(delay_us, "Mainloop sleep time in us", "us", 0, 1000000);
    A2lTypedefMapComponent(map, 8, 8, "Demo map", "", -128, 127);
#ifdef OPTION_CANAPE_24
    A2lTypedefCurveComponentWithSharedAxis(curve, 8, "Demo curve with shared axis curve_axis", "Volt", 0, 1000.0, "curve_axis");
    A2lTypedefAxisComponent(curve_axis, 8, "Demo axis for curve", "Nm", 0, 20);
#else
    A2lTypedefCurveComponent(curve, 8, "Demo curve with fixed axis", "Volt", 0, 1000.0);
#endif
    A2lTypedefEnd();

    // Register the calibration parameter struct in the calibration segment
    A2lSetSegmentAddrMode(calseg, params);
    A2lCreateTypedefInstance(params, params_t, "Calibration parameters");

    // Alternative: Without using a typedef, create the calibration parameters directly
    // A2lCreateParameter(params.counter_max, "maximum counter value", "", 0, 65535);
    // A2lCreateParameter(params.delay_us, "mainloop delay time in us", "us", 0, 1000000);
    // A2lCreateParameter(params.test_byte1, "", "", -128, 127);
    // A2lCreateParameter(params.test_byte2, "", "", -128, 127);
    // A2lCreateCurve(params.curve, 8, "", "", -128, 127);
    // A2lCreateMap(params.map, 8, 8, "", "", -128, 127);

    // Create a measurement and calibration event 'mainloop' for the main thread
    DaqCreateEvent(mainloop);

    // Global variables as calibration parameters
    // Register the global parameters (g_param<x>)for access without using a calibration segment
    // Calibration access without using a calibration segment is not guaranteed to be thread safe and consistent
    // With XCPlite and CANape, aligned parameters of basic type (uint8_t, uint16_t, uint32_t, uint64_t, int8_t, int16_t, int32_t, int64_t) can be safely accessed from multiple
    // threads without using calibration segment, but the concurrent access from the XCP thread is theoretically in conflict and so this is undefined behavior
    // A2lSetAbsoluteAddrMode(mainloop); // Works for aligned basic types, but still considered undefined behavior
    // To be safe in a single threaded scenario, access can be done in relative addressing mode with event synchronization as shown below
    // Write access relative to the module load address happens in the XcpEventExt(mainloop,ApplXcpGetModuleAddr()) call
    // @@@@ TODO: To make the compiler aware of this, the variables should be volatile, A2lGetTypeId currently does not work with volatile
    // The same approach would work to modify local variables on the stack or in any other memory location
    // @@@@ NOTE: This creates a CHARACTERISTIC in the A2L file with a fixed event, which may be unusual for some tools
    A2lSetRelativeAddrMode(mainloop, ApplXcpGetModuleAddr());
    A2lCreateParameter(g_param8, "test calibration parameter without calibration segment", "", 0, 255);
    A2lCreateParameter(g_param16, "test calibration parameter without calibration segment", "", 0, 65535);
    A2lCreateParameter(g_param32, "test calibration parameter without calibration segment", "", 0, 4294967295);
    A2lCreateParameter(g_param64, "test calibration parameter without calibration segment", "", 0, 1E20);

    // Variables on stack
    uint16_t counter = 0;
    uint8_t counter8 = 0;
    uint16_t counter16 = 0;
    uint32_t counter32 = 0;
    uint64_t counter64 = 0;
    int8_t counter8s = 0;
    int16_t counter16s = 0;
    int32_t counter32s = 0;
    int64_t counter64s = 0;

    // Register global measurement variables
    A2lSetAbsoluteAddrMode(mainloop);
    A2lCreateMeasurement(g_param_sum, "Sum of g_paramxx for consistency check");
    A2lCreateMeasurement(g_counter8, "Measurement variable");
    A2lCreateMeasurement(g_counter16, "Measurement variable");
    A2lCreateMeasurement(g_counter32, "Measurement variable");
    A2lCreateMeasurement(g_counter64, "Measurement variable");
    A2lCreateMeasurement(g_counter8s, "Measurement variable");
    A2lCreateMeasurement(g_counter16s, "Measurement variable");
    A2lCreateMeasurement(g_counter32s, "Measurement variable");
    A2lCreateMeasurement(g_counter64s, "Measurement variable");

    // Register measurement variables located on stack
    A2lSetStackAddrMode(mainloop);
    A2lCreateMeasurement(counter, "Mainloop counter");
    A2lCreateMeasurement(counter8, "Measurement variable");
    A2lCreateMeasurement(counter16, "Measurement variable");
    A2lCreateMeasurement(counter32, "Measurement variable");
    A2lCreateMeasurement(counter64, "Measurement variable");
    A2lCreateMeasurement(counter8s, "Measurement variable");
    A2lCreateMeasurement(counter16s, "Measurement variable");
    A2lCreateMeasurement(counter32s, "Measurement variable");
    A2lCreateMeasurement(counter64s, "Measurement variable");

    // Multidimensional measurements on stack
    float array_f32[8] = {000, 100, 200, 300, 400, 500, 600, 700};
    float matrix_f32[4][8] = {
        {0, 100, 200, 300, 400, 500, 600, 700},
        {0, 200, 300, 400, 500, 600, 700, 800},
        {0, 300, 400, 500, 600, 700, 800, 900},
        {0, 400, 500, 600, 700, 800, 900, 1000},

    };

    // @@@@ NOTE: This creates a CHARACTERISTIC VAL_BLK  with MATRIX_DIM 8 1 and a fixed event, which may be unusual for some A2L tools
    A2lCreateMeasurementArray(array_f32, "array float[8]");
    // @@@@ NOTE: This creates a CHARACTERISTIC VAL_BLK  with MATRIX_DIM 8 4 and a fixed event, which may be unusual for some A2L tools
    A2lCreateMeasurementMatrix(matrix_f32, "matrix float[4][8]");

    // Create a measurement typedef for the calibration parameter struct
    typedef params_t params_measurement_t;
    static params_measurement_t params_copy;
    {
        A2lTypedefBegin(params_measurement_t, &params_copy, "The calibration parameter struct as measurement typedef");
        A2lTypedefMeasurementComponent(test_byte1, "Test byte for calibration consistency test");
        A2lTypedefMeasurementComponent(test_byte2, "Test byte for calibration consistency test");
        A2lTypedefMeasurementComponent(counter_max, "Maximum counter value");
        A2lTypedefMeasurementComponent(delay_us, "Mainloop delay time in us");
        A2lTypedefEnd();
    }

    // Create a static measurement variable which is a copy of the calibration parameter segment to verify calibration changes and consistency
    A2lSetAbsoluteAddrMode(mainloop);
    A2lCreateTypedefInstance(params_copy, params_measurement_t, "A copy of the current calibration parameters");

    // Create a calibration parameter in a user specific virtual address range, without using a calibration segment
#ifdef XCP_ENABLE_APP_ADDRESSING
    ApplXcpSetBaseAddr((const uint8_t *)&app_memory); // Set the base address for application specific addressing mode
    A2lSetApplicationAddrMode();
    A2lCreateParameter(app_memory.test_byte, "Test byte in application specific memory", "", 0, 255);
    A2lCreateParameter(app_memory.test_word, "Test word in application specific memory", "", 0, 65535);
    A2lCreateParameter(app_memory.test_dword, "Test dword in application specific memory", "", 0, 4294967295);
    ApplXcpSetBaseAddr(NULL); // Reset to default module base address
#endif

    uint32_t delay_us = 1000;
    while (running) {
        // Lock the calibration parameter segment for consistent and safe access
        // Calibration segment locking is completely lock-free and wait-free (no mutexes, system calls or CAS operations )
        // It returns a pointer to the active page (working or reference) of the calibration segment
        const params_t *params = (params_t *)XcpLockCalSeg(calseg);

        if (delay_us != params->delay_us) {
            delay_us = params->delay_us;
            char buffer[64];
            snprintf(buffer, sizeof(buffer), "Mainloop sleep duration changed to %uus", delay_us);
            XcpPrint(buffer);
            printf("%s\n", buffer);
        }

        // Local variables for measurement
        counter++;
        if (counter > params->counter_max) {
            counter = 0;
        }

        // Calibration demo
        // Visualizes calibration consistency and page switching
        // Copies the current calibration page to a static measurement variable
        // Insert params.test_byte1 and params.test_byte2 into a CANape calibration window, enable indirect calibration
        // Use the update button in the calibration window to trigger consistent modifications, the message below should never appear
        // There should be also no message when switching from RAM ro FLASH
        params_copy = *params;
        if (params_copy.test_byte1 != -params_copy.test_byte2 && params_copy.test_byte2 < 0) {
            char buffer[64];
            snprintf(buffer, sizeof(buffer), "Inconsistent %u:  %d -  %d", counter16, params_copy.test_byte1, params_copy.test_byte2);
            XcpPrint(buffer);
            printf("%s\n", buffer);
        }

        // Unlock the calibration segment
        XcpUnlockCalSeg(calseg);

        // Trigger the measurement event for globals, local variables on stack, and event synchronized calibration access without using a calibration segment
        DaqTriggerEventExt(mainloop, ApplXcpGetModuleAddr());

        // Check server status
        if (!XcpEthServerStatus()) {
            printf("\nXCP Server failed\n");
            break;
        }

        if (counter == 0) {
            for (int i = 0; i < 8; i++) {
                array_f32[i] += i;
                if (array_f32[i] > 2000) {
                    array_f32[i] = 0;
                }
                for (int j = 0; j < 4; j++) {
                    matrix_f32[j][i] += i + j;
                    if (matrix_f32[j][i] > 2000) {
                        matrix_f32[j][i] = 0;
                    }
                }
            }
        }

        counter8 = (uint8_t)(counter & 0xFF);
        counter16 = (uint16_t)counter;
        counter32 = (uint32_t)counter;
        counter64 = (uint64_t)counter;
        counter8s = (int8_t)counter8;
        counter16s = (int16_t)counter;
        counter32s = (int32_t)counter32;
        counter64s = (int64_t)counter64;

        g_counter8 = counter8;
        g_counter16 = counter16;
        g_counter32 = counter32;
        g_counter64 = counter64;
        g_counter8s = counter8s;
        g_counter16s = counter16s;
        g_counter32s = counter32s;
        g_counter64s = counter64s;

        g_param_sum = g_param8 + g_param16 + g_param32 + g_param64;

        // Sleep for the specified delay parameter in microseconds
        sleepUs(delay_us);

    } // while (running)

    XcpDisconnect();        // Force disconnect the XCP client
    A2lFinalize();          // Finalize A2L generation, if not done yet
    XcpEthServerShutdown(); // Stop the XCP server
    return 0;
}

/*
 // Create a calibration parameter for delay_us for thread safe and memory safe calibration access
        // The sleep time can be adjusted, the original value of parameter delay_us is used as default value
        // This can be done at any place in the code
        // delay_us must not necessarily have static lifetime
        // It supports RAM/FLASH page switching and persistence (save to BIN file)
        // tXcpCalSegIndex v = CalBlkCreate("delay_us", delay_us, sizeof(delay_us));
        // {
        //     A2lOnce() {
        //         A2lSetSegmentAddrMode(v, delay_us);
        //         A2lCreateParameter(delay_us, "Sleep time in us", "us", 0, 999999);
        //     }
        // }
        // uint32_t *delay_us = (uint32_t *)XcpLockCalSeg(v);
        // sleepUs(*delay_us);
        // XcpUnlockCalSeg(v);

*/