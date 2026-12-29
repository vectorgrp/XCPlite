#pragma once

// point_source.hpp - Interface of a source of point clouds, a simulation or a sensor
//
// A source delivers complete point clouds (frames) and sets the pace itself:
// next_frame() blocks until the next frame is complete, a simulation by its frame rate, a sensor when a revolution is completed.
// Each source owns its calibration parameters and registers them in its constructor.
// All sources are created at startup, so the A2L file does not depend on which source is selected, only the selected one is started.

#include <chrono>      // for std::chrono::milliseconds
#include <cstdint>     // for uintxx_t
#include <memory>      // for std::unique_ptr
#include <string>      // for std::string
#include <string_view> // for std::string_view
#include <vector>      // for std::vector

namespace point_cloud {

// A point in the sensor coordinate system, the same for all sources
// intensity is source specific, e.g. the reflectivity of a lidar return or the radius of a simulated particle
struct Point {
    float x;         // m
    float y;         // m
    float z;         // m
    float intensity; //
};
static_assert(sizeof(Point) == 16, "Point must be 4 floats without padding, it is copied as is into the foxglove::PointCloud data");

// A complete point cloud
struct Frame {
    uint64_t timestamp{0};     // XCP clock (ApplXcpGetClock64) of the frame, when it was completed, e.g. the end of a lidar revolution
    std::vector<Point> points; //
};

class PointSource {
  public:
    PointSource() = default;
    virtual ~PointSource() = default;
    PointSource(const PointSource &) = delete;
    PointSource &operator=(const PointSource &) = delete;
    PointSource(PointSource &&) = delete;
    PointSource &operator=(PointSource &&) = delete;

    // Name for the selection on the command line
    [[nodiscard]] virtual std::string_view name() const = 0;

    // Start delivering frames, e.g. open the device
    virtual bool start() { return true; }

    // Stop delivering frames
    virtual void stop() {}

    // Block until the next frame is complete, at most timeout
    // Returns nullptr on timeout or error, the frame is valid until the next call
    [[nodiscard]] virtual const Frame *next_frame(std::chrono::milliseconds timeout) = 0;
};

// Options of the point sources
struct SourceOptions {
    std::string device{"/dev/ttyUSB0"}; // Serial device of a sensor
};

// Create all available point sources, each registers its calibration parameters
// Must be called after XcpInit and A2lInit
std::vector<std::unique_ptr<PointSource>> CreatePointSources(const SourceOptions &options);

// Sleep until the XCP clock reaches clock, at most timeout
// Returns true, if clock was reached
bool SleepUntil(uint64_t clock, std::chrono::milliseconds timeout);

// XCP clock ticks per second, the demo assumes libxcplite is compiled with OPTION_CLOCK_TICKS_1NS
constexpr uint64_t kClockTicksPerSecond = 1000000000ULL;

} // namespace point_cloud
