#pragma once

// bouncing_sim.hpp - Particles spawned at the origin, bouncing in a box, merging on collision and shrinking until their time to live is over

#include <cstdint> // for uintxx_t
#include <random>  // for std::mt19937
#include <vector>  // for std::vector

#include <xcplib.hpp> // for xcp::CalSeg

#include "point_source.hpp"

namespace point_cloud {

// Calibration parameters
struct BouncingSimParamsT {
    uint32_t max_points;    // Maximum number of particles
    double boundary;        // Half size of the box in m
    double min_radius;      // Minimum particle radius in m
    double max_radius;      // Maximum particle radius in m
    double min_velocity;    // Minimum particle velocity in m/s
    double max_velocity;    // Maximum particle velocity in m/s
    double ttl_min;         // Minimum time to live in s
    double ttl_max;         // Maximum time to live in s
    double gravity;         // Gravity in m/s²
    uint32_t cycle_time_us; // Simulation step in us
    double frame_rate;      // Frames per second
};

class BouncingSim final : public PointSource {
  public:
    BouncingSim();

    [[nodiscard]] std::string_view name() const override { return "bouncing"; }
    [[nodiscard]] const Frame *next_frame(std::chrono::milliseconds timeout) override;

  private:
    struct Vec3 {
        float x, y, z;
    };
    struct Particle {
        Vec3 pos;  // m
        Vec3 vel;  // m/s
        float r;   // radius in m, the intensity of the point
        float ttl; // remaining time to live in s
    };

    void step(const BouncingSimParamsT &p, float dt);
    void spawn(const BouncingSimParamsT &p);
    void merge_collisions();

    xcp::CalSeg<BouncingSimParamsT> params_; // XCP: Calibration parameters
    std::vector<Particle> particles_;
    std::mt19937 rng_;
    uint64_t sim_time_{0};   // XCP clock of the last simulation step
    uint64_t frame_time_{0}; // XCP clock of the last frame
    Frame frame_;
};

} // namespace point_cloud
