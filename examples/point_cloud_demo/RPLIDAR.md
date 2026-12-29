# RPLIDAR A2 point source

The point source `rplidar` of point_cloud_demo (`src/rplidar.hpp`, `src/rplidar.cpp`) captures the scans of a Slamtec RPLIDAR A2 2D laser scanner
and measures them with XCP as `foxglove::PointCloud` (VLSD), like the simulations of the demo.
This document collects what was found when the driver was written and tested with an A2M12 on a Raspberry Pi 5 (2026-12-01).

Contents:

1. Hardware and setup
2. Usage
3. Protocol
4. Motor control
5. Scan modes and packet formats
6. Revolutions, frames and coordinates
7. Calibration parameters
8. Measurements
9. Verification of the decoding
10. Problems found during the bring-up
11. Limitations and open points


## 1. Hardware and setup

| Item | Value |
|---|---|
| Scanner | RPLIDAR A2M12: model 0x2c, firmware 1.32, hardware 6 |
| USB adapter | Silicon Labs CP2102 USB to UART bridge (`10c4:ea60`), the accessory board of the scanner |
| Host | Raspberry Pi 5, Debian bookworm, kernel driver `cp210x`, device `/dev/ttyUSB0` |
| Serial | 256000 baud, 8N1, no flow control |
| Access | the user must be in the group `dialout` |

The device also appears as `/dev/serial/by-id/usb-Silicon_Labs_CP2102_USB_to_UART_Bridge_<serial>-if00-port0`, which is stable when more USB serial devices are connected.

The driver is Linux only: it sets the baud rate with `termios2` and `BOTHER` (`asm/termbits.h`), because 256000 baud is not a standard POSIX baud rate.
`CMakeLists.txt` compiles `rplidar.cpp` only on Linux, `CreatePointSources` offers the source only there.


## 2. Usage

```bash
./build.sh examples
./build/point_cloud_demo rplidar                 # /dev/ttyUSB0
./build/point_cloud_demo rplidar /dev/ttyUSB1
```

Start output:

```
rplidar: /dev/ttyUSB0 256000 baud
rplidar: model 0x2c, firmware 1.32, hardware 6, serial b3fcfa86c2e392d0a5e59ff724285c60
rplidar: motor control with PWM
rplidar: scan mode 0 Standard      3968 samples/s, 16 m, answer type 0x81
rplidar: scan mode 1 Express       7936 samples/s, 16 m, answer type 0x82
rplidar: scan mode 2 Boost        15873 samples/s, 16 m, answer type 0x84
rplidar: scan mode 3 Sensitivity  15873 samples/s, 16 m, answer type 0x84 (typical)
rplidar: scan mode 4 Stability    10000 samples/s, 16 m, answer type 0x84
rplidar: scan mode Sensitivity
Capturing point clouds from rplidar (Press Ctrl+C to exit)
```

Recording from another computer and changing parameters at runtime:

```bash
xcpclient --tcp --dest-addr 192.168.0.206:5555 --upload-a2l --mea point_count foxglove_point_cloud --time 10 --mcap rplidar.mcap
xcpclient --tcp --dest-addr 192.168.0.206:5555 --upload-a2l --cal RplidarParams.scan_mode 1
xcpclient --tcp --dest-addr 192.168.0.206:5555 --upload-a2l --cal RplidarParams.motor_pwm 1000
```

xcpclient accepts one `--cal` per call.
The A2L file is finalized on the first connect or after the first frame. If the first frame has not been captured yet when a client connects (no scan data, e.g. the motor does not turn), the A2L file has no `point_cloud` event and xcpclient reports `None of the signals can be measured`.

Stop the demo with Ctrl+C (SIGINT): the driver stops the scan and the motor. A killed process (SIGKILL) leaves the motor in its last state.


## 3. Protocol

Reference: Slamtec "RPLIDAR Interface Protocol and Application Notes" and the decoding in the Slamtec rplidar_sdk (`sl_lidar_driver.cpp`, `sl_lidar_cmd.h`).

Request: `0xA5`, command, and for commands with payload: payload size, payload, checksum (XOR of all bytes before it).
Response: a 7 byte descriptor `0xA5 0x5A`, 30 bit length and 2 bit send mode (0 = single response, 1 = continuous, e.g. scan data), answer type; then the data.

