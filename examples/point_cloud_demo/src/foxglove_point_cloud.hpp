#pragma once

// foxglove_point_cloud.hpp - A point cloud as foxglove::PointCloud message, a variable length object (VLSD, docs/VLSD.md)
//
// The message is CDR (XCDR1, little endian) serialized into a buffer with a 4 byte VLSD length in front,
// so it can be measured with A2L_MEAS_VLSD and decoded by xcpclient or CANape with the IDL below.

#include <algorithm>   // for std::min
#include <cassert>     // for assert
#include <cstddef>     // for size_t
#include <cstdint>     // for uintxx_t
#include <cstring>     // for memcpy, memset
#include <iterator>    // for std::size
#include <string_view> // for std::string_view
#include <type_traits> // for std::is_arithmetic_v

#include "point_source.hpp" // for Point, Frame

#if defined(__BYTE_ORDER__) && (__BYTE_ORDER__ != __ORDER_LITTLE_ENDIAN__)
#error "The CDR encoding is little endian"
#endif

namespace point_cloud {

// The IDL is the Foxglove schema (foxglove-sdk, schemas/omgidl/foxglove), flattened into one text, with classic IDL type names
constexpr const char kFoxglovePointCloudIdl[] = R"(module foxglove {
  struct Time { unsigned long sec; unsigned long nsec; };
  enum NumericType { UNKNOWN, UINT8, INT8, UINT16, INT16, UINT32, INT32, FLOAT32, FLOAT64, FLOAT16 };
  struct PackedElementField { string name; unsigned long offset; NumericType type; };
  struct Vector3 { double x; double y; double z; };
  struct Quaternion { double x; double y; double z; double w; };
  struct Pose { Vector3 position; Quaternion orientation; };
  struct PointCloud { Time timestamp; string frame_id; Pose pose; unsigned long point_stride; sequence<PackedElementField> fields; sequence<octet> data; };
};)";

// Minimal CDR writer (XCDR1, little endian), primitives are aligned to their size relative to the payload start
class CdrWriter {
  public:
    CdrWriter(uint8_t *buffer, size_t capacity) : buffer_(buffer), capacity_(capacity) {
        constexpr uint8_t kEncapsulationCdrLe[4] = {0x00, 0x01, 0x00, 0x00};
        write_bytes(kEncapsulationCdrLe, sizeof(kEncapsulationCdrLe));
    }

    template <typename T> void write(T value) {
        static_assert(std::is_arithmetic_v<T>, "CDR primitive expected");
        align(sizeof(T));
        write_bytes(&value, sizeof(T));
    }

    void write_string(std::string_view s) {
        write(static_cast<uint32_t>(s.size() + 1));
        write_bytes(s.data(), s.size());
        write(uint8_t{0});
    }

    void write_bytes(const void *data, size_t size) {
        assert(pos_ + size <= capacity_);
        std::memcpy(buffer_ + pos_, data, size);
        pos_ += size;
    }

    [[nodiscard]] size_t size() const { return pos_; }

  private:
    static constexpr size_t kEncapsulationSize = 4;

    void align(size_t alignment) {
        const size_t padding = (alignment - (pos_ - kEncapsulationSize) % alignment) % alignment;
        assert(pos_ + padding <= capacity_);
        std::memset(buffer_ + pos_, 0, padding);
        pos_ += padding;
    }

    uint8_t *buffer_;
    size_t capacity_;
    size_t pos_{0};
};

// foxglove::PointCloud with up to kMaxPoints points as VLSD object: 32 bit length, followed by the CDR serialized message
template <size_t kMaxPoints> struct FoxglovePointCloud {
    static constexpr size_t kMaxHeaderSize = 256; // CDR encapsulation and message fields in front of the point data

    uint32_t length{0};                                        // VLSD length: size of the CDR message
    uint8_t data[kMaxHeaderSize + kMaxPoints * sizeof(Point)]; // CDR message

    // Serialize a frame, points beyond kMaxPoints are dropped, returns the number of points serialized
    size_t set(const Frame &frame) {
        constexpr uint32_t kNumericTypeFloat32 = 7; // foxglove::NumericType::FLOAT32
        struct Field {
            std::string_view name;
            uint32_t offset;
        };
        constexpr Field kFields[] = {{"x", offsetof(Point, x)}, {"y", offsetof(Point, y)}, {"z", offsetof(Point, z)}, {"intensity", offsetof(Point, intensity)}};

        const size_t count = std::min(frame.points.size(), kMaxPoints);
        CdrWriter w(data, sizeof(data));
        w.write(static_cast<uint32_t>(frame.timestamp / kClockTicksPerSecond)); // timestamp: Time
        w.write(static_cast<uint32_t>(frame.timestamp % kClockTicksPerSecond * 1000000000ULL / kClockTicksPerSecond));
        w.write_string("xcp");                                 // frame_id
        for (double v : {0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0}) { // pose: position, orientation identity
            w.write(v);
        }
        w.write(static_cast<uint32_t>(sizeof(Point)));      // point_stride
        w.write(static_cast<uint32_t>(std::size(kFields))); // fields
        for (const auto &field : kFields) {
            w.write_string(field.name);
            w.write(field.offset);
            w.write(kNumericTypeFloat32);
        }
        w.write(static_cast<uint32_t>(count * sizeof(Point))); // data
        w.write_bytes(frame.points.data(), count * sizeof(Point));
        length = static_cast<uint32_t>(w.size());
        return count;
    }
};

} // namespace point_cloud
