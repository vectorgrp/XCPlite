#pragma once
#define __XCPLIB_VLSD_H__

/*----------------------------------------------------------------------------
| File:
|   xcplib_vlsd.h - Public C API for VLSD objects
|
| Description:
|   A2L registration of objects of variable length (VLSD), see docs/VLSD.md
|
| Copyright (c) Vector Informatik GmbH. All rights reserved.
| See LICENSE file in the project root for details.
|
 ----------------------------------------------------------------------------*/

// A VLSD object is a 32 bit length field, directly followed by the data, for example a CDR serialized object:
//   static struct { uint32_t length; uint8_t data[1024]; } point_cloud;
// The application writes the data and the length, then triggers the event.
// A client with VLSD support (OPTION_DAQ_VLSD, driver version >= 0x25) transfers only the actual length per event,
// other clients measure the maximum length.
//
// A2lCreateVlsdObject writes the length as MEASUREMENT <name>.length (ULONG) and the data as BLOB <name> into the A2L file,
// in the current addressing mode and with the current fixed event, like A2lCreateMeasurement.
// The BLOB carries the IDL of the data type for CDR decoding (annotation ObjectDescription, as CANape and xcp_registry use it)
// and the annotations IsVlsd, MaxBufferNeeded and VlsdLength (name of the length measurement).
// Available with on-target A2L generation, also without OPTION_DAQ_VLSD.

#include <assert.h> // for static_assert
#include <stddef.h> // for offsetof
#include <stdint.h> // for uint32_t

#include "a2l.h"

#ifdef __cplusplus
extern "C" {
#endif

/// Register a VLSD object in the A2L file
/// @param name A2L symbol name of the object, the length measurement is <name>.length
/// @param length_ptr Address of the 32 bit length field, the data follows it immediately
/// @param capacity Maximum length of the data in bytes, without the length field
/// @param root_type Name of the IDL root type of the data, e.g. "demo::PointCloud"
/// @param idl IDL text of the data type, lines separated by '\n'
/// @param comment Comment, may be NULL
void A2lCreateVlsdObject_(const char *name, const uint32_t *length_ptr, uint32_t capacity, const char *root_type, const char *idl, const char *comment);

#ifdef __cplusplus
} // extern "C"
#define XCP_VLSD_TYPEOF_(var) decltype(var)
#else
#define XCP_VLSD_TYPEOF_(var) __typeof__(var)
#endif

/// Register the VLSD object 'var', a struct variable whose first member is 'uint32_t length', directly followed by the data
/// The capacity is sizeof(var) - 4, use A2lCreateVlsdObject_ for objects on the heap
#define A2lCreateVlsdObject(var, root_type, idl, comment)                                                                                                                          \
    do {                                                                                                                                                                           \
        static_assert(offsetof(XCP_VLSD_TYPEOF_(var), length) == 0 && sizeof((var).length) == 4, "A VLSD object must start with uint32_t length");                                 \
        A2lCreateVlsdObject_(#var, &(var).length, (uint32_t)(sizeof(var) - sizeof(uint32_t)), root_type, idl, comment);                                                            \
    } while (0)

//-----------------------------------------------------------------------------------------------------
// C++: VLSD object as a component of DaqEventVar/DaqEventAtVar (xcplib.hpp)
// Like the other components, the VLSD object gets its own relative address extension with its own address as base,
// so it may be a global, a local or a member variable
//   DaqEventVar(my_event, A2L_MEAS(counter, "Counter"), A2L_MEAS_VLSD(point_cloud, "demo::PointCloud", idl, "Point cloud"));

#ifdef __cplusplus

namespace xcp {

// VLSD object information, addr is the address of the length field and the base address of the trigger
struct VlsdInfo {
    const char *name;
    const uint32_t *addr;
    uint32_t capacity;
    const char *root_type;
    const char *idl;
    const char *comment;
};

template <typename T> constexpr VlsdInfo MakeVlsdInfo(const char *name, const T &var, const char *root_type, const char *idl, const char *comment) {
    static_assert(offsetof(T, length) == 0 && sizeof(var.length) == 4, "A VLSD object must start with uint32_t length");
    return VlsdInfo{name, &var.length, (uint32_t)(sizeof(T) - sizeof(uint32_t)), root_type, idl, comment};
}

#ifdef OPTION_ENABLE_A2L_GENERATOR
// Overload of the registration in DaqEventVarTemplate (xcplib.hpp), found by argument dependent lookup
inline void registerDynMeasurement(uint8_t index, tXcpEventId event_id, const VlsdInfo &info) {
    A2lSetRelativeAddrMode__i(event_id, index, (const uint8_t *)info.addr);
    A2lCreateVlsdObject_(info.name, info.addr, info.capacity, info.root_type, info.idl, info.comment);
}
#endif

} // namespace xcp

/// VLSD object 'var' as a component of DaqEventVar/DaqEventAtVar, see A2lCreateVlsdObject
#define A2L_MEAS_VLSD(var, root_type, idl, comment) xcp::MakeVlsdInfo(#var, var, root_type, idl, comment)

#endif // __cplusplus
