#pragma once

#include <cstddef> // for size_t
#include <cstdint> // for uintxx_t

// Number of signal generator instances
// The instances have the index 0..kSignalGeneratorCount-1 and the names SigGen0, SigGen1, ...
constexpr uint32_t kSignalGeneratorCount = 2;

// Size of the sample queue shared by all signal generators (in samples)
constexpr size_t kSampleQueueSize = 256;

// Context event, optional spans and span links
#ifdef OPTION_DAQ_CONTEXT_LIST // needs xcplib build with OPTION_DAQ_CONTEXT_LIST (xcplib_cfg.h)

// Use context aware events
#define OPTION_CONTEXT

// Create spans and span links
// #define OPTION_SPAN

#endif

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

// Without context support (OPTION_DAQ_CONTEXT_LIST in xcplib_cfg.h)
// The demo runs without contexts aware events and spans, all signal generators share the same event then
#ifndef OPTION_DAQ_CONTEXT_LIST
#define DaqSpan(name)
#define DaqContext(name)
#define DaqEventCtxVar DaqEventVar
#else
#ifndef OPTION_SPAN // spans disabled, only context aware event
#undef DaqSpan
#define DaqSpan(name)
#endif
#endif