| Request | Command | Payload | Answer type | Response |
|---|---|---|---|---|
| STOP | 0x25 | | none | stops the scan, the driver waits 20 ms and discards the received data |
| SCAN | 0x20 | | 0x81 | continuous standard samples |
| EXPRESS_SCAN | 0x82 | 5 bytes: scan mode id, 16 bit flags, 16 bit parameter | answer type of the scan mode | continuous capsules |
| GET_INFO | 0x50 | | 0x04 | 20 bytes: model, firmware minor, firmware major, hardware, 16 bytes serial number |
| GET_HEALTH | 0x52 | | 0x06 | 3 bytes: status (0 good, 1 warning, 2 error), 16 bit error code |
| GET_LIDAR_CONF | 0x84 | 32 bit entry, for scan mode entries also the 16 bit scan mode id | 0x20 | 32 bit entry (repeated), data |
| SET_MOTOR_PWM | 0xF0 | 16 bit PWM 0..1023 | none | |
| GET_ACC_BOARD_FLAG | 0xFF | 32 bit 0 | 0xFF | 32 bit flags, bit 0 = motor PWM control |

GET_LIDAR_CONF entries used: 0x70 number of scan modes (16 bit), 0x71 time per sample in 1/256 us (32 bit), 0x74 maximum distance in 1/256 m (32 bit),
0x75 answer type of a scan mode (8 bit), 0x7C typical scan mode (16 bit), 0x7F name of a scan mode (string, 0 terminated).

Baud rate: the A2M8 and older A2 models use 115200 baud, the A2M12 256000 baud. The driver tries both with STOP and GET_INFO.


## 4. Motor control

The motor is controlled by the USB adapter (accessory board), not by the scanner core:

- DTR cleared enables the motor (the Slamtec SDK calls this `clearDTR` in `startMotor`). With DTR set the motor is off.
- Adapters with motor control (GET_ACC_BOARD_FLAG bit 0) need the speed as SET_MOTOR_PWM command in addition. The A2M12 adapter has motor control:
  with DTR cleared alone, the motor does not turn.
- The adapter answers GET_ACC_BOARD_FLAG and accepts SET_MOTOR_PWM only while DTR is cleared. With DTR set, the request gets no response
  and a PWM command is ignored. The scanner core (GET_INFO, GET_HEALTH, GET_LIDAR_CONF) answers in both states.
- Linux opens a serial port with DTR set (motor off) and, with the default `HUPCL` flag, clears DTR when the port is closed. Closing the port therefore
  starts the motor of a DTR controlled scanner.

The driver:

- clears DTR before GET_ACC_BOARD_FLAG,
- starts the motor with DTR cleared and, with motor control, SET_MOTOR_PWM with `RplidarParams.motor_pwm`,
- stops it with SET_MOTOR_PWM 0 (waits until sent, `TCSBRK`), then sets DTR,
- configures the port without `HUPCL`, so DTR stays set after close and the motor stays off.

The default PWM 660 is the default of the Slamtec SDK. A change of `motor_pwm` is sent with the next frame.


## 5. Scan modes and packet formats

Scan modes of the A2M12 (firmware 1.32):

| Id | Mode | Time per sample | Samples/s | Maximum distance | Answer type |
|---|---|---|---|---|---|
| 0 | Standard | 252 us | 3968 | 16 m | 0x81 standard sample |
| 1 | Express | 126 us | 7936 | 16 m | 0x82 capsule |
| 2 | Boost | 63 us | 15873 | 16 m | 0x84 ultra capsule |
| 3 | Sensitivity (typical) | 63 us | 15873 | 16 m | 0x84 ultra capsule |
| 4 | Stability | 100 us | 10000 | 16 m | 0x84 ultra capsule |

The standard mode is started with SCAN, the others with EXPRESS_SCAN and the scan mode id. Firmware without GET_LIDAR_CONF gets the standard mode.
The packed formats are needed for the higher sample rates: at 256000 baud the serial link carries about 25600 bytes/s, standard samples need 5 bytes per sample,
an ultra capsule 1.4 bytes per sample (132 bytes for 96 samples).

### Standard sample (0x81, 5 bytes)

| Byte | Content |
|---|---|
| 0 | bit 0 start flag (first sample of a revolution), bit 1 inverted start flag, bits 2..7 quality |
| 1 | bit 0 check bit (always 1), bits 1..7 angle bits 0..6 |
| 2 | angle bits 7..14, angle in 1/64 deg, clockwise seen from above |
| 3, 4 | distance in 1/4 mm, 0 = no measurement |

A sample is valid, if the start flag and the inverted start flag differ and the check bit is 1. Otherwise the decoder skips one byte (resynchronization).

