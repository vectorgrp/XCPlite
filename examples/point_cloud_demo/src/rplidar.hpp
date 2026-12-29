#pragma once

// rplidar.hpp - Slamtec RPLIDAR A2 2D laser scanner on a serial port (Linux only)
//
// The scanner is connected with its USB adapter (CP210x USB to UART bridge, /dev/ttyUSB0).
// It is driven by the device: a frame is complete, when the scanner reports the start of a new revolution.
// Protocol: Slamtec "RPLIDAR Interface Protocol and Application Notes" and the decoding of the Slamtec rplidar_sdk.
// Scan modes: the scanner lists its modes (Standard, Express, Boost, Sensitivity, Stability), each with its sample rate
// and answer type: standard samples (5 bytes), capsules (84 bytes, 32 samples) or ultra capsules (132 bytes, 96 samples).

#include <cstdint>  // for uintxx_t
#include <optional> // for std::optional
#include <string>   // for std::string
#include <vector>   // for std::vector

#include <xcplib.hpp> // for xcp::CalSeg

#include "point_source.hpp"

namespace point_cloud {

// Calibration parameters
struct RplidarParamsT {
    uint16_t motor_pwm;  // Motor speed as PWM duty cycle 0..1023, if the adapter supports motor control
    uint8_t scan_mode;   // Scan mode id, 255 = the typical mode of the scanner
    uint8_t min_quality; // Samples with lower quality are dropped
    double min_range;    // Minimum range in m
    double max_range;    // Maximum range in m
    double yaw_offset;   // Rotation of the scanner around z in deg
    double height;       // z coordinate of the points, the mounting height in m
};

class Rplidar final : public PointSource {
  public:
    explicit Rplidar(std::string device);
    ~Rplidar() override;

    [[nodiscard]] std::string_view name() const override { return "rplidar"; }
    bool start() override;
    void stop() override;
    [[nodiscard]] const Frame *next_frame(std::chrono::milliseconds timeout) override;

  private:
    struct ScanMode {
        uint16_t id;
        std::string name;
        double samples_per_second;
        double max_distance; // m
        uint8_t answer_type; // Packet format
    };

    // Serial port and requests
    bool open_port(uint32_t baudrate);
    void close_port();
    bool send_request(uint8_t command, const std::vector<uint8_t> &payload = {});
    bool read_bytes(uint8_t *buffer, size_t size, std::chrono::milliseconds timeout);
    std::optional<std::vector<uint8_t>> request(uint8_t command, const std::vector<uint8_t> &payload, uint8_t type, std::chrono::milliseconds timeout);
    std::optional<std::vector<uint8_t>> get_config(uint32_t type, std::optional<uint16_t> mode);
    void query_scan_modes();
    bool start_scan(uint8_t mode);
    void set_motor(bool on, uint16_t pwm);

    // Decoding
    [[nodiscard]] bool is_valid_packet(const uint8_t *packet) const;
    bool decode_packet(const uint8_t *packet, const RplidarParamsT &p);
    bool decode_capsule(const uint8_t *capsule, const RplidarParamsT &p);
    bool decode_ultra_capsule(const uint8_t *capsule, const RplidarParamsT &p);
    bool add_sample(double angle, double distance, uint8_t quality, bool start, const RplidarParamsT &p);

    xcp::CalSeg<RplidarParamsT> params_; // XCP: Calibration parameters
    std::string device_;                 // Serial device
    int fd_{-1};                         // Serial port file descriptor
    bool motor_control_{false};          // Adapter supports the motor PWM command
    uint16_t motor_pwm_{0};              // Current motor PWM
    std::vector<ScanMode> scan_modes_;   // Scan modes of the scanner, empty if the firmware can not list them
    uint8_t typical_scan_mode_{0};       // Recommended scan mode of the scanner
    uint8_t scan_mode_request_{0};       // Scan mode parameter of the running scan
    uint8_t answer_type_{0};             // Packet format of the running scan
    size_t packet_size_{0};              // Packet size of the running scan
    std::vector<uint8_t> prev_capsule_;  // Previous capsule, decoded with the start angle of the next one
    bool synchronized_{false};           // Start of a revolution seen
    std::vector<uint8_t> rx_;            // Received bytes, not yet decoded
    Frame scan_;                         // Revolution in progress
    Frame frame_;                        // Last complete revolution
};

} // namespace point_cloud
