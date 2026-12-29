# XCPlite VLSD DAQ lists: measuring objects of variable length

This document specifies a non-standard, optional XCP extension of XCPlite: a DAQ list mode which transfers objects of variable length (VLSD, variable length signal data) with their actual length per event, instead of their maximum length.

Status: prototype, work in progress. The server side is implemented in V2.5.0 (compile option `OPTION_DAQ_VLSD`, chapters 5 to 7), together with the A2L registration in `inc/xcplib_vlsd.h` (chapter 4.1) and the example `point_cloud_demo` (chapter 4.2). xcpclient measures VLSD objects, prints them on the console and writes them into MCAP files (chapter 8.1), the output into MDF files is not implemented yet. The extension is available in the `default` configuration only and off by default, define `OPTION_DAQ_VLSD` in `src/xcplib_cfg.h` to use it. The only client using it will be xcpclient.

Contents:
1. Motivation
2. Overview
3. Target memory layout
4. A2L representation
5. Enabling a VLSD DAQ list
6. Data transfer
7. Capacity and length check
8. Client side
9. Limitations
10. Open points


## 1. Motivation

A variable length object, for example a point cloud or any other serialized object, is described in the A2L file as a `BLOB` with a maximum size (`MaxBufferNeeded`). A standard XCP client has to configure a DAQ list for this maximum size, so every event transfers the maximum size, no matter how many bytes are actually used.

xcp_registry (Rust) already writes such objects as an A2L `BLOB` with CANape specific annotations: an IDL description of the type (`ObjectDescription`, `application/dds`), `IsVlsd` and `MaxBufferNeeded`. CANape decodes the content as CDR. The `point_cloud_demo` of the Rust xcp-lite crate is an example.

The extension transfers only the actual length of the object per event. The target knows this length, the client learns it from the first DTO of each sample.


## 2. Overview

- The application keeps the object in a buffer with a 32 bit length field in front of the data.
- The A2L file describes the data as a `BLOB` and the length field as an ordinary `MEASUREMENT`, the `BLOB` names the length measurement.
- The client creates one DAQ list per VLSD object with exactly one ODT and one ODT entry, which points to the length field, and sets the mode bit `DAQ_MODE_VLSD` (0x80) with `SET_DAQ_LIST_MODE`.
- On each event, the server reads the length and sends the length and the data in as many consecutive DTOs as needed. The ODT number in the DTO header counts the pieces.
- The client concatenates the pieces of a sample.

Standard XCP clients never set the reserved mode bit and are not affected. All other DAQ list configuration commands are used as defined by the standard.


## 3. Target memory layout

```text
offset 0   uint32_t length    number of data bytes, without the length field itself
offset 4   uint8_t  data[]    the object, capacity bytes reserved by the application
```

- The length field has the byte order of the target, like every other measurement value.
- The length field is aligned to 4 bytes, the data follows immediately.
- The application writes the data and the length before it triggers the event. The server reads the length once per event and copies exactly the data bytes it announces, so length and data are consistent as long as the application does not modify them during the event, which is the same rule as for all other measurement objects.
- The server does not know the capacity of the application buffer. Writing a length larger than the buffer is an application error, the server may then read beyond the buffer up to the capacity limit of chapter 7.


## 4. A2L representation

The data is a `BLOB` at offset 4, exactly as xcp_registry writes it today, the length field is a separate `MEASUREMENT` of type `ULONG` at offset 0. The additional annotation `VlsdLength` of the `BLOB` contains the name of this measurement.

