# Persistence in XCPlite

22\. Dez. 2026 · @Rainer Zaiser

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

## Summary

Calibration persistence in XCPlite (`OPTION_ENABLE_PERSISTENCE`) loads the `.bin` file into the reference (default) page of each calibration segment, not into the working page. The option that chose between working page and reference page persistence, `OPTION_CAL_REFERENCE_PAGE_PERSISTENCE`, was removed in V2.0.1 and no trace of it is left in `src`, `inc`, `docs` or `examples`. A static default page given to `XcpCreateCalSeg` is therefore ignored whenever a matching `.bin` exists.

## Current behaviour

The persisted data always becomes the default page of the next session; the working page is a copy of it.

1. **Startup:** the persistence loader creates each segment from the `.bin` as a preloaded segment (`XcpCreateCalSegPreloaded`). `XcpInitCalSeg_` in `src/cal.c` reads the page data with `fread(CalSegDefaultPage(c), ...)`, commented as reference page persistence.
2. **Working page:** `CalSegRcuInit` initializes the working page from that default page.
3. **Application call:** `XcpCreateCalSeg(name, &default_page, size)` finds the preloaded segment and returns it. The static default page of the application is not used; the log only says that a different persisted default page was loaded.
4. **Saving:** `XcpBinWrite` (at A2L finalization) writes the default pages, `XcpFreeze` later writes the active page, normally the working page. The written page is the default page of the next session.

With `OPTION_CAL_SEGMENTS_ABS` (absolute addressing of calibration segments, address extension 0) loading from the file is not implemented: `XcpInitCalSeg_` asserts, next to a TODO about working page persistence.

## History of OPTION\_CAL\_REFERENCE\_PAGE\_PERSISTENCE

Up to V2.0.0 working page persistence was the default and the option switched to reference page persistence; since V2.0.1 only reference page persistence exists.

| Version | Commit | Change |
| --- | --- | --- |
| V2.0.1 | 5608cd27 | `OPTION_CAL_REFERENCE_PAGE_PERSISTENCE` and `XCP_ENABLE_REFERENCE_PAGE_PERSISTENCE` removed, `OPTION_CAL_PERSISTENCE` renamed to `OPTION_ENABLE_PERSISTENCE`; reference page persistence is the only behaviour |
| V1.0.0 | a94e834f | `OPTION_CAL_REFERENCE_PAGE_PERSISTENCE` added (commented out, so off by default) |

Before V2.0.1 (`src/xcpLite.c`):

- **Default, working page persistence:** a preloaded page became the XCP working page and the ECU working page; the static default page of the application stayed the reference page.
- **With the option, reference page persistence:** the loaded data was the reference page, the working page a copy of it. It required segment relative addressing (`#error` with absolute addressing on address extension 0).

## Consequence for audio\_demo

`audio_demo` runs without persistence (`XCP_MODE_LOCAL`, `A2L_MODE_WRITE_ALWAYS`), so the command line options `--wave`, `--freq` and `--ampl` are the default page of the calibration segment `tone` on every start. With persistence they would apply only on the first start: from then on the `.bin` provides the default page. Switching to the default page or reinitializing the working page restores the command line values. Side effect: the A2L file is `audio_demo.a2l`, written on every start, and there is no `.bin`.

Working page persistence would allow both, a default page from the code or command line and a persisted working page, but it is not available since V2.0.1.

## Open points

- [ ] `XcpBinWrite` writes the default pages (`XCP_CALPAGE_DEFAULT_PAGE`): calibrations made before `A2lFinalize`, with `A2L_MODE_FINALIZE_ON_CONNECT`, are not in the new file until they are frozen.
- [ ] Loading persisted data with `OPTION_CAL_SEGMENTS_ABS` is not implemented (assert and TODO in `XcpInitCalSeg_`).
- [ ] Decide whether working page persistence should come back as an option, for applications whose default page comes from code or command line.
