# point_cloud_demo — 3D Point Cloud Visualization

Captures point clouds from a selectable source and measures them with XCP:
as a fixed size array of points for the CANape 3D scene window, and as a variable length `foxglove::PointCloud` message (VLSD),
which xcpclient records into an MCAP file for Lichtblick or Foxglove.

---

## What it demonstrates

| Feature | How it is demonstrated |
|---|---|
| Array-of-struct measurement | `std::array<Point, 1024>` measured as a typed array for the CANape 3D scene window |
| Variable length measurement (VLSD, experimental) | The points as a CDR serialized `foxglove::PointCloud` message, measured with `A2L_MEAS_VLSD` |
| Event with an explicit timestamp | `DaqEventAtVar` with the timestamp of the frame, e.g. the end of a lidar revolution |
| Calibration parameters per class | Each point source owns an `xcp::CalSeg` with its own parameter struct and registers it |
| Idiomatic C++ instrumentation | `xcp::CalSeg`, `A2lCreateTypedef`, `DaqEventAtVar` |

### Point sources

| Source | Description | Calibration segment |
|---|---|---|
| `lidar_sim` (default) | Rotating lidar scanner in a simulated room with walls, pillars, boxes, a driving car and a walking pedestrian. `rings = 1` is a 2D scanner like the RPLIDAR A2, the default is a 16 ring 3D scanner. Each column is measured at its own time, so moving objects are skewed like with a real scanner. Rays without a return give no point, intensity is the reflectivity weakened by the angle of incidence. | `LidarSimParams` |
| `bouncing` | Particles spawned at the origin, bouncing in a box, merging on collision and shrinking until their time to live is over. Intensity is the particle radius. | `BouncingSimParams` |
| `rplidar` (Linux only) | Slamtec RPLIDAR A2 2D laser scanner on a serial port (USB adapter, default `/dev/ttyUSB0`). A frame is one revolution, completed by the device, its timestamp is the time of reception. Intensity is the sample quality (47 in the capsule scan modes). See [RPLIDAR.md](RPLIDAR.md). | `RplidarParams` |

All sources are created at startup and register their parameters, so the A2L file does not depend on the selected source. Only the selected source is started.


---

## Recording and viewing CANape

Open project `CANape/CANape.ini` in CANape. The project is pre-configured for XCP on TCP, port 5555, with automatic A2L upload and a 3D scene window for the point cloud visualization.
The 3D scene window shows the array `points` with `point_count` points.

![Point cloud of an RPLIDAR A2 in the CANape 3D scene window](Lidar.png)


If CANape cannot connect, verify the IP address in
*Device Configuration / Devices / XCP / Protocol / Transport Layer*.


---

## Recording with xcpclient and viewing in Lichtblick

Needs a library built with `OPTION_DAQ_VLSD`, see [Variable length point cloud](#variable-length-point-cloud-vlsd).

```bash
xcpclient --tcp --dest-addr 127.0.0.1:5555 --upload-a2l --mea point_count foxglove_point_cloud --time 10 --mcap point_cloud.mcap
```

Change parameters while running, e.g. switch the lidar simulation to a 2D scanner:

```bash
xcpclient --tcp --dest-addr 127.0.0.1:5555 --upload-a2l --cal LidarSimParams.rings 1
```

Open the MCAP file in Lichtblick, add a 3D panel, enable the topic `/foxglove_point_cloud` and set the display frame to `xcp`.
In the topic settings, set *Color by* to `intensity` (or `z`) with a color map, and use *Decay time* to keep the points of previous frames visible as trails.

![Point cloud in Licgtblick](Lidar_Sim.png)

---

### Architecture

| File | Purpose |
|---|---|
| `src/main.cpp` | XCP setup, source selection, capture loop: wait for the next frame, copy it into the measurement variables, trigger the event |
| `src/point_source.hpp/.cpp` | `Point`, `Frame` and the `PointSource` interface, the list of sources (`CreatePointSources`) |
| `src/foxglove_point_cloud.hpp` | CDR serialization of a frame as `foxglove::PointCloud` VLSD object, with the Foxglove IDL |
| `src/lidar_sim.hpp/.cpp` | Lidar simulation |
| `src/rplidar.hpp/.cpp` | RPLIDAR A2 driver (Linux only) |
| `src/bouncing_sim.hpp/.cpp` | Bouncing particle simulation |
| `CANape/` | CANape project with 3D scene window |

A source sets the pace: `PointSource::next_frame(timeout)` blocks until the next frame is complete, a simulation by its frame rate, a sensor when a revolution is completed.
To add a source, implement `PointSource` in its own files, register its calibration parameters in the constructor and add it to `CreatePointSources()` in `point_source.cpp` and to the target in `CMakeLists.txt`.

### Variable length point cloud (VLSD)

`foxglove_point_cloud` holds the current points as a `foxglove::PointCloud` message in CDR encoding, with a 32 bit length field in front. It is registered with `A2L_MEAS_VLSD` in the event `point_cloud`, the A2L file gets the measurement `foxglove_point_cloud.length` and the `BLOB` `foxglove_point_cloud` with the Foxglove IDL.
An XCP client with VLSD support transfers only the current points per event, other clients measure the maximum size.
xcpclient needs a library built with `OPTION_DAQ_VLSD` (`src/xcplib_cfg.h`, off by default) to measure it.
The timestamp of the message is the DAQ timestamp of the event. See [VLSD DAQ lists](../../docs/VLSD.md), chapter 4.2.
The point cloud is limited to 16384 points (16 bytes each, 262400 bytes), below the VLSD capacity of the XCP server at MTU 1500 (366452 bytes, docs/VLSD.md chapter 7). Additional points are dropped. The default lidar simulation has 16 rings with 720 columns (11520 rays, about 10700 points with a return).

---

## Building and running

```bash
./build.sh examples
./build/point_cloud_demo              # lidar_sim
./build/point_cloud_demo bouncing
./build/point_cloud_demo rplidar               # Linux only, /dev/ttyUSB0
./build/point_cloud_demo rplidar /dev/ttyUSB1
```

### RPLIDAR A2

The source `rplidar` (Linux only) needs a user in the group `dialout`. It detects the baud rate, lists the scan modes of the scanner and starts the motor and the scan, the calibration segment `RplidarParams` selects scan mode and motor speed at runtime.
An A2M12 on a Raspberry Pi 5 gives about 940 points per revolution at 12 revolutions per second in its typical scan mode (Sensitivity).
Protocol, motor control, packet formats, measurements and the problems found during the bring-up are documented in [RPLIDAR.md](RPLIDAR.md).


