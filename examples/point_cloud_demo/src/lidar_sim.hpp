#pragma once

// lidar_sim.hpp - A rotating lidar scanner in a simulated room with static and moving objects
//
// rings = 1 is a 2D scanner like the RPLIDAR A2, more rings a 3D scanner like a 16 ring automotive lidar.
// Each column of a revolution is measured at its own time, so moving objects are skewed like with a real scanner.
// Rays without a hit within max_range give no point, so the number of points varies from revolution to revolution.

#include <cstdint> // for uintxx_t
#include <random>  // for std::mt19937

#include <xcplib.hpp> // for xcp::CalSeg

#include "point_source.hpp"

namespace point_cloud {

// Calibration parameters
struct LidarSimParamsT {
    uint16_t rings;       // Number of laser rings, 1 = 2D scanner
    uint16_t columns;     // Measurements per ring and revolution
    double rotation_rate; // Revolutions per second
    double fov_up;        // Elevation of the upper ring in deg
    double fov_down;      // Elevation of the lower ring in deg
    double min_range;     // Minimum range in m
    double max_range;     // Maximum range in m
    double range_noise;   // Standard deviation of the range noise in m
    double sensor_height; // Height of the sensor above ground in m
    double object_speed;  // Speed factor of the moving objects
};

class LidarSim final : public PointSource {
  public:
    LidarSim();

    [[nodiscard]] std::string_view name() const override { return "lidar_sim"; }
    [[nodiscard]] const Frame *next_frame(std::chrono::milliseconds timeout) override;

  private:
    void scan(const LidarSimParamsT &p, double start_time, double duration);

    xcp::CalSeg<LidarSimParamsT> params_; // XCP: Calibration parameters
    std::mt19937 rng_;
    uint64_t start_clock_{0}; // XCP clock of the simulation start
    uint64_t scan_clock_{0};  // XCP clock of the start of the next revolution
    Frame frame_;
};

} // namespace point_cloud
