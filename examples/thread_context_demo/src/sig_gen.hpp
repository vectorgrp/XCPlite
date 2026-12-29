#pragma once

//-----------------------------------------------------------------------------------------------------
// Waveform signal generator class

/*
An instance of class SignalGenerator creates various waveforms, such as sine, square, triangle, sawtooth, or noise
Depending on calibration parameters ampl, phase, offset, period and the clip limits in struct SignalParametersT
All instances push their output samples to one shared SampleQueue, a sample carries the index of its instance
*/

#include <atomic>             // for std::atomic
#include <condition_variable> // for std::condition_variable
#include <cstddef>            // for size_t
#include <cstdint>            // for uintxx_t
#include <memory>             // for std::unique_ptr
#include <mutex>              // for std::mutex
#include <optional>           // for std::optional
#include <random>             // for std::mt19937
#include <thread>             // for thread

#include "xcplib.hpp" // for xcp::CalSeg, xcp::Context

#include "main.hpp"       // for OPTION_SIMULATE_WORK, OPTION_LATENCY_HISTOGRAM, OPTION_CONTEXT, OPTION_SPAN
#include "mpsc_queue.hpp" // for MpscQueue

#ifdef OPTION_LATENCY_HISTOGRAM
#include "histogram.hpp" // for histogram::Histogram
#endif

//-----------------------------------------------------------------------------------------------

inline void SimulateWork(uint32_t us) {
#ifdef OPTION_SIMULATE_WORK
    sleepUs(us); // from xcplib
#else
    (void)us;
#endif
}

//-----------------------------------------------------------------------------------------------

namespace signal_generator {

enum SignalTypeT : uint8_t {
    SINE = 0,          // Sine wave
    SQUARE = 1,        // Square wave
    TRIANGLE = 2,      // Triangle wave
    SAWTOOTH = 3,      // Sawtooth wave
    UNIFORM_NOISE = 4, // Uniformly distributed noise in [-1, +1], ignores period and phase
    GAUSSIAN_NOISE = 5 // Normally distributed noise with standard deviation 1/3 (99.7 % within [-1, +1]), ignores period and phase
};

// Signal parameters struct
struct SignalParametersT {
    double ampl;                              // Amplitude (in Volt)
    double phase;                             // Phase shift in radians (in Rad)
    double offset;                            // Offset (in Volt)
    double period;                            // Period of the signal (in Sec)
    double clip_min;                          // Lower output limit (in Volt)
    double clip_max;                          // Upper output limit (in Volt)
    uint32_t sample_time_us;                  // Task loop delay (Hz) raw in microseconds, physical value defines the sampling rate (1000000/sample_time_us in Hz) of the signal
    uint8_t /*enum SignalTypeT*/ signal_type; // Type of the signal (in enum SignalTypeT)
};

// @@@@ TODO: handle enums as integer types automatically

// Output sample
struct SampleT {
    double value;     // Signal value (in Volt)
    uint64_t time_ns; // Time of calculation, clockGetMonotonicNs() (in ns)
    uint32_t index;   // Index of the signal generator instance which calculated the sample
#ifdef OPTION_CONTEXT
    xcp::SpanLink link; // Span context of the producer span which calculated the sample, for the span link of the consumer
#endif
};

// Sample queue shared by all signal generator instances
// Multiple producers (the task threads of the instances), a single consumer (the thread which calls Poll())
// A sample is dropped when the queue is full
// The consumer may sleep in Wait() until the queue level reaches a limit, a producer wakes it up without blocking
class SampleQueue {

  private:
    MpscQueue<SampleT> queue_; // Output samples of all instances, written by the task threads, read by Poll()

    // Wake up of the consumer in Wait()
    std::mutex wake_mutex_;               // For wake_cv_, taken by the consumer only
    std::condition_variable wake_cv_;     // Notified by a producer when the queue level has reached wake_level_
    std::atomic<uint32_t> wake_level_{0}; // Queue level which wakes up the consumer, 0 = off, written by the consumer
    std::atomic<bool> waiting_{false};    // Set by the consumer while it waits, cleared by the producer which notifies

#ifdef OPTION_LATENCY_HISTOGRAM
    histogram::Histogram latency_histogram_; // Histogram of the poll latency of all samples, event 'PollLatency'
#endif

