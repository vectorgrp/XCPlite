#pragma once

#include <cstddef> // for size_t
#include <cstdint> // for uintxx_t

// Number of signal generator instances
// The instances have the index 0..kSignalGeneratorCount-1 and the names SigGen0, SigGen1, ...
constexpr uint32_t kSignalGeneratorCount = 4;

// Size of the sample queue shared by all signal generators (in samples)
constexpr size_t kSampleQueueSize = 256;

// Sleeps in the spans which simulate work: spans of milliseconds and a moderate data rate
// Comment out for a performance test: the spans then show the real execution times, with up to several million samples per second
// #define OPTION_SIMULATE_WORK

// Option: Poll latency histogram
// Each publish sends kHistogramBins * 4 bytes, the publish period `histogram_period_us` sets the data rate
#define OPTION_LATENCY_HISTOGRAM
#ifdef OPTION_LATENCY_HISTOGRAM
constexpr uint32_t kHistogramBins = 256;
constexpr uint32_t kHistogramBinWidthNs = 25000; // 256*25=6400 us range
#endif
