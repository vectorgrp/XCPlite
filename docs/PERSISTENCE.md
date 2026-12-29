# Persistence in XCPlite

## Overview

Persistence in XCPlite is a binary file, `<project>_<epk>.bin`, which makes a restart of the application look like the previous run to the XCP tool: the same event ids, calibration segment numbers and context ids, and the calibration data frozen in an earlier session as default pages. This is what allows to generate the A2L file only once per EPK. It needs a file system.

### The file

- **Name:** project name and EPK given to `XcpInit`, e.g. `hello_xcp_V2.3.bin`, next to `hello_xcp_V2.3.a2l`. A new EPK means a new file, the EPK is not checked when loading, the file name carries it. In SHM mode the XCP server writes `<project>.bin` for all applications.
- **Content:** a header (signature, version, EPK), then contexts (id, name), events (id, name, cycle time, priority, context), calibration segments (index, number, name, size, address, followed by the page data) and in SHM mode the application list. All records are in id order. `bintool` dumps it and converts it to and from Intel-Hex.
- The `.bin` and the `.a2l` with the same EPK belong together: they are written at the same moment and describe the same events and segments. Delete both, or change the EPK, when events, calibration segments or their layout change.

### How it works

1. **Load:** `XcpInit` with `XCP_MODE_PERSISTENCE` reads the `.bin`, if it exists, before anything is registered. It creates the contexts, events and calibration segments in file order, the segments with the page data of the file as default page (preloaded segments).
2. **Register:** the application creates its events and calibration segments as usual. The same names get the ids and numbers from the file, whatever the creation order is now. A preloaded segment keeps the default page from the file, the static default page given to `XcpCreateCalSeg` is ignored. A segment with the same name and a different size is an error (assert).
3. **A2L:** `A2lInit` with `A2L_MODE_WRITE_ONCE` finds the existing A2L file of this EPK and skips the generation. Without one, the A2L file is generated, and `A2lFinalize` (or the first connect with `A2L_MODE_FINALIZE_ON_CONNECT`) writes it and the `.bin` with the current default pages (`XcpBinWrite`).
4. **Freeze:** writes the active page, the page the application currently uses, into the existing `.bin`, where it is the default page of the next start. Triggers: `XcpFreeze()` by the application (all segments except `epk`), the XCP command `SET_REQUEST` with `STORE_CAL_REQ` from the tool (the segments whose freeze bit was set with `SET_SEGMENT_MODE`), and with `XCP_ENABLE_FREEZE_ON_DISCONNECT` every disconnect. A freeze is refused and changes nothing if one of the segments is not in the file: the application was started without `XCP_MODE_PERSISTENCE`, or the segment is newer than the file.

The active page is normally the working page. It is the default page when the ECU page of the segment is switched to it, by the tool or from the start with `OPTION_CAL_SEGMENTS_START_ON_REFERENCE_PAGE`: then a freeze writes the default page and changes nothing, calibrations on the working page are not saved until the ECU is switched to the working page.

Without persistence, event ids and segment numbers are the creation order of the current run, the A2L file must be written on every start (`A2L_MODE_WRITE_ALWAYS`) and the static default pages of the application apply.

### Options

| Option | Where | Default | Effect |
| --- | --- | --- | --- |
| `OPTION_ENABLE_PERSISTENCE` | `src/xcplib_cfg.h` | on in `default`, `ptp`, `shm`, `raw`; off in `no_a2l`, `rtos` | Builds `persistence.c`, enables `XCP_ENABLE_CAL_PERSISTENCE` and `XCP_ENABLE_FREEZE_CAL_PAGE`. Mandatory in `shm` |
| `XCP_MODE_PERSISTENCE` | `XcpInit` mode flag | set by the application | Load the `.bin` at `XcpInit`, write it at `A2lFinalize`. Ignored without `OPTION_ENABLE_PERSISTENCE`, mandatory in SHM mode |
| `A2L_MODE_WRITE_ONCE` | `A2lInit` mode flag | set by the application | Keep the A2L file of an EPK. Needs `XCP_MODE_PERSISTENCE`, otherwise ignored with a warning |
| `XCP_ENABLE_CAL_PERSISTENCE` | `src/xcp_cfg.h` | with `OPTION_ENABLE_PERSISTENCE` | Preloaded calibration segments in `src/cal.c` |
| `XCP_ENABLE_FREEZE_CAL_PAGE` | `src/xcp_cfg.h` | with `OPTION_ENABLE_PERSISTENCE` | Freeze by the tool: `SET_SEGMENT_MODE` freeze bit and `SET_REQUEST` `STORE_CAL_REQ` |
| `XCP_ENABLE_FREEZE_ON_DISCONNECT` | `src/xcp_cfg.h` | off | `XcpFreeze()` on every disconnect |
| `OPTION_CAL_SEGMENTS_ABS` | `src/xcplib_cfg.h` | off (on in `no_a2l`, `rtos`) | Loading calibration data from the `.bin` is not implemented with absolute calibration segment addressing |

Without built-in calibration segments (`OPTION_CAL_SEGMENTS` off) the application implements the freeze with `ApplXcpRegisterFreezeCalCallback`.

## Default page and working page

The page data of the `.bin` file is loaded into the default page of a calibration segment, the working page is initialized as a copy of it. The static default page given to `XcpCreateCalSeg` is ignored whenever the segment is in the file.

An application whose default page comes from the command line or is calculated at startup should therefore run without persistence (`XCP_MODE_LOCAL`, `A2L_MODE_WRITE_ALWAYS`). With persistence, these values apply on the first start of an EPK only.

## Limitations

- `XcpBinWrite` writes the default pages. With `A2L_MODE_FINALIZE_ON_CONNECT`, calibrations made before `A2lFinalize` are not in the new file until they are frozen.
- Loading calibration data with `OPTION_CAL_SEGMENTS_ABS` is not implemented (assert in `XcpInitCalSeg_`).
