// lidar_sim.cpp - A rotating lidar scanner in a simulated room with static and moving objects

#include "lidar_sim.hpp"

#include <algorithm> // for std::max, std::min, std::swap
#include <cmath>     // for std::sin, std::cos, std::sqrt, std::fmod, std::fabs
#include <limits>    // for std::numeric_limits

#include <a2l.hpp> // for A2L typedef registration

namespace point_cloud {

namespace {

constexpr size_t kReservedPoints = 16 * 1024;
constexpr double kPi = 3.14159265358979323846;
constexpr double kDegToRad = kPi / 180.0;

// Default parameter values: a 16 ring 3D scanner
constexpr LidarSimParamsT kDefaultParams = {
    .rings = 16,
    .columns = 720,
    .rotation_rate = 10.0,
    .fov_up = 15.0,
    .fov_down = -15.0,
    .min_range = 0.15,
    .max_range = 30.0,
    .range_noise = 0.01,
    .sensor_height = 1.0,
    .object_speed = 1.0,
};

//-----------------------------------------------------------------------------------------------------
// Geometry, world coordinates with the ground at z = 0 and the sensor above the origin

struct Vec3 {
    double x, y, z;
};

struct Hit {
    double t{std::numeric_limits<double>::infinity()}; // Distance along the ray
    Vec3 normal{0.0, 0.0, 0.0};                        // Surface normal
    double reflectivity{0.0};                          //
};

// Axis aligned box
struct Box {
    Vec3 min, max;
    double reflectivity;
};

// Vertical cylinder standing on the ground
struct Cylinder {
    double x, y, radius, height;
    double reflectivity;
};

// Ground plane
void Intersect(const Vec3 &o, const Vec3 &d, Hit &hit) {
    constexpr double kGroundReflectivity = 0.2;
    if (d.z < 0.0) {
        const double t = -o.z / d.z;
        if (t < hit.t) {
            hit = {t, {0.0, 0.0, 1.0}, kGroundReflectivity};
        }
    }
}

// Box seen from outside (slab method)
void Intersect(const Vec3 &o, const Vec3 &d, const Box &box, Hit &hit) {
    const double origin[3] = {o.x, o.y, o.z};
    const double dir[3] = {d.x, d.y, d.z};
    const double lo[3] = {box.min.x, box.min.y, box.min.z};
    const double hi[3] = {box.max.x, box.max.y, box.max.z};
    double t_near = -std::numeric_limits<double>::infinity();
    double t_far = std::numeric_limits<double>::infinity();
    int axis = 0;
    for (int i = 0; i < 3; i++) {
        if (std::fabs(dir[i]) < 1e-12) {
            if (origin[i] < lo[i] || origin[i] > hi[i]) {
                return;
            }
            continue;
        }
        double t1 = (lo[i] - origin[i]) / dir[i];
        double t2 = (hi[i] - origin[i]) / dir[i];
        if (t1 > t2) {
            std::swap(t1, t2);
        }
        if (t1 > t_near) {
            t_near = t1;
            axis = i;
        }
        t_far = std::min(t_far, t2);
    }
    if (t_near > t_far || t_near <= 0.0 || t_near >= hit.t) {
        return;
    }
    double n[3] = {0.0, 0.0, 0.0};
    n[axis] = dir[axis] > 0.0 ? -1.0 : 1.0;
    hit = {t_near, {n[0], n[1], n[2]}, box.reflectivity};
}

// Walls of a room seen from inside, the room has no ceiling
void IntersectWalls(const Vec3 &o, const Vec3 &d, const Box &room, Hit &hit) {
    const double tx = d.x > 0.0 ? (room.max.x - o.x) / d.x : d.x < 0.0 ? (room.min.x - o.x) / d.x : std::numeric_limits<double>::infinity();
    const double ty = d.y > 0.0 ? (room.max.y - o.y) / d.y : d.y < 0.0 ? (room.min.y - o.y) / d.y : std::numeric_limits<double>::infinity();
    const double t = std::min(tx, ty);
    const double z = o.z + t * d.z;
    if (t >= hit.t || z < room.min.z || z > room.max.z) {
        return;
    }
    const Vec3 normal = tx < ty ? Vec3{d.x > 0.0 ? -1.0 : 1.0, 0.0, 0.0} : Vec3{0.0, d.y > 0.0 ? -1.0 : 1.0, 0.0};
    hit = {t, normal, room.reflectivity};
}

// Cylinder mantle seen from outside
void Intersect(const Vec3 &o, const Vec3 &d, const Cylinder &c, Hit &hit) {
    const double dx = o.x - c.x;
    const double dy = o.y - c.y;
    const double a = d.x * d.x + d.y * d.y;
    if (a < 1e-12) {
        return;
    }
    const double b = 2.0 * (dx * d.x + dy * d.y);
    const double disc = b * b - 4.0 * a * (dx * dx + dy * dy - c.radius * c.radius);
    if (disc < 0.0) {
        return;
    }
    const double t = (-b - std::sqrt(disc)) / (2.0 * a);
    const double z = o.z + t * d.z;
    if (t <= 0.0 || t >= hit.t || z < 0.0 || z > c.height) {
        return;
    }
    hit = {t, {(dx + t * d.x) / c.radius, (dy + t * d.y) / c.radius, 0.0}, c.reflectivity};
}

//-----------------------------------------------------------------------------------------------------
// Scene

constexpr Box kRoom = {{-15.0, -8.0, 0.0}, {15.0, 8.0, 4.0}, 0.5};

constexpr Box kBoxes[] = {
    {{-11.0, -6.7, 0.0}, {-5.0, -4.3, 2.6}, 0.6}, // Container
    {{3.5, -5.5, 0.0}, {4.5, -4.5, 0.8}, 0.9},    // Crate
    {{8.0, -6.0, 0.0}, {10.0, -4.0, 1.2}, 0.7},   // Pallets
};

constexpr Cylinder kPillars[] = {
    {-5.0, 6.0, 0.3, 4.0, 0.4},
    {0.0, 6.5, 0.3, 4.0, 0.4},
    {6.0, 6.5, 0.3, 4.0, 0.4},
};

// Position on a path back and forth between a and b after the distance s
double PingPong(double s, double a, double b) {
    const double length = b - a;
    const double m = std::fmod(s, 2.0 * length);
    return a + (m < length ? m : 2.0 * length - m);
}

// The moving objects at time t
struct MovingObjects {
    Box car;
    Cylinder pedestrian;

