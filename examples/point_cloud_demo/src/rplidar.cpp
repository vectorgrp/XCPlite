// rplidar.cpp - Slamtec RPLIDAR A2 2D laser scanner on a serial port (Linux only)

#include "rplidar.hpp"

#include <algorithm> // for std::max
#include <cmath>     // for std::cos, std::sin
#include <cstring>   // for std::strerror
#include <iomanip>   // for std::hex, std::setw
#include <iostream>  // for std::cout, std::cerr
#include <iterator>  // for std::size
#include <thread>    // for std::this_thread::sleep_for
#include <utility>   // for std::move

#include <asm/termbits.h> // for termios2, BOTHER (arbitrary baud rates)
#include <cerrno>         // for errno
#include <fcntl.h>        // for open
#include <poll.h>         // for poll
#include <sys/ioctl.h>    // for ioctl
#include <unistd.h>       // for read, write, close

#include <a2l.hpp> // for A2L typedef registration

namespace point_cloud {

using namespace std::chrono_literals;

namespace {

constexpr double kPi = 3.14159265358979323846;

// Default parameter values
constexpr RplidarParamsT kDefaultParams = {
    .motor_pwm = 660,
    .scan_mode = 255,
    .min_quality = 1,
    .min_range = 0.15,
    .max_range = 16.0,
    .yaw_offset = 0.0,
    .height = 0.0,
};

// Requests
constexpr uint8_t kSyncByte = 0xA5;
constexpr uint8_t kCmdStop = 0x25;
constexpr uint8_t kCmdScan = 0x20;
constexpr uint8_t kCmdExpressScan = 0x82;
constexpr uint8_t kCmdGetInfo = 0x50;
constexpr uint8_t kCmdGetHealth = 0x52;
constexpr uint8_t kCmdGetConfig = 0x84;
constexpr uint8_t kCmdSetMotorPwm = 0xF0;
constexpr uint8_t kCmdGetAccBoardFlag = 0xFF;

// Configuration entries (GET_LIDAR_CONF)
constexpr uint32_t kConfScanModeCount = 0x70;
constexpr uint32_t kConfScanModeUsPerSample = 0x71;
constexpr uint32_t kConfScanModeMaxDistance = 0x74;
constexpr uint32_t kConfScanModeAnswerType = 0x75;
constexpr uint32_t kConfScanModeTypical = 0x7C;
constexpr uint32_t kConfScanModeName = 0x7F;

// Response descriptor: 0xA5 0x5A, 30 bit length and 2 bit send mode (0 = single, 1 = continuous), type
constexpr uint8_t kSyncByte2 = 0x5A;
constexpr size_t kDescriptorSize = 7;
constexpr uint8_t kTypeInfo = 0x04;
constexpr uint8_t kTypeHealth = 0x06;
constexpr uint8_t kTypeConfig = 0x20;
constexpr uint8_t kTypeAccBoardFlag = 0xFF;

// Answer types of the scan modes: packet formats
constexpr uint8_t kTypeStandard = 0x81;     // 5 byte sample
constexpr uint8_t kTypeCapsule = 0x82;      // 84 byte capsule with 16 cabins of 2 samples
constexpr uint8_t kTypeUltraCapsule = 0x84; // 132 byte capsule with 32 cabins of 3 samples
constexpr size_t kStandardSize = 5;
constexpr size_t kCapsuleSize = 84;
constexpr size_t kUltraCapsuleSize = 132;

constexpr uint8_t kCapsuleQuality = 47; // Capsules have no quality, the Slamtec SDK reports 47 for a valid distance
constexpr uint8_t kTypicalScanMode = 255;

constexpr size_t kMaxPointsPerRevolution = 8192;

// Baud rates of the A2 models: A2M8 and older 115200, A2M12 256000
constexpr uint32_t kBaudRates[] = {115200, 256000};

uint32_t Le32(const uint8_t *p) { return p[0] | p[1] << 8 | p[2] << 16 | static_cast<uint32_t>(p[3]) << 24; }

// Start angle of a capsule in 1/256 deg, the start flag is bit 15
int CapsuleStartAngle(const uint8_t *capsule) { return ((capsule[2] | capsule[3] << 8) & 0x7FFF) << 2; }
bool CapsuleStartFlag(const uint8_t *capsule) { return (capsule[3] & 0x80) != 0; }

// Variable bit scale decoding of the 12 bit major distance of an ultra capsule cabin (Slamtec SDK)
uint32_t VarBitScaleDecode(uint32_t scaled, uint32_t &scale_level) {
    constexpr uint32_t kScaledBase[] = {3328, 1792, 1280, 512, 0};
    constexpr uint32_t kScaleLevel[] = {4, 3, 2, 1, 0};
    constexpr uint32_t kTargetBase[] = {1 << 14, 1 << 12, 1 << 11, 1 << 9, 0};
    for (size_t i = 0; i < std::size(kScaledBase); i++) {
        if (scaled >= kScaledBase[i]) {
            scale_level = kScaleLevel[i];
            return kTargetBase[i] + ((scaled - kScaledBase[i]) << scale_level);
        }
    }
    return 0;
}

// Normalize an angle in 1/64 deg to 0..360 deg
int NormalizeAngleQ6(int angle_q6) {
    if (angle_q6 < 0) {
        angle_q6 += 360 << 6;
    }
    if (angle_q6 >= 360 << 6) {
        angle_q6 -= 360 << 6;
    }
    return angle_q6;
}

// The sample at angle_q16 with the increment inc_q16 is the first one of a new revolution, if the next angle wraps around 360 deg
bool IsRevolutionStart(int angle_q16, int inc_q16) { return ((angle_q16 + inc_q16) % (360 << 16)) < inc_q16; }

} // namespace

//-----------------------------------------------------------------------------------------------------

Rplidar::Rplidar(std::string device) : params_("RplidarParams", &kDefaultParams), device_(std::move(device)) {

    // XCP: Register the parameter typedef and create the calibration segment instance
    if (A2lOnce()) {
        A2lTypedefBegin(RplidarParamsT, &kDefaultParams, "Parameters of the RPLIDAR scanner");
        A2lTypedefParameterComponent(motor_pwm, "Motor speed as PWM duty cycle", "", 0, 1023);
        A2lTypedefParameterComponent(scan_mode, "Scan mode id, 255 = typical mode of the scanner", "", 0, 255);
        A2lTypedefParameterComponent(min_quality, "Samples with lower quality are dropped", "", 0, 63);
        A2lTypedefParameterComponent(min_range, "Minimum range", "m", 0.0, 10.0);
        A2lTypedefParameterComponent(max_range, "Maximum range", "m", 0.1, 40.0);
        A2lTypedefParameterComponent(yaw_offset, "Rotation of the scanner around z", "deg", -180.0, 180.0);
        A2lTypedefParameterComponent(height, "z coordinate of the points, the mounting height", "m", -10.0, 10.0);
        A2lTypedefEnd();
    }
    params_.CreateA2lTypedefInstance("RplidarParamsT", "Parameters of the RPLIDAR scanner");

    scan_.points.reserve(kMaxPointsPerRevolution);
    frame_.points.reserve(kMaxPointsPerRevolution);
}

Rplidar::~Rplidar() { stop(); }

//-----------------------------------------------------------------------------------------------------
// Serial port and requests

bool Rplidar::open_port(uint32_t baudrate) {
    close_port();
    fd_ = open(device_.c_str(), O_RDWR | O_NOCTTY | O_NONBLOCK);
    if (fd_ < 0) {
        std::cerr << "rplidar: Can not open " << device_ << ": " << std::strerror(errno) << std::endl;
        return false;
    }

    // Raw mode, 8N1, any baud rate (termios2)
    // No HUPCL: closing the port would clear DTR, which enables the motor
    termios2 tio{};
    if (ioctl(fd_, TCGETS2, &tio) != 0) {
        std::cerr << "rplidar: " << device_ << " is not a serial port: " << std::strerror(errno) << std::endl;
        close_port();
        return false;
    }
    tio.c_cflag &= ~static_cast<tcflag_t>(CBAUD | (CBAUD << IBSHIFT) | CSIZE | PARENB | CSTOPB | CRTSCTS | HUPCL);
    tio.c_cflag |= BOTHER | (BOTHER << IBSHIFT) | CS8 | CLOCAL | CREAD;
    tio.c_iflag = 0;
    tio.c_oflag = 0;
    tio.c_lflag = 0;
    tio.c_cc[VMIN] = 0;
    tio.c_cc[VTIME] = 0;
    tio.c_ispeed = baudrate;
    tio.c_ospeed = baudrate;
    if (ioctl(fd_, TCSETS2, &tio) != 0) {
        std::cerr << "rplidar: Can not set " << baudrate << " baud: " << std::strerror(errno) << std::endl;
        close_port();
        return false;
    }
    ioctl(fd_, TCFLSH, TCIOFLUSH);
    return true;
}

void Rplidar::close_port() {
    if (fd_ >= 0) {
        close(fd_);
        fd_ = -1;
    }
}

bool Rplidar::send_request(uint8_t command, const std::vector<uint8_t> &payload) {
    std::vector<uint8_t> request = {kSyncByte, command};
    if (!payload.empty()) {
        request.push_back(static_cast<uint8_t>(payload.size()));
        request.insert(request.end(), payload.begin(), payload.end());
        uint8_t checksum = 0;
        for (uint8_t b : request) {
            checksum ^= b;
        }
        request.push_back(checksum);
    }
    return write(fd_, request.data(), request.size()) == static_cast<ssize_t>(request.size());
}

bool Rplidar::read_bytes(uint8_t *buffer, size_t size, std::chrono::milliseconds timeout) {
    const auto deadline = std::chrono::steady_clock::now() + timeout;
    size_t count = 0;
    while (count < size) {
        const auto remaining = std::chrono::duration_cast<std::chrono::milliseconds>(deadline - std::chrono::steady_clock::now());
        pollfd pfd{fd_, POLLIN, 0};
        if (remaining.count() <= 0 || poll(&pfd, 1, static_cast<int>(remaining.count())) <= 0) {
            return false;
        }
        const ssize_t n = read(fd_, buffer + count, size - count);
        if (n < 0 && errno != EAGAIN) {
            return false;
        }
        count += static_cast<size_t>(std::max<ssize_t>(n, 0));
    }
    return true;
}

// Send a request and read the response descriptor of the given type
// Returns the response data of a single response, an empty vector for a continuous response (scan), nullopt on error
std::optional<std::vector<uint8_t>> Rplidar::request(uint8_t command, const std::vector<uint8_t> &payload, uint8_t type, std::chrono::milliseconds timeout) {
    uint8_t d[kDescriptorSize];
    if (!send_request(command, payload) || !read_bytes(d, sizeof(d), timeout) || d[0] != kSyncByte || d[1] != kSyncByte2 || d[6] != type) {
        return std::nullopt;
    }
    const uint32_t length = Le32(&d[2]) & 0x3FFFFFFF;
    const bool continuous = (d[5] >> 6) != 0;
    std::vector<uint8_t> data(continuous ? 0 : length);
    if (!data.empty() && !read_bytes(data.data(), data.size(), timeout)) {
        return std::nullopt;
    }
    return data;
}

// Read a configuration entry, optionally of a scan mode, the response repeats the type in front of the data
std::optional<std::vector<uint8_t>> Rplidar::get_config(uint32_t type, std::optional<uint16_t> mode) {
    std::vector<uint8_t> payload = {static_cast<uint8_t>(type), static_cast<uint8_t>(type >> 8), static_cast<uint8_t>(type >> 16), static_cast<uint8_t>(type >> 24)};
    if (mode) {
        payload.push_back(static_cast<uint8_t>(*mode & 0xFF));
        payload.push_back(static_cast<uint8_t>(*mode >> 8));
    }
    auto data = request(kCmdGetConfig, payload, kTypeConfig, 200ms);
    if (!data || data->size() < 4 || Le32(data->data()) != type) {
        return std::nullopt;
    }
    data->erase(data->begin(), data->begin() + 4);
    return data;
}

// Read the scan modes, firmware without GET_LIDAR_CONF has only the standard scan mode
void Rplidar::query_scan_modes() {
    scan_modes_.clear();
    const auto count = get_config(kConfScanModeCount, std::nullopt);
    const auto typical = get_config(kConfScanModeTypical, std::nullopt);
    if (!count || count->size() < 2 || !typical || typical->size() < 2) {
        std::cout << "rplidar: Scan modes not available, standard scan" << std::endl;
        ioctl(fd_, TCFLSH, TCIFLUSH);
        return;
    }
    typical_scan_mode_ = (*typical)[0];
    for (uint16_t id = 0; id < ((*count)[0] | (*count)[1] << 8); id++) {
        const auto us = get_config(kConfScanModeUsPerSample, id);
        const auto distance = get_config(kConfScanModeMaxDistance, id);
        const auto answer = get_config(kConfScanModeAnswerType, id);
        const auto name = get_config(kConfScanModeName, id);
        if (!us || us->size() < 4 || !distance || distance->size() < 4 || !answer || answer->empty() || !name) {
            break;
        }
        ScanMode m{id, std::string(name->begin(), name->end()), 256.0e6 / Le32(us->data()), Le32(distance->data()) / 256.0, (*answer)[0]};
        m.name.erase(m.name.find_last_not_of('\0') + 1);
        std::cout << "rplidar: scan mode " << m.id << " " << std::left << std::setw(12) << m.name << std::right << std::setw(6) << static_cast<int>(m.samples_per_second)
                  << " samples/s, " << m.max_distance << " m, answer type 0x" << std::hex << static_cast<int>(m.answer_type) << std::dec
                  << (m.id == typical_scan_mode_ ? " (typical)" : "") << std::endl;
        scan_modes_.push_back(std::move(m));
    }
}

// Start a scan in the given scan mode (kTypicalScanMode = typical mode), restarts a running scan
bool Rplidar::start_scan(uint8_t mode) {
    scan_mode_request_ = mode;
    send_request(kCmdStop);
    std::this_thread::sleep_for(20ms);
    ioctl(fd_, TCFLSH, TCIFLUSH);

    // Select the scan mode, the standard mode without scan mode list
    ScanMode m{0, "Standard", 0.0, 0.0, kTypeStandard};
    if (!scan_modes_.empty()) {
        const uint8_t id = mode == kTypicalScanMode ? typical_scan_mode_ : mode;
        if (id >= scan_modes_.size()) {
            std::cerr << "rplidar: Unknown scan mode " << static_cast<int>(mode) << ", typical mode used" << std::endl;
            m = scan_modes_[typical_scan_mode_ % scan_modes_.size()];
        } else {
            m = scan_modes_[id];
        }
        if (m.answer_type != kTypeStandard && m.answer_type != kTypeCapsule && m.answer_type != kTypeUltraCapsule) {
            std::cerr << "rplidar: Answer type 0x" << std::hex << static_cast<int>(m.answer_type) << std::dec << " of scan mode " << m.name << " not supported, standard mode used"
                      << std::endl;
            m = scan_modes_[0];
        }
    }

    // The standard mode is started with SCAN, the others with EXPRESS_SCAN and the scan mode id
    const bool ok = m.answer_type == kTypeStandard ? request(kCmdScan, {}, kTypeStandard, 1000ms).has_value()
                                                   : request(kCmdExpressScan, {static_cast<uint8_t>(m.id), 0, 0, 0, 0}, m.answer_type, 1000ms).has_value();
    if (!ok) {
        std::cerr << "rplidar: Scan mode " << m.name << " not started" << std::endl;
        return false;
    }
    std::cout << "rplidar: scan mode " << m.name << std::endl;
    answer_type_ = m.answer_type;
    packet_size_ = m.answer_type == kTypeStandard ? kStandardSize : m.answer_type == kTypeCapsule ? kCapsuleSize : kUltraCapsuleSize;
    prev_capsule_.clear();
    synchronized_ = false;
    rx_.clear();
    scan_.points.clear();
    return true;
}

// The motor is enabled by clearing the DTR line of the USB adapter (accessory board),
// adapters with motor control (accessory board flag) need the speed as PWM command in addition (e.g. A2M12)
// The adapter accepts commands only with DTR cleared, so the PWM command is sent before DTR is set
void Rplidar::set_motor(bool on, uint16_t pwm) {
    int dtr = TIOCM_DTR;
    if (on) {
        ioctl(fd_, TIOCMBIC, &dtr);
    }
    if (motor_control_) {
        const uint16_t value = on ? pwm : 0;
        send_request(kCmdSetMotorPwm, {static_cast<uint8_t>(value & 0xFF), static_cast<uint8_t>(value >> 8)});
        ioctl(fd_, TCSBRK, 1); // Wait until sent
    }
    if (!on) {
        ioctl(fd_, TIOCMBIS, &dtr);
    }
    motor_pwm_ = pwm;
}

//-----------------------------------------------------------------------------------------------------

bool Rplidar::start() {

    // Find the baud rate and read the device info
    std::optional<std::vector<uint8_t>> info;
    for (uint32_t baudrate : kBaudRates) {
        if (!open_port(baudrate)) {
            return false;
        }
        send_request(kCmdStop);
        std::this_thread::sleep_for(20ms);
        ioctl(fd_, TCFLSH, TCIFLUSH);
        info = request(kCmdGetInfo, {}, kTypeInfo, 500ms);
        if (info && info->size() >= 20) {
            std::cout << "rplidar: " << device_ << " " << baudrate << " baud" << std::endl;
            break;
        }
        info.reset();
    }
    if (!info) {
        std::cerr << "rplidar: No response from " << device_ << std::endl;
        close_port();
        return false;
    }
    const auto &i = *info;
    std::cout << "rplidar: model 0x" << std::hex << static_cast<int>(i[0]) << std::dec << ", firmware " << static_cast<int>(i[2]) << "." << std::setw(2) << std::setfill('0')
              << static_cast<int>(i[1]) << std::setfill(' ') << ", hardware " << static_cast<int>(i[3]) << ", serial ";
    for (size_t k = 4; k < 20; k++) {
        std::cout << std::hex << std::setw(2) << std::setfill('0') << static_cast<int>(i[k]);
    }
    std::cout << std::dec << std::setfill(' ') << std::endl;

    // Health
    const auto health = request(kCmdGetHealth, {}, kTypeHealth, 500ms);
    if (!health || health->size() < 3) {
        std::cerr << "rplidar: No health information" << std::endl;
        close_port();
        return false;
    }
    if ((*health)[0] != 0) {
        std::cerr << "rplidar: Health status " << static_cast<int>((*health)[0]) << ", error code " << ((*health)[1] | (*health)[2] << 8) << std::endl;
        if ((*health)[0] == 2) {
            close_port();
            return false;
        }
    }

    // Motor control support of the adapter, the adapter answers only with DTR cleared
    int dtr = TIOCM_DTR;
    ioctl(fd_, TIOCMBIC, &dtr);
    const auto flag = request(kCmdGetAccBoardFlag, {0, 0, 0, 0}, kTypeAccBoardFlag, 500ms);
    motor_control_ = flag && !flag->empty() && ((*flag)[0] & 0x01) != 0;
    ioctl(fd_, TCFLSH, TCIFLUSH);
    std::cout << "rplidar: motor control " << (motor_control_ ? "with PWM" : "with DTR") << std::endl;

    // Scan modes, start the motor and the scan
    query_scan_modes();
    const RplidarParamsT p = *params_.lock();
    set_motor(true, p.motor_pwm);
    if (!start_scan(p.scan_mode)) {
        stop();
        return false;
    }
    return true;
}

void Rplidar::stop() {
    if (fd_ < 0) {
        return;
    }
    send_request(kCmdStop);
    std::this_thread::sleep_for(20ms);
    set_motor(false, 0);
    close_port();
}

//-----------------------------------------------------------------------------------------------------
// Decoding

bool Rplidar::is_valid_packet(const uint8_t *b) const {
    if (answer_type_ == kTypeStandard) {
        return ((b[0] ^ (b[0] >> 1)) & 0x01) != 0 && (b[1] & 0x01) != 0; // Start flag and inverted start flag, check bit
    }
    // Capsule: sync nibbles 0xA and 0x5, checksum of the bytes after the first 2
    if ((b[0] >> 4) != 0xA || (b[1] >> 4) != 0x5) {
        return false;
    }
    uint8_t checksum = 0;
    for (size_t k = 2; k < packet_size_; k++) {
        checksum ^= b[k];
    }
    return checksum == ((b[0] & 0x0F) | (b[1] & 0x0F) << 4);
}

// Decode a packet into the revolution in progress, returns true, if a revolution was completed
bool Rplidar::decode_packet(const uint8_t *b, const RplidarParamsT &p) {

    // Standard sample
    // Byte 0: bit 0 start flag, bit 1 inverted start flag, bits 2..7 quality
    // Byte 1: bit 0 check bit (1), bits 1..7 angle bits 0..6
    // Byte 2: angle bits 7..14, the angle is in 1/64 deg, clockwise seen from above
    // Byte 3, 4: distance in 1/4 mm, 0 = no measurement
    if (answer_type_ == kTypeStandard) {
        const double angle = static_cast<double>((b[1] >> 1) | (b[2] << 7)) / 64.0;
        const double distance = static_cast<double>(b[3] | (b[4] << 8)) / 4000.0;
        return add_sample(angle, distance, static_cast<uint8_t>(b[0] >> 2), (b[0] & 0x01) != 0, p);
    }

    // Capsules: the samples of a capsule are between its start angle and the start angle of the next capsule,
    // so a capsule is decoded, when the next one has been received
    // The start flag marks the first capsule after the start of the scan
    if (CapsuleStartFlag(b)) {
        prev_capsule_.clear();
    }
    bool completed = false;
    if (!prev_capsule_.empty()) {
        completed = answer_type_ == kTypeCapsule ? decode_capsule(b, p) : decode_ultra_capsule(b, p);
    }
    prev_capsule_.assign(b, b + packet_size_);
    return completed;
}

// Capsule (express scan): 16 cabins of 5 bytes with 2 samples each
// Cabin: 16 bit distance 1 and 16 bit distance 2 in 1/4 mm, the lower 2 bits are bits 4..5 of the angle compensations,
// 8 bit angle compensation bits 0..3 of sample 1 and 2, in 1/8 deg
bool Rplidar::decode_capsule(const uint8_t *next, const RplidarParamsT &p) {
    const uint8_t *capsule = prev_capsule_.data();
    const int start_q8 = CapsuleStartAngle(capsule);
    const int next_q8 = CapsuleStartAngle(next);
    const int diff_q8 = next_q8 - start_q8 + (start_q8 > next_q8 ? 360 << 8 : 0);
    const int inc_q16 = diff_q8 << 3; // 32 samples
    int angle_q16 = start_q8 << 8;

    bool completed = false;
    for (size_t pos = 0; pos < 16; pos++) {
        const uint8_t *cabin = capsule + 4 + pos * 5;
        const int distance_angle[2] = {cabin[0] | cabin[1] << 8, cabin[2] | cabin[3] << 8};
        const int offset_q3[2] = {(cabin[4] & 0x0F) | (distance_angle[0] & 0x03) << 4, (cabin[4] >> 4) | (distance_angle[1] & 0x03) << 4};
        for (int k = 0; k < 2; k++) {
            const int distance_q2 = distance_angle[k] & 0xFFFC;
            const int angle_q6 = NormalizeAngleQ6((angle_q16 - (offset_q3[k] << 13)) >> 10);
            const bool start = IsRevolutionStart(angle_q16, inc_q16);
            angle_q16 += inc_q16;
            completed |= add_sample(angle_q6 / 64.0, distance_q2 / 4000.0, distance_q2 != 0 ? kCapsuleQuality : 0, start, p);
        }
    }
    return completed;
}

// Ultra capsule (boost, sensitivity, stability scan modes): 32 cabins of 32 bits with 3 samples each
// Cabin: bits 0..11 major distance (variable bit scale), bits 12..21 and 22..31 signed predictions of the 2 following
// samples, relative to the major distances of this and the next cabin, 0x1FF or -512 = no measurement
// The angle compensation depends on the distance (Slamtec SDK)
bool Rplidar::decode_ultra_capsule(const uint8_t *next, const RplidarParamsT &p) {
    const uint8_t *capsule = prev_capsule_.data();
    const int start_q8 = CapsuleStartAngle(capsule);
    const int next_q8 = CapsuleStartAngle(next);
    const int diff_q8 = next_q8 - start_q8 + (start_q8 > next_q8 ? 360 << 8 : 0);
    const int inc_q16 = (diff_q8 << 3) / 3; // 96 samples
    int angle_q16 = start_q8 << 8;

    bool completed = false;
    for (size_t pos = 0; pos < 32; pos++) {
        const uint32_t combined = Le32(capsule + 4 + pos * 4);
        const uint32_t next_combined = pos == 31 ? Le32(next + 4) : Le32(capsule + 4 + (pos + 1) * 4);
        const int predict1 = static_cast<int32_t>(combined << 10) >> 22;
        const int predict2 = static_cast<int32_t>(combined) >> 22;
        uint32_t level1 = 0;
        uint32_t level2 = 0;
        const int major = static_cast<int>(VarBitScaleDecode(combined & 0xFFF, level1));
        const int major2 = static_cast<int>(VarBitScaleDecode(next_combined & 0xFFF, level2));
        int base1 = major;
        if (major == 0 && major2 != 0) {
            base1 = major2;
            level1 = level2;
        }
        auto predicted = [](int predict, uint32_t level, int base) { return (predict == 0x1FF || predict == -512) ? 0 : predict * (1 << level) + base; };
        const int distance_mm[3] = {major, predicted(predict1, level1, base1), predicted(predict2, level2, major2)};

        for (int k = 0; k < 3; k++) {
            const int distance_q2 = std::max(distance_mm[k], 0) << 2;
            const bool start = IsRevolutionStart(angle_q16, inc_q16);
            int offset_q16 = static_cast<int>(7.5 * kPi * (1 << 16) / 180.0); // Angle compensation in rad
            if (distance_q2 >= 50 * 4) {
                const int k1 = 98361;
                const int k2 = k1 / distance_q2;
                offset_q16 = static_cast<int>(8 * kPi * (1 << 16) / 180) - (k2 << 6) - (k2 * k2 * k2) / 98304;
            }
            const int angle_q6 = NormalizeAngleQ6((angle_q16 - static_cast<int>(offset_q16 * 180 / kPi)) >> 10);
            angle_q16 += inc_q16;
            completed |= add_sample(angle_q6 / 64.0, distance_q2 / 4000.0, distance_q2 != 0 ? kCapsuleQuality : 0, start, p);
        }
    }
    return completed;
}

// Add a sample to the revolution in progress, returns true, if the sample started a new revolution and the previous one is complete
bool Rplidar::add_sample(double angle, double distance, uint8_t quality, bool start, const RplidarParamsT &p) {
    bool completed = false;
    if (start) {
        if (synchronized_) {
            frame_.points.swap(scan_.points);
            frame_.timestamp = ApplXcpGetClock64();
            completed = true;
        }
        synchronized_ = true;
        scan_.points.clear();
    }
    if (synchronized_ && distance > 0.0 && distance >= p.min_range && distance <= p.max_range && quality >= p.min_quality && scan_.points.size() < kMaxPointsPerRevolution) {
        // Counterclockwise in the sensor coordinate system (x forward, y left, z up)
        const double phi = -(angle + p.yaw_offset) * kPi / 180.0;
        scan_.points.push_back(
            {static_cast<float>(distance * std::cos(phi)), static_cast<float>(distance * std::sin(phi)), static_cast<float>(p.height), static_cast<float>(quality)});
    }
    return completed;
}

const Frame *Rplidar::next_frame(std::chrono::milliseconds timeout) {

    if (fd_ < 0) {
        return nullptr;
    }

    // XCP: Consistent copy of the parameters, apply changes of motor speed and scan mode
    const RplidarParamsT p = *params_.lock();
    if (motor_control_ && p.motor_pwm != motor_pwm_) {
        set_motor(true, p.motor_pwm);
    }
    if (p.scan_mode != scan_mode_request_ && !start_scan(p.scan_mode)) {
        return nullptr;
    }

    const auto deadline = std::chrono::steady_clock::now() + timeout;
    for (;;) {

        // Decode the received packets, resynchronize on invalid ones
        size_t pos = 0;
        bool completed = false;
        while (!completed && rx_.size() - pos >= packet_size_) {
            if (!is_valid_packet(&rx_[pos])) {
                prev_capsule_.clear();
                pos++;
                continue;
            }
            completed = decode_packet(&rx_[pos], p);
            pos += packet_size_;
        }
        rx_.erase(rx_.begin(), rx_.begin() + static_cast<std::ptrdiff_t>(pos));
        if (completed) {
            return &frame_;
        }

        // Receive
        const auto remaining = std::chrono::duration_cast<std::chrono::milliseconds>(deadline - std::chrono::steady_clock::now());
        pollfd pfd{fd_, POLLIN, 0};
        if (remaining.count() <= 0 || poll(&pfd, 1, static_cast<int>(remaining.count())) <= 0) {
            return nullptr;
        }
        uint8_t buffer[2048];
        const ssize_t n = read(fd_, buffer, sizeof(buffer));
        if (n < 0 && errno != EAGAIN) {
            std::cerr << "rplidar: Read error: " << std::strerror(errno) << std::endl;
            return nullptr;
        }
        if (n > 0) {
            rx_.insert(rx_.end(), buffer, buffer + n);
        }
    }
}

} // namespace point_cloud
