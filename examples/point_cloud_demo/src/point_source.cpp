// point_source.cpp - The list of available point sources and helpers

#include "point_source.hpp"

#include <algorithm> // for std::min

#include <xcplib.hpp> // for ApplXcpGetClock64, sleepUs

#include "bouncing_sim.hpp"
#include "lidar_sim.hpp"
#ifdef __linux__
#include "rplidar.hpp"
#endif

namespace point_cloud {

// To add a source, implement PointSource in its own file and add it here
std::vector<std::unique_ptr<PointSource>> CreatePointSources(const SourceOptions &options) {
    std::vector<std::unique_ptr<PointSource>> sources;
    sources.push_back(std::make_unique<LidarSim>());
    sources.push_back(std::make_unique<BouncingSim>());
#ifdef __linux__
    sources.push_back(std::make_unique<Rplidar>(options.device));
#else
    (void)options;
#endif
    return sources;
}

bool SleepUntil(uint64_t clock, std::chrono::milliseconds timeout) {
    constexpr uint64_t kTicksPerUs = kClockTicksPerSecond / 1000000;
    const uint64_t deadline = ApplXcpGetClock64() + static_cast<uint64_t>(timeout.count()) * 1000 * kTicksPerUs;
    for (;;) {
        const uint64_t now = ApplXcpGetClock64();
        if (now >= clock) {
            return true;
        }
        if (now >= deadline) {
            return false;
        }
        const uint64_t wait = std::min(clock, deadline) - now;
        sleepUs(static_cast<uint32_t>(std::min<uint64_t>(wait / kTicksPerUs + 1, 10000)));
    }
}

} // namespace point_cloud
