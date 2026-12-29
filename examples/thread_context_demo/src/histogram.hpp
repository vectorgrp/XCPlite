#pragma once

//-----------------------------------------------------------------------------------------------------
// Histogram class

/*
An instance of class Histogram counts time samples (e.g. latencies in ns) in bin_count linear bins of bin_width_ns each
It registers itself in the A2L file with its own event, named like the instance:
  <name>.bins          array of bin counters, bin i counts samples in [i*bin_width_ns, (i+1)*bin_width_ns[
  <name>.count         number of samples
  <name>.overflow      number of samples beyond the last bin, not counted in bins
  <name>.max_ns        largest sample
  <name>.mean_ns       mean of all samples, updated by Publish()
  <name>.bin_width_ns  width of a bin
Publish() triggers the event, the measurement data size is about bin_count*4 bytes per call
Not thread-safe: AddSample(), Reset() and Publish() must be called from the same thread, then every published snapshot is consistent
The data of one event must fit into one DAQ list (less than 252 ODTs, about 360 KByte with MTU 1500)
*/

#include <cstdint> // for uintxx_t

#include "xcplib.hpp" // for tXcpEventId

namespace histogram {

class Histogram {

  private:
    const char *name_;      // Instance name, A2L instance name prefix and event name
    uint32_t bin_count_;    // Number of bins
    uint32_t bin_width_ns_; // Width of a bin in ns
    uint32_t *bins_;        // Bin counters, heap allocated
    uint32_t count_{0};     // Number of samples
    uint32_t overflow_{0};  // Number of samples >= bin_count_*bin_width_ns_
    uint32_t max_ns_{0};    // Largest sample, saturated at UINT32_MAX
    double mean_ns_{0};     // Mean of all samples, updated by Publish()
    uint64_t sum_ns_{0};    // Sum of all samples, for mean_ns_

    tXcpEventId event_id_; // Event of this instance, triggered by Publish()

  public:
    // name must outlive the instance (string literal)
    Histogram(const char *name, uint32_t bin_count, uint32_t bin_width_ns);
    ~Histogram();

    // Count a sample
    void AddSample(uint64_t time_ns);

    // Clear all bins and statistics
    void Reset();

    // Update mean_ns and trigger the event of this instance
    void Publish();

    // Owns heap memory and an event
    Histogram(const Histogram &) = delete;
    Histogram &operator=(const Histogram &) = delete;
};

} // namespace histogram