### Capsule (0x82, 84 bytes, Express)

| Bytes | Content |
|---|---|
| 0 | bits 4..7 sync 0xA, bits 0..3 checksum bits 0..3 |
| 1 | bits 4..7 sync 0x5, bits 0..3 checksum bits 4..7 |
| 2, 3 | bits 0..14 start angle in 1/64 deg, bit 15 start flag (first capsule after the start of the scan) |
| 4..83 | 16 cabins of 5 bytes, 2 samples each |

Cabin: 16 bit distance 1 and 16 bit distance 2 (bits 2..15 distance in mm, bits 0..1 angle compensation bits 4..5), 8 bit angle compensation bits 0..3 of both samples.
The checksum is the XOR of bytes 2..83.

### Ultra capsule (0x84, 132 bytes, Boost, Sensitivity, Stability)

Bytes 0..3 as in the capsule, then 32 cabins of 32 bits, 3 samples each:

| Bits | Content |
|---|---|
| 0..11 | major distance, variable bit scale |
| 12..21 | signed prediction of the second sample |
| 22..31 | signed prediction of the third sample |

The variable bit scale maps the 12 bit value to mm: values below 512 are unchanged, above that the resolution decreases in steps of 2, 4, 8 and 16 mm,
up to 16384 + (4095 - 3328) * 16 mm. The predictions are relative to the major distance of this cabin (second sample) and of the next cabin (third sample),
scaled with their scale level; 0x1FF and -512 mean no measurement. The checksum is the XOR of bytes 2..131.

### Decoding

- The samples of a capsule lie between its start angle and the start angle of the next capsule, evenly spaced (32 or 96 samples).
  A capsule is therefore decoded when the next one has arrived.
- A capsule with the start flag is the first one after the start of the scan, the previous capsule is discarded.
- An invalid capsule (sync nibbles or checksum) is skipped byte by byte, the previous capsule is discarded.
- Angle compensation: capsules carry a compensation per sample (6 bits, 1/8 deg), which is subtracted. Ultra capsules have none, the SDK subtracts
  a distance dependent angle of about 7.5 to 8 deg. The driver uses the formulas of the SDK.
- Capsules carry no quality. As in the SDK, a sample with a valid distance gets the quality 47, which is the intensity of the point.


## 6. Revolutions, frames and coordinates

A frame is one revolution, completed by the device:

- Standard mode: the scanner marks the first sample of a revolution with the start flag.
- Capsule modes: the start flag of a capsule marks only the start of the scan. A revolution starts at the sample whose angle wraps around 360 deg,
  computed from the angle increment as in the SDK.

`next_frame()` reads and decodes until a revolution is complete. The frame timestamp is the XCP clock when the packet with the first sample of the next
revolution has been decoded. This is later than the end of the revolution: by the USB and serial latency, and in the capsule modes by one capsule,
because a capsule is decoded when the next one has arrived (about 4 ms in Express, 6 ms in Sensitivity). Points have no individual timestamps.

Before the first revolution start, samples are dropped, so the first frame is a complete revolution.

Coordinates: the scanner measures clockwise seen from above. The driver converts to the coordinate system of the demo (x forward, y left, z up, counterclockwise):
`phi = -(angle + yaw_offset)`, `x = d cos(phi)`, `y = d sin(phi)`, `z = height`. Angle 0 of the scanner is the x axis; which side of the housing that is
was not checked.


## 7. Calibration parameters

Calibration segment `RplidarParams` (struct `RplidarParamsT`):

| Parameter | Default | Description |
|---|---|---|
| `motor_pwm` | 660 | Motor speed as PWM 0..1023, with motor control of the adapter |
| `scan_mode` | 255 | Scan mode id, 255 = typical mode of the scanner. A change restarts the scan (STOP, SCAN or EXPRESS_SCAN) |
| `min_quality` | 1 | Samples with lower quality are dropped (capsule modes: 47 or 0) |
| `min_range` | 0.15 m | Samples closer than this are dropped |
| `max_range` | 16 m | Samples farther than this are dropped |
| `yaw_offset` | 0 deg | Rotation of the scanner around z |
| `height` | 0 m | z coordinate of the points, the mounting height |

All parameters are read once per frame. All sources are created at startup, so `RplidarParams` is in the A2L file also when another source is selected (on Linux).


## 8. Measurements

A2M12 on a Raspberry Pi 5, room of about 10 m, recorded with xcpclient into MCAP files (VLSD) from a Mac over Ethernet, no packets lost:

