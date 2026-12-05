// Transport layer stub for daq_config_test
// Capture the last command response for protocol-layer assertions.

#include <stdbool.h> // for bool
#include <stdint.h>  // for uintxx_t
#include <string.h>  // for memcpy

#include "xcptl.h"
#include "xcptl_cfg.h" // for XCPTL_MAX_CTO_SIZE

uint8_t test_crm[XCPTL_MAX_CTO_SIZE];
uint8_t test_crm_size;

bool XcpTlWaitForTransmitQueueEmpty(uint16_t timeout_ms) {
    (void)timeout_ms;
    return true;
}

void XcpTlSendCrm(const uint8_t *data, uint8_t size) {
    memcpy(test_crm, data, size);
    test_crm_size = size;
}
