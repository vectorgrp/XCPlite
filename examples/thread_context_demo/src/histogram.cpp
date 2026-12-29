//-----------------------------------------------------------------------------------------------------
// Time histogram class metric for XCPlite

#include <cstdint> // for uintxx_t
#include <cstring> // for memset

// Include XCPlite/libxcplite C++ headers
#include "a2l.hpp"    // for A2l generation application programming interface
#include "xcplib.hpp" // for application programming interface

#include "histogram.hpp"

namespace histogram {

// Base address indices of the histogram instance event: 0 is the stack frame, 1 the instance, 2 the bins on the heap
constexpr uint8_t kBaseThis = 1;
constexpr uint8_t kBaseBins = 2;

Histogram::Histogram(const char *name, uint32_t bin_count, uint32_t bin_width_ns)
    : name_(name), bin_count_(bin_count), bin_width_ns_(bin_width_ns ? bin_width_ns : 1), bins_(new uint32_t[bin_count]()), event_id_(XCP_UNDEFINED_EVENT_ID) {

    if (!XcpIsActivated())
        return;

    event_id_ = XcpCreateEvent(name_, 0, 0);
    if (event_id_ == XCP_UNDEFINED_EVENT_ID)
        return;

    // Register the measurements relative to the instance and to the bins, the event provides both base addresses
    A2lLock();
    A2lSetRelativeAddrMode__i(event_id_, kBaseThis, (const uint8_t *)this);
    A2lCreateMeasurement_(name_, "count", A2lGetTypeId(count_), 1, &count_, nullptr, 0.0, 0.0, "Number of samples");
    A2lCreateMeasurement_(name_, "overflow", A2lGetTypeId(overflow_), 1, &overflow_, nullptr, 0.0, 0.0, "Number of samples beyond the last bin");
    A2lCreateMeasurement_(name_, "max_ns", A2lGetTypeId(max_ns_), 1, &max_ns_, "ns", 0.0, 4294967295.0, "Largest sample");
    A2lCreateMeasurement_(name_, "mean_ns", A2lGetTypeId(mean_ns_), 1, &mean_ns_, "ns", 0.0, 4294967295.0, "Mean of all samples");
    A2lCreateMeasurement_(name_, "bin_width_ns", A2lGetTypeId(bin_width_ns_), 1, &bin_width_ns_, "ns", 0.0, 4294967295.0, "Width of a bin");
    A2lSetRelativeAddrMode__i(event_id_, kBaseBins, (const uint8_t *)bins_);
    A2lCreateMeasurementArray_(name_, "bins", A2lGetTypeId(bins_[0]), (int)bin_count_, 1, bins_, nullptr, 0.0, 0.0,
                               "Bin counters, bin i counts samples in [i*bin_width_ns, (i+1)*bin_width_ns[");
    A2lUnlock();
}

Histogram::~Histogram() { delete[] bins_; }

void Histogram::AddSample(uint64_t time_ns) {
    uint64_t i = time_ns / bin_width_ns_;
    if (i < bin_count_) {
        bins_[i]++;
    } else {
        overflow_++;
    }
    count_++;
    sum_ns_ += time_ns;
    uint32_t t = time_ns > UINT32_MAX ? UINT32_MAX : (uint32_t)time_ns;
    if (t > max_ns_)
        max_ns_ = t;
}

void Histogram::Reset() {
    memset(bins_, 0, bin_count_ * sizeof(bins_[0]));
    count_ = 0;
    overflow_ = 0;
    max_ns_ = 0;
    mean_ns_ = 0;
    sum_ns_ = 0;
}

void Histogram::Publish() {
    mean_ns_ = count_ ? (double)sum_ns_ / (double)count_ : 0.0;
    if (event_id_ != XCP_UNDEFINED_EVENT_ID) {
        XcpEventExt_Var(event_id_, 3, xcp_get_frame_addr(), (const uint8_t *)this, (const uint8_t *)bins_);
    }
}

} // namespace histogram