```text
/begin MEASUREMENT point_cloud.length "" ULONG NO_COMPU_METHOD 0 0 0 4294967295
  ECU_ADDRESS 0x... ECU_ADDRESS_EXTENSION ...
  /begin IF_DATA XCP /begin DAQ_EVENT FIXED_EVENT_LIST EVENT 1 /end DAQ_EVENT /end IF_DATA
/end MEASUREMENT

/begin BLOB point_cloud "" 0x... 4096 ECU_ADDRESS_EXTENSION ...
  /begin ANNOTATION ANNOTATION_LABEL "ObjectDescription" ANNOTATION_ORIGIN "application/dds"
    /begin ANNOTATION_TEXT "<DynamicObject>" "<RootType>...</RootType>" "</DynamicObject>" "module ... { ... };" /end ANNOTATION_TEXT
  /end ANNOTATION
  /begin ANNOTATION ANNOTATION_LABEL "IsVlsd" ANNOTATION_ORIGIN "" /begin ANNOTATION_TEXT "true" /end ANNOTATION_TEXT /end ANNOTATION
  /begin ANNOTATION ANNOTATION_LABEL "MaxBufferNeeded" ANNOTATION_ORIGIN "" /begin ANNOTATION_TEXT "4096" /end ANNOTATION_TEXT /end ANNOTATION
  /begin ANNOTATION ANNOTATION_LABEL "VlsdLength" ANNOTATION_ORIGIN "" /begin ANNOTATION_TEXT "point_cloud.length" /end ANNOTATION_TEXT /end ANNOTATION
  /begin IF_DATA XCP /begin DAQ_EVENT FIXED_EVENT_LIST EVENT 1 /end DAQ_EVENT /end IF_DATA
/end BLOB
```

- The `BLOB` size and `MaxBufferNeeded` are the capacity of the data, without the length field.
- Both objects have the same address extension and the same event: a fixed event, or a default event in absolute addressing mode, as for all measurements.
- The target A2L writer encodes both addresses. The client does no address arithmetic, which would not be safe for all addressing modes: with dynamic addressing, the event number is encoded in the upper bits of the address.
- The A2L file stays usable for clients without the extension: they measure the `BLOB` with its maximum size, like the objects of xcp-lite today, and can measure the length as a normal signal.
- A `BLOB` without a length measurement, for example one written by xcp-lite, has no length field, it is measured as a standard fixed size object.
- xcpclient does not use the `VlsdLength` annotation, it finds the length measurement by its name `<name>.length` (the A2L reader of xcp_registry does not keep the annotation).


### 4.1 Registration in the application

`inc/xcplib_vlsd.h` writes both objects into the on-target A2L file, in the current addressing mode and with the current event, like `A2lCreateMeasurement`. It is available with on-target A2L generation, also without `OPTION_DAQ_VLSD`.

```c
#include "xcplib_vlsd.h"

static const char *idl = "module demo {\n"
                         "  struct Point { float x; float y; float z; };\n"
                         "  struct PointCloud { sequence<Point> points; };\n"
                         "};";

static struct {
    uint32_t length;    // must be the first member
    uint8_t data[4096]; // capacity
} point_cloud;

DaqCreateEvent(point_cloud_event);
A2lSetAbsoluteAddrMode(point_cloud_event);
A2lCreateVlsdObject(point_cloud, "demo::PointCloud", idl, "Point cloud");
```

- `A2lCreateVlsdObject(var, root_type, idl, comment)` takes a struct variable whose first member is `uint32_t length`, directly followed by the data, the capacity is `sizeof(var) - 4`. A wrong layout is a compile error.
- `A2lCreateVlsdObject_(name, length_ptr, capacity, root_type, idl, comment)` takes the address of the length field and the capacity, for objects on the heap or names known at runtime.
- C++: `A2L_MEAS_VLSD(var, root_type, idl, comment)` is a component of `DaqEventVar`/`DaqEventAtVar` (`xcplib.hpp`), like `A2L_MEAS`. The VLSD object gets its own relative address extension with its own address as base, so it may be a global, a local or a member variable.
- The IDL is plain text, lines separated by `'\n'`. The writer adds the `<DynamicObject><RootType>` header with the given root type and writes one A2L string per line.
- With `OPTION_DAQ_VLSD`, a capacity larger than `XCP_DAQ_VLSD_MAX_LENGTH` gives a warning: samples longer than that are sent with length 0 (chapter 7).

### 4.2 Example: foxglove::PointCloud with a minimal CDR writer

`examples/point_cloud_demo` measures its point clouds also as a `foxglove::PointCloud` message (Foxglove schema, OMG IDL, CDR), with the actual number of points per event.

The message is serialized with a minimal CDR writer (`examples/point_cloud_demo/src/foxglove_point_cloud.hpp`), no code generator is needed:

- The VLSD object is a struct with the 4 byte VLSD length, followed by a byte buffer for the CDR message: the 4 byte CDR encapsulation header (`CDR_LE`) and the payload.
- The writer (XCDR1, little endian) writes primitives aligned to their size relative to the payload start, strings with length and terminating 0, and byte sequences. Strings and sequences may be anywhere in the message, there is no fixed memory layout.
- Per event, the whole message is serialized: timestamp, frame id, pose, point stride, field descriptions and the points (one `memcpy`), then the VLSD length is set. The header in front of the points is 160 bytes.
- The IDL is the Foxglove schema flattened into one text, with classic IDL type names (`unsigned long`, `octet`).
- A point has the fields `x`, `y`, `z` and `intensity` (`FLOAT32`, 16 bytes), the capacity is 16384 points (262400 bytes), below the server capacity at MTU 1500 (chapter 7).

The encoding was checked by decoding the messages of an MCAP file recorded with xcpclient.

## 5. Enabling a VLSD DAQ list

### 5.1 Discovery

The extension is available, when the server reports a driver version of 0x25 (XCPlite V2.5) or higher in `GET_COMM_MODE_INFO` (byte 7, `(major << 4) | minor`) and the server was built with the extension. A server built without the extension rejects the mode bit, see 5.3.

### 5.2 DAQ list configuration

The client configures the VLSD DAQ list with the standard commands:

| Command | Parameters |
|---|---|
| `ALLOC_ODT` | 1 ODT |
| `ALLOC_ODT_ENTRY` | 1 ODT entry in ODT 0 |
| `SET_DAQ_PTR`, `WRITE_DAQ` | address and address extension of the length measurement, size 4 |
| `SET_DAQ_LIST_MODE` | mode `DAQ_MODE_VLSD \| DAQ_MODE_TIMESTAMP` = 0x90, event of the `BLOB`, prescaler 1 |

`DAQ_MODE_VLSD` is bit 7 (0x80) of the mode byte, reserved in the XCP standard. XCPlite always requires `DAQ_MODE_TIMESTAMP`. `GET_DAQ_LIST_MODE` returns the mode as set.

The data bytes are not configured with ODT entries. One VLSD DAQ list transfers one VLSD object, other signals of the same event are measured in other DAQ lists.

### 5.3 Errors

| Situation | Response |
|---|---|
| `DAQ_MODE_VLSD` set, server built without the extension | `SET_DAQ_LIST_MODE` returns `CRC_OUT_OF_RANGE` |
| VLSD DAQ list does not have exactly one ODT with exactly one ODT entry of size 4 | `START_STOP_DAQ_LIST` (start or select) and `START_STOP_SYNCH` (prepare or start selected) return `CRC_DAQ_CONFIG` |

The check is repeated by `START_STOP_SYNCH`, because the mode and the ODT entries may be changed after a DAQ list has been selected.

The other reserved mode bits keep their current behavior: they are accepted and returned by `GET_DAQ_LIST_MODE`, but have no function.


## 6. Data transfer

A sample of a VLSD DAQ list is the length field followed by `length` data bytes, transferred in DTOs with consecutive ODT numbers 0, 1, 2, ... All DTOs have the standard XCPlite DTO header:

```text
byte 0     ODT number (0, 1, 2, ...)
byte 1     fill byte
byte 2..3  DAQ list number (16 bit)
```

| DTO | Content after the header |
|---|---|
| ODT 0 | 32 bit timestamp, 32 bit length, first data bytes |
| ODT 1..k | following data bytes |

- Only ODT 0 is allocated, the ODT numbers 1..k on the wire count the pieces of the sample.
- The client must not assume how the bytes are split: it concatenates the pieces in ODT number order. The server fills each DTO up to the maximum DTO size (`MAX_DTO`), only the last DTO is shorter. The DTO length is known from the transport layer header, the last DTO may contain up to 3 padding bytes, because the transmit queue aligns DTO sizes to 4 bytes. The client takes the number of data bytes from the length field, not from the DTO length.
- A sample with length 0 consists of ODT 0 with timestamp and length only.
- The timestamp is the same as in the other DAQ lists triggered by the same event, so a VLSD sample and the signals of the same event can be related to each other.
- Priority DAQ lists (`DaqListPriority` != 0) flush the transmit queue after the last DTO of the sample.