  public:
    explicit SampleQueue(size_t queue_size);

    // Add a sample, called by the signal generator task threads
    // Returns false when the queue is full, the sample is dropped
    // Wakes up the consumer in Wait() when the queue level has reached its wake level
    // Never blocks: the notify does not take the mutex, the waiting flag limits it to one notify per Wait()
    bool Push(const SampleT &sample) {
        bool ok = queue_.Push(sample);
        uint32_t wake_level = wake_level_.load(std::memory_order_relaxed);
        if (wake_level != 0 && queue_.Count() >= wake_level && waiting_.load(std::memory_order_relaxed) && waiting_.exchange(false)) {
            wake_cv_.notify_one();
        }
        return ok;
    }

    // Number of unread samples, a snapshot
    uint32_t Count() const { return queue_.Count(); }

    // Get the next sample from the queue, empty if there is no new one
    // Measures the poll latency of the sample (time from its calculation until now) and adds it to the latency histogram
    // May be called from any thread, but only from one thread at a time (single consumer)
    std::optional<SampleT> Poll();

    // Sleep until the queue level has reached wake_level or timeout_us has elapsed, to be called from the thread which polls
    // wake_level 0: sleep for timeout_us
    // Returns true when the queue level has reached wake_level
    // A notify between the level check and the begin of the sleep is lost (the producers do not take the mutex), the sleep then
    // ends with the timeout
    bool Wait(uint32_t timeout_us, uint32_t wake_level);

    // Discard all unread samples, to be called from the thread which polls
    void Clear() { queue_.Clear(); }

#ifdef OPTION_LATENCY_HISTOGRAM
    // Publish the poll latency histogram (trigger its event), optionally reset it afterwards
    // To be called from the thread which polls, each published histogram is then consistent
    void PublishLatencyHistogram();

    // Clear the poll latency histogram, to be called from the thread which polls
    void ResetLatencyHistogram() { latency_histogram_.Reset(); }
#endif
};

class SignalGenerator {

  private:
    xcp::CalSeg<SignalParametersT> signal_parameters_; // Wrapped signal parameters struct to enable XCP calibration access

#ifdef OPTION_CONTEXT
    xcp::Context context_; // XCP context of this instance, makes the instance known to context-aware instrumentation
#endif

    const uint32_t index_;             // Instance index, carried by the samples of this instance
    const char *instance_name_;        // Instance name
    std::thread *thread_;              // Thread for the signal generator task
    std::atomic<bool> running_{true};  // Exit flag for the worker thread, cleared in the destructor
    std::atomic<bool> run_{false};     // Run request, set by Start(), cleared by Stop()
    std::atomic<bool> active_{false};  // Set by the worker thread while it runs cycles, cleared when it has seen the stop request
    std::atomic<bool> started_{false}; // Set by the worker thread after its first cycle after Start()

    double value_{0};           // Current value, written and measured in the task thread only
    double normalized_time_{0}; // Current normalized time in [0.0..1.0[
    std::mt19937 rng_;          // Noise generator, seeded from the instance name: the same sequence in every run, used in the task thread only

    SampleQueue &queue_;    // Output samples, shared with the other instances
    uint32_t overflows_{0}; // Number of dropped samples, written in the task thread only (reset by Start() while stopped)

    void Task();
    double Clip(double input); // Clip input to the limits clip_min and clip_max of the calibration parameters

  public:
    // The signal generator is created stopped, its worker thread idles until Start()
    // index: the samples of this instance carry it, the consumer may use it as an array index
    // instance_name: name of the calibration segment and of the context of this instance, must outlive the instance
    // queue: the output samples are pushed to this queue, a new sample is dropped when the queue is full, must outlive the instance
    SignalGenerator(uint32_t index, const char *instance_name, const SignalParametersT *params, SampleQueue &queue);
    ~SignalGenerator();

    // Start the signal generator: resets the sample counter, the overflow counter and the time base of the waveform,
    // then returns after the first cycle
    // The shared queue is not cleared, it may still hold samples from before a Stop()
    // Does nothing when already running
    void Start();

    // Stop the signal generator: returns when the worker thread has finished its current cycle, it does not push anymore
    // Unread samples stay in the queue and can still be polled
    // Does nothing when already stopped
    void Stop();

    uint32_t index() const { return index_; }
};

} // namespace signal_generator