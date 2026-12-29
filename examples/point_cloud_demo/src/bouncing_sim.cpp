// bouncing_sim.cpp - Particles spawned at the origin, bouncing in a box, merging on collision and shrinking until their time to live is over

#include "bouncing_sim.hpp"

#include <algorithm> // for std::remove_if, std::max
#include <cmath>     // for std::sqrt, std::fabs

#include <a2l.hpp> // for A2L typedef registration

namespace point_cloud {

namespace {

constexpr size_t kMaxParticles = 512;

// Default parameter values
constexpr BouncingSimParamsT kDefaultParams = {
    .max_points = 50,
    .boundary = 1.0,
    .min_radius = 0.02,
    .max_radius = 0.1,
    .min_velocity = 0.1,
    .max_velocity = 2.0,
    .ttl_min = 5.0,
    .ttl_max = 30.0,
    .gravity = 0.0,
    .cycle_time_us = 1000,
    .frame_rate = 50.0,
};

float Distance(float dx, float dy, float dz) { return std::sqrt(dx * dx + dy * dy + dz * dz); }

} // namespace

BouncingSim::BouncingSim() : params_("BouncingSimParams", &kDefaultParams), rng_(std::random_device{}()) {

    // XCP: Register the parameter typedef and create the calibration segment instance
    if (A2lOnce()) {
        A2lTypedefBegin(BouncingSimParamsT, &kDefaultParams, "Parameters of the bouncing particle simulation");
        A2lTypedefParameterComponent(max_points, "Maximum number of particles", "", 1, kMaxParticles);
        A2lTypedefParameterComponent(boundary, "Half size of the box", "m", 0.1, 100.0);
        A2lTypedefParameterComponent(min_radius, "Minimum particle radius", "m", 0.01, 1.0);
        A2lTypedefParameterComponent(max_radius, "Maximum particle radius", "m", 0.01, 1.0);
        A2lTypedefParameterComponent(min_velocity, "Minimum particle velocity", "m/s", 0.001, 10.0);
        A2lTypedefParameterComponent(max_velocity, "Maximum particle velocity", "m/s", 0.001, 10.0);
        A2lTypedefParameterComponent(ttl_min, "Minimum time to live", "s", 0.1, 60.0);
        A2lTypedefParameterComponent(ttl_max, "Maximum time to live", "s", 0.1, 60.0);
        A2lTypedefParameterComponent(gravity, "Gravity", "m/s²", 0.0, 100.0);
        A2lTypedefParameterComponent(cycle_time_us, "Simulation step", "us", 100, 100000);
        A2lTypedefParameterComponent(frame_rate, "Frames per second", "Hz", 1.0, 1000.0);
        A2lTypedefEnd();
    }
    params_.CreateA2lTypedefInstance("BouncingSimParamsT", "Parameters of the bouncing particle simulation");

    particles_.reserve(kMaxParticles);
    frame_.points.reserve(kMaxParticles);
}

const Frame *BouncingSim::next_frame(std::chrono::milliseconds timeout) {

    const BouncingSimParamsT p = *params_.lock(); // XCP: Consistent copy of the parameters for this frame

    if (frame_time_ == 0) {
        frame_time_ = sim_time_ = ApplXcpGetClock64();
    }
    const auto frame_period = static_cast<uint64_t>(static_cast<double>(kClockTicksPerSecond) / std::max(p.frame_rate, 1.0));
    if (!SleepUntil(frame_time_ + frame_period, timeout)) {
        return nullptr;
    }
    frame_time_ += frame_period;

    // Simulate up to the frame time, restart if the simulation is lagging more than a second (e.g. stopped in a debugger)
    const uint64_t step_period = static_cast<uint64_t>(std::max(p.cycle_time_us, 1U)) * (kClockTicksPerSecond / 1000000);
    if (frame_time_ - sim_time_ > kClockTicksPerSecond) {
        sim_time_ = frame_time_ - step_period;
    }
    while (sim_time_ + step_period <= frame_time_) {
        step(p, static_cast<float>(step_period) / static_cast<float>(kClockTicksPerSecond));
        sim_time_ += step_period;
    }

    frame_.timestamp = frame_time_;
    frame_.points.clear();
    for (const auto &particle : particles_) {
        frame_.points.push_back({particle.pos.x, particle.pos.y, particle.pos.z, particle.r});
    }
    return &frame_;
}

void BouncingSim::spawn(const BouncingSimParamsT &p) {

    if (particles_.size() >= std::min<size_t>(p.max_points, kMaxParticles)) {
        return;
    }

    // Spawn only if there is free space at the origin
    const auto max_radius = static_cast<float>(p.max_radius);
    for (const auto &particle : particles_) {
        if (Distance(particle.pos.x, particle.pos.y, particle.pos.z) < particle.r + max_radius) {
            return;
        }
    }

    auto uniform = [this](double min, double max) { return static_cast<float>(std::uniform_real_distribution<double>(min, std::max(min, max))(rng_)); };
    auto velocity = [&]() { return ((rng_() & 1) != 0 ? 1.0f : -1.0f) * uniform(p.min_velocity, p.max_velocity); };
    particles_.push_back(Particle{
        .pos = {0.0f, 0.0f, 0.0f},
        .vel = {velocity(), velocity(), velocity()},
        .r = uniform(p.min_radius, p.max_radius),
        .ttl = uniform(p.ttl_min, p.ttl_max),
    });
}

// The larger of two colliding particles absorbs the smaller one
void BouncingSim::merge_collisions() {
    for (size_t i = 0; i < particles_.size(); i++) {
        Particle &a = particles_[i];
        for (size_t j = i + 1; j < particles_.size() && a.ttl > 0.0f; j++) {
            Particle &b = particles_[j];
            if (b.ttl <= 0.0f || Distance(b.pos.x - a.pos.x, b.pos.y - a.pos.y, b.pos.z - a.pos.z) >= a.r + b.r) {
                continue;
            }
            Particle &big = (a.r >= b.r) ? a : b;
            Particle &small = (a.r >= b.r) ? b : a;
            big.r += small.r * 0.1f;
            big.vel = {(a.vel.x + b.vel.x) * 0.5f, (a.vel.y + b.vel.y) * 0.5f, (a.vel.z + b.vel.z) * 0.5f};
            small.ttl = 0.0f; // removed after the collision check
        }
    }
}

void BouncingSim::step(const BouncingSimParamsT &p, float dt) {

    const auto boundary = static_cast<float>(p.boundary);

    spawn(p);

    // Move, apply gravity and bounce at the box walls
    auto bounce = [boundary](float &pos, float &vel, float r) {
        if (pos < -boundary + r) {
            pos = -boundary + r;
            vel = std::fabs(vel);
        } else if (pos > boundary - r) {
            pos = boundary - r;
            vel = -std::fabs(vel);
        }
    };
    for (auto &particle : particles_) {
        particle.pos.x += particle.vel.x * dt;
        particle.pos.y += particle.vel.y * dt;
        particle.pos.z += particle.vel.z * dt;
        particle.vel.z -= static_cast<float>(p.gravity) * dt;
        bounce(particle.pos.x, particle.vel.x, particle.r);
        bounce(particle.pos.y, particle.vel.y, particle.r);
        bounce(particle.pos.z, particle.vel.z, particle.r);
    }

    merge_collisions();

    // Shrink with the remaining lifetime and remove expired particles
    for (auto &particle : particles_) {
        particle.ttl -= dt;
        if (particle.ttl > 0.0f) {
            particle.r *= particle.ttl / (particle.ttl + dt);
        }
    }
    particles_.erase(std::remove_if(particles_.begin(), particles_.end(), [](const Particle &particle) { return particle.ttl <= 0.0f; }), particles_.end());
}

} // namespace point_cloud