## 7. Capacity and length check

The capacity is a limit of the server, the client does not configure it.

- The number of DTOs per sample is limited by the ODT number range: less than 0xFC, as for `ALLOC_ODT` (less than 0x7C with `XCP_ENABLE_OVERRUN_INDICATION_PID`). This gives at most 251 DTOs.
- The capacity is `XCP_DAQ_VLSD_MAX_LENGTH` in `src/xcp_cfg.h`, it depends on `XCPTL_MAX_DTO_SIZE` only.
- When the length in target memory exceeds the capacity, the server sends the sample with length 0 and reports the error in its debug log.

Capacity without `XCP_ENABLE_OVERRUN_INDICATION_PID`, payload per DTO = `XCPTL_MAX_DTO_SIZE` minus 4 bytes header, minus 8 bytes for timestamp and length in ODT 0:

| Configuration | `XCPTL_MAX_DTO_SIZE` | Capacity |
|---|---|---|
| `OPTION_MTU` 1500 | 1464 | 251 * 1460 - 8 = 366452 bytes |
| `OPTION_MTU` 8000 | 7960 | 251 * 7956 - 8 = 1996948 bytes |
| `OPTION_QUEUE_64_FIX_SIZE` | 248 | 251 * 244 - 8 = 61236 bytes |

The server does not know the size of the transmit queue. The queue must hold at least one complete sample, in practice several, so the queue size has to be chosen accordingly. When the queue overflows, the server skips the rest of the sample (chapter 8).


## 8. Client side

- The length in ODT 0 gives the number of data bytes to expect.
- A sample is complete, when all data bytes have been received.
- An incomplete sample is discarded, when the next DTO of the same DAQ list does not continue it: a new ODT 0, a gap in the ODT numbers, or a gap in the transport layer counter. When the transmit queue overflows, the server skips the rest of the event, so the last pieces of a sample may be missing.
- The data of a complete sample is the content of the `BLOB`. With the `ObjectDescription` annotation, it can be decoded as CDR with the given IDL.

### 8.1 xcpclient

- A `BLOB` is measured as VLSD object, if there is a measurement `<name>.length` (4 bytes, same event) and the XCP server reports driver version 0x25 or higher. Otherwise it is measured with its maximum size. `--list-mea` marks VLSD objects with `VLSD`.
- Each VLSD object gets a dedicated DAQ list with one ODT entry, which points to the length field, and the mode `0x90`. A server built without `OPTION_DAQ_VLSD` rejects the mode, the measurement start fails with an error message.
- The samples are reassembled as described above, the DAQ samples given to the outputs contain the length and the data.
- Console output: the length and the first 16 bytes in hex, `foxglove_point_cloud = 752 bytes [00 01 00 00 ...]`.
- MCAP output: one channel per VLSD object, topic `/<object name>`, schema encoding `omgidl` with the IDL from the `ObjectDescription` annotation and the root type as schema name, message encoding `cdr`, the message is the data without the length field, `log_time` is the DAQ timestamp. Samples with length 0 are skipped, an object without `<RootType>` gets no channel.
- The other outputs (MDF, CSV, Perfetto, MCP sampling) do not support VLSD objects yet, they are stopped with an error message at measurement start, the measurement goes on with the other outputs.
- Example, point_cloud_demo: the source `bouncing` with 37 points gives 752 bytes per event instead of 262400, the source `lidar_sim` with about 10700 points per revolution about 172 KB per event and 1.7 MB/s at 10 revolutions per second.


## 9. Limitations

- Only the `default` configuration. The `no_a2l`, `rtos`, `raw` and `shm` configurations and offline A2L generation from the ELF file are not covered.
- CANape does not use the extension. It measures the `BLOB` with its maximum size, as described in chapter 4.
- One VLSD object per DAQ list.
- The capacity is limited as described in chapter 7, larger objects are not transferred.


## 10. Open points

- Serialization in C/C++: with the CDR writer of point_cloud_demo, the serialization of each message type is written by hand, a macro based reflection could generate the IDL and the serializer.
- MDF output of VLSD signals.
- Optional: capacity of the application buffer stored in target memory in front of the length field, so the server can detect a length larger than the buffer.