    MovingObjects(double t, double speed) {
        const double car_x = PingPong(t * 5.0 * speed, -12.0, 12.0);
        car = {{car_x - 2.25, 2.1, 0.0}, {car_x + 2.25, 3.9, 1.5}, 1.0};
        pedestrian = {PingPong(t * 1.4 * speed, -6.0, 6.0), -2.0, 0.25, 1.8, 0.3};
    }
};

} // namespace

//-----------------------------------------------------------------------------------------------------

LidarSim::LidarSim() : params_("LidarSimParams", &kDefaultParams), rng_(std::random_device{}()) {

    // XCP: Register the parameter typedef and create the calibration segment instance
    if (A2lOnce()) {
        A2lTypedefBegin(LidarSimParamsT, &kDefaultParams, "Parameters of the lidar simulation");
        A2lTypedefParameterComponent(rings, "Number of laser rings, 1 = 2D scanner", "", 1, 64);
        A2lTypedefParameterComponent(columns, "Measurements per ring and revolution", "", 16, 4096);
        A2lTypedefParameterComponent(rotation_rate, "Revolutions per second", "Hz", 1.0, 50.0);
        A2lTypedefParameterComponent(fov_up, "Elevation of the upper ring", "deg", -90.0, 90.0);
        A2lTypedefParameterComponent(fov_down, "Elevation of the lower ring", "deg", -90.0, 90.0);
        A2lTypedefParameterComponent(min_range, "Minimum range", "m", 0.0, 10.0);
        A2lTypedefParameterComponent(max_range, "Maximum range", "m", 1.0, 200.0);
        A2lTypedefParameterComponent(range_noise, "Standard deviation of the range noise", "m", 0.0, 1.0);
        A2lTypedefParameterComponent(sensor_height, "Height of the sensor above ground", "m", 0.0, 3.9);
        A2lTypedefParameterComponent(object_speed, "Speed factor of the moving objects", "", 0.0, 10.0);
        A2lTypedefEnd();
    }
    params_.CreateA2lTypedefInstance("LidarSimParamsT", "Parameters of the lidar simulation");

    frame_.points.reserve(kReservedPoints);
}

const Frame *LidarSim::next_frame(std::chrono::milliseconds timeout) {

    const LidarSimParamsT p = *params_.lock(); // XCP: Consistent copy of the parameters for this revolution

    if (start_clock_ == 0) {
        start_clock_ = scan_clock_ = ApplXcpGetClock64();
    }
    const auto period = static_cast<uint64_t>(static_cast<double>(kClockTicksPerSecond) / std::max(p.rotation_rate, 0.1));

    // Wait until the revolution is completed
    if (!SleepUntil(scan_clock_ + period, timeout)) {
        return nullptr;
    }

    auto seconds = [](uint64_t ticks) { return static_cast<double>(ticks) / static_cast<double>(kClockTicksPerSecond); };
    scan(p, seconds(scan_clock_ - start_clock_), seconds(period));
    scan_clock_ += period;
    frame_.timestamp = scan_clock_; // End of the revolution, when the frame is complete

    // Restart if lagging more than a second (e.g. stopped in a debugger)
    if (ApplXcpGetClock64() - scan_clock_ > kClockTicksPerSecond) {
        scan_clock_ = ApplXcpGetClock64();
    }
    return &frame_;
}

// One revolution, the points are in the sensor coordinate system
void LidarSim::scan(const LidarSimParamsT &p, double start_time, double duration) {

    const Vec3 origin = {0.0, 0.0, p.sensor_height};
    const uint16_t rings = std::max<uint16_t>(p.rings, 1);
    const uint16_t columns = std::max<uint16_t>(p.columns, 1);
    std::normal_distribution<double> noise(0.0, std::max(p.range_noise, 1e-9));

    frame_.points.clear();
    for (uint16_t column = 0; column < columns; column++) {

        // Each column is measured at its own time
        const double fraction = static_cast<double>(column) / columns;
        const MovingObjects moving(start_time + fraction * duration, p.object_speed);
        const double azimuth = 2.0 * kPi * fraction;

        for (uint16_t ring = 0; ring < rings; ring++) {
            const double elevation = (rings == 1 ? (p.fov_up + p.fov_down) / 2.0 : p.fov_down + ring * (p.fov_up - p.fov_down) / (rings - 1)) * kDegToRad;
            const Vec3 d = {std::cos(elevation) * std::cos(azimuth), std::cos(elevation) * std::sin(azimuth), std::sin(elevation)};

            Hit hit;
            Intersect(origin, d, hit);
            IntersectWalls(origin, d, kRoom, hit);
            for (const auto &box : kBoxes) {
                Intersect(origin, d, box, hit);
            }
            for (const auto &pillar : kPillars) {
                Intersect(origin, d, pillar, hit);
            }
            Intersect(origin, d, moving.car, hit);
            Intersect(origin, d, moving.pedestrian, hit);

            const double range = hit.t + noise(rng_);
            if (range < p.min_range || range > p.max_range) {
                continue; // No return
            }

            // Intensity: reflectivity, weakened by the angle of incidence
            const double cos_incidence = std::fabs(d.x * hit.normal.x + d.y * hit.normal.y + d.z * hit.normal.z);
            frame_.points.push_back(
                {static_cast<float>(d.x * range), static_cast<float>(d.y * range), static_cast<float>(d.z * range), static_cast<float>(hit.reflectivity * cos_incidence)});
        }
    }
}

} // namespace point_cloud
