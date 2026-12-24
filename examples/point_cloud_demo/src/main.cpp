// point_cloud_demo - XCPlite/libxcplite C++ example
// Captures point clouds from a selectable source (a simulation or later a real sensor) and measures them with XCP:
// as a fixed size array of points for the CANape 3D scene window and as a variable length foxglove::PointCloud (VLSD, docs/VLSD.md)
// All XCPlite related instrumentation code is marked with "XCP:" comments
//
// Usage: point_cloud_demo [source] [device]
//   source is lidar_sim (default), bouncing or rplidar (Linux only, a Slamtec RPLIDAR A2 on the serial device, default /dev/ttyUSB0)

#include <algorithm>   // for std::copy_n, std::find_if, std::min
#include <array>       // for std::array
#include <atomic>      // for std::atomic
#include <chrono>      // for std::chrono_literals
#include <csignal>     // for std::signal
#include <cstdint>     // for uintxx_t
#include <iostream>    // for std::cout
#include <string_view> // for std::string_view

// Include XCPlite/libxcplite C++ headers
#include <a2l.hpp>       // for A2L generation application programming interface
#include <xcplib.hpp>    // for application programming interface
#include <xcplib_vlsd.h> // for A2L_MEAS_VLSD

#include "foxglove_point_cloud.hpp"
#include "point_source.hpp"

using namespace std::chrono_literals;
using point_cloud::Point;

//-----------------------------------------------------------------------------------------------------
// XCP: Configuration

constexpr const char OPTION_PROJECT_NAME[] = "point_cloud_demo";
#include "build_number.h"
#define OPTION_PROJECT_VERSION "V2.5." BUILD_NUMBER // EPK version string
constexpr bool OPTION_USE_TCP = true;
constexpr uint16_t OPTION_SERVER_PORT = 5555;
constexpr size_t OPTION_QUEUE_SIZE = (1024 * 1024);
constexpr int OPTION_LOG_LEVEL = 3;
constexpr uint8_t OPTION_SERVER_ADDR[] = {0, 0, 0, 0};

constexpr size_t kMaxPoints = 16384;      // Maximum number of points in the foxglove::PointCloud, 262400 bytes, VLSD capacity at MTU 1500 is 366452 bytes (docs/VLSD.md)
constexpr size_t kMaxCanapePoints = 1024; // Size of the fixed size point array for CANape

//-----------------------------------------------------------------------------------------------------
// XCP: The measured point cloud

uint16_t point_count = 0;                                         // Number of points in the frame
std::array<Point, kMaxCanapePoints> points{};                     // The first kMaxCanapePoints points, fixed size for CANape
point_cloud::FoxglovePointCloud<kMaxPoints> foxglove_point_cloud; // All points as foxglove::PointCloud, variable length

// Capture a frame: copy the points into the measurement variables and trigger the event with the timestamp of the frame
void Capture(const point_cloud::Frame &frame) {

    point_count = static_cast<uint16_t>(foxglove_point_cloud.set(frame));
    const size_t n = std::min(frame.points.size(), points.size());
    std::copy_n(frame.points.begin(), n, points.begin());
    std::fill(points.begin() + n, points.end(), Point{});

    DaqEventAtVar(point_cloud, frame.timestamp,                                                  //
                  A2L_MEAS(point_count, "Number of points in the point cloud"),                  //
                  A2L_MEAS_INST_ARRAY(points, "Point", "Points of the point cloud, fixed size"), //
                  A2L_MEAS_VLSD(foxglove_point_cloud, "foxglove::PointCloud", point_cloud::kFoxglovePointCloudIdl, "Point cloud as foxglove::PointCloud, variable length"));
}

//-----------------------------------------------------------------------------------------------------

std::atomic<bool> gRun{true};

int main(int argc, char *argv[]) {

    std::signal(SIGINT, [](int) { gRun = false; });
    std::signal(SIGTERM, [](int) { gRun = false; });

    std::cout << "\nXCPlite point cloud demo\n" << std::endl;

    // XCP: Initialize
    XcpSetLogLevel(OPTION_LOG_LEVEL);
    XcpInit(OPTION_PROJECT_NAME, OPTION_PROJECT_VERSION /* EPK version*/, XCP_MODE_PERSISTENCE | XCP_MODE_LOCAL);
    if (!XcpEthServerInit(OPTION_SERVER_ADDR, OPTION_SERVER_PORT, OPTION_USE_TCP, OPTION_QUEUE_SIZE)) {
        std::cerr << "Failed to initialize XCP server" << std::endl;
        return 1;
    }
    if (!A2lInit(OPTION_SERVER_ADDR, OPTION_SERVER_PORT, OPTION_USE_TCP, A2L_MODE_WRITE_ONCE | A2L_MODE_FINALIZE_ON_CONNECT | A2L_MODE_AUTO_GROUPS)) {
        std::cerr << "Failed to initialize A2L generator" << std::endl;
        return 1;
    }

    // XCP: Register the Point typedef for the fixed size point array
    A2lCreateTypedef(Point, "A point of the point cloud",               //
                     A2L_MEASUREMENT_COMPONENT(x, "X coordinate", "m"), //
                     A2L_MEASUREMENT_COMPONENT(y, "Y coordinate", "m"), //
                     A2L_MEASUREMENT_COMPONENT(z, "Z coordinate", "m"), //
                     A2L_MEASUREMENT_COMPONENT(intensity, "Intensity, depends on the source", ""));

    // Create all point sources, each registers its calibration parameters, and select one
    point_cloud::SourceOptions options;
    if (argc > 2) {
        options.device = argv[2];
    }
    auto sources = point_cloud::CreatePointSources(options);
    const std::string_view name = argc > 1 ? argv[1] : "lidar_sim";
    auto it = std::find_if(sources.begin(), sources.end(), [&](const auto &s) { return s->name() == name; });
    if (it == sources.end()) {
        std::cerr << "Unknown point source '" << name << "', available:";
        for (const auto &s : sources) {
            std::cerr << " " << s->name();
        }
        std::cerr << std::endl;
        return 1;
    }
    point_cloud::PointSource &source = **it;
    if (!source.start()) {
        std::cerr << "Failed to start point source " << name << std::endl;
        return 1;
    }
    std::cout << "Capturing point clouds from " << name << " (Press Ctrl+C to exit)" << std::endl;

    // Main loop: the source sets the pace, a simulation by its frame rate, a sensor when a revolution is completed
    while (gRun) {
        if (const point_cloud::Frame *frame = source.next_frame(100ms)) {
            Capture(*frame);
            A2lFinalize(); // XCP: Finalize the A2L file after the first capture, to make it available without a tool connected, later calls do nothing
        }
    }

    std::cout << "\nExiting ..." << std::endl;
    source.stop();

    XcpDisconnect();        // Force disconnect the XCP client
    A2lFinalize();          // Finalize A2L generation, if not done yet
    XcpEthServerShutdown(); // Stop the XCP server
    return 0;
}