| Scan mode | PWM | Revolutions/s | Points per revolution | XCP data rate |
|---|---|---|---|---|
| Standard | 660 | 11.5 to 12 | 240 | 0.045 MB/s |
| Express | 660 | 12 | 470 | 0.09 MB/s |
| Sensitivity | 660 | 12 | 940 | 0.18 MB/s |
| Standard | 1000 | 18.7 to 19.3 | 145 to 150 | |
| Sensitivity | 1000 | 19.3 | 580 | |

Points are samples with a valid distance within the range window; about 70 % of the samples of the sensitivity mode in this room.
The sample rate is fixed per scan mode, a faster motor gives fewer points per revolution. Boost and Stability were not recorded.
The measured ranges were 0.25 m to 10.3 m in all modes.


## 9. Verification of the decoding

The decoders were checked against each other with recordings of the same static scene: for each point of one recording, the distance to the nearest
point of 10 revolutions of another recording, and the rotation around z which minimizes the median of these distances.

| Recordings, one session, PWM 660 | Median distance | Best rotation |
|---|---|---|
| Standard against Sensitivity | 1.1 mm | 0 deg |
| Express against Sensitivity | 1.0 mm | 0 deg |
| Standard against Sensitivity, PWM 1000 | 1.2 mm | 0 deg |

The standard mode is decoded by the scanner firmware itself (angle per sample), Express uses the compensation sent by the scanner, Sensitivity the
compensation formula of the SDK. The three agree, there is no angle offset between the decoders and no dependency on the motor speed.

A first comparison of a Sensitivity recording against a Standard recording made about 15 minutes earlier showed a rotation of 3.75 deg.
Recordings of all modes within one session showed none, also at another motor speed, so the scanner had been turned between the two sessions.
Comparisons have to use recordings of one session.


## 10. Problems found during the bring-up

| Symptom | Cause | Solution |
|---|---|---|
| No `/dev/ttyUSB*`, `lsusb` shows only the root hubs, no kernel message | USB cable or connector (charge only cable, cable in the wrong socket, loose adapter) | Replug; the adapter enumerates as `10c4:ea60`, the kernel logs `cp210x converter now attached to ttyUSB0` |
| Scan started, only the 7 byte response descriptor arrives, no samples | Motor does not turn: DTR cleared alone does not start the A2M12 motor | SET_MOTOR_PWM after clearing DTR |
| Driver reports `motor control with DTR` although the adapter has motor control | GET_ACC_BOARD_FLAG sent with DTR set, the adapter does not answer (longer timeouts and another baud rate order did not help) | Clear DTR before the request |
| Motor keeps turning after the demo has exited | SET_MOTOR_PWM 0 sent after DTR was set (ignored), and `HUPCL` cleared DTR on close | PWM 0 first, then set DTR; port without `HUPCL` |
| xcpclient: `None of the signals can be measured` | No frame before the A2L file was finalized on connect (consequence of the motor problem) | Fix the scan; the event and its measurements are created with the first frame |
| Apparent angle offset of 3.75 deg between modes | Scanner turned between two recording sessions | Compare recordings of one session (chapter 9) |

Small test programs were used on the Pi for the bring-up: a raw dump of the scan data with DTR and PWM variants, and a query of the scan modes.
They are not part of the repository, the driver prints the same information at start.


## 11. Limitations and open points

- Linux only (`termios2`). macOS would need `IOSSIOSPEED` for 256000 baud, Windows a separate serial implementation.
- Only the A2M12 was tested. A2M8 (115200 baud, older firmware) and firmware without GET_LIDAR_CONF (standard mode only) are implemented but untested.
- Answer types 0x85 (dense capsule) and 0x86 (ultra dense capsule) of other RPLIDAR models (e.g. S series) are not supported, such a scan mode falls back to the standard mode.
- In the capsule modes the intensity is constant (47), the scanner sends no quality.
- Points have no individual timestamps, a moving scanner or moving objects are skewed within a revolution. The frame timestamp is late by the latencies of chapter 6.
- Boost and Stability were not recorded; they use the same packet format as Sensitivity.
- The direction of angle 0 relative to the housing was not checked, `yaw_offset` can align it.
- A 2D scan would also fit the message `foxglove::LaserScan` (start angle, angle step, ranges, intensities), which is smaller than `foxglove::PointCloud`;
  the capsule modes do not have constant angle steps, so the point cloud is the more general representation.
