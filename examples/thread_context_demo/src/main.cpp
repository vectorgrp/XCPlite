// thread_context_demo XCPlite/libxcplite C++ example

#include <atomic>     // for std::atomic
#include <csignal>    // for signal(), SIGINT, SIGTERM
#include <cstdint>    // for uintxx_t
#include <cstdio>     // for perror, snprintf
#include <filesystem> // for std::filesystem::exists
#include <iostream>   // for std::cout
#include <memory>     // for std::unique_ptr
#include <thread>     // for std::thread

#ifdef __linux__
#include <sys/prctl.h> // for prctl(), PR_SET_TIMERSLACK
#endif

// Include XCPlite/libxcplite C++ headers
#include "a2l.hpp"    // for A2l generation application programming interface
#include "xcplib.hpp" // for application programming interface

#include "main.hpp"    // for kSignalGeneratorCount, OPTION_SIMULATE_WORK, OPTION_LATENCY_HISTOGRAM
#include "sig_gen.hpp" // for signal_generator::SignalGenerator

constexpr double kPi = 3.14159265358979323846;
constexpr double k2Pi = (kPi * 2);

// Signal handler for clean shutdown
static volatile bool running = true;
static void sig_handler(int) { running = false; }

// Sleep some time in us
// Not named sleep: on Linux this would conflict with sleep() of the C library
static void sleep_us(uint32_t us) {
    sleepUs(us); // from xcplib
}

// Timer slack of all threads on Linux (in ns)
// Linux may end each nanosleep up to the timer slack later, the default is 50us, which would make every short sleep of the demo last at least about 50us
// Threads inherit the timer slack of the thread that creates them, so it is set at the start of main(), before any thread is created
// 0 is not possible, prctl(PR_SET_TIMERSLACK, 0) resets the timer slack to the default
#ifdef __linux__
constexpr unsigned long kTimerSlackNs = 1;
#endif

//-----------------------------------------------------------------------------------------------------
// XCP

#include "build_number.h"
#define OPTION_PROJECT_VERSION "V2.5." BUILD_NUMBER // EPK version string

constexpr const char *OPTION_PROJECT_NAME = "thread_context_demo";
constexpr bool OPTION_USE_TCP = false;
constexpr uint8_t OPTION_SERVER_ADDR[] = {0, 0, 0, 0};
constexpr uint16_t OPTION_SERVER_PORT = 5555;
constexpr size_t OPTION_QUEUE_SIZE = (1024 * 4024); // 4 MByte transmit queue
constexpr int OPTION_LOG_LEVEL = 4;
constexpr uint8_t OPTION_XCP_MODE = (XCP_MODE_PERSISTENCE | XCP_MODE_LOCAL);
constexpr uint8_t OPTION_A2L_MODE = (A2L_MODE_WRITE_ONCE | A2L_MODE_FINALIZE_ON_CONNECT | A2L_MODE_AUTO_GROUPS);

// Notes on performance:
// With the default parameters the demo needs only a few % CPU time
// But it needs an much larger queue - depending on sampling rates, it may produce more that 1 million events per second
// The MTU of the default configuration is #define OPTION_MTU 1500, using jumbo frame will result in a significant performace boost !

void init_xcp() {

    // Set log level (1-error, 2-warning, 3-info, 4-show XCP commands)
    XcpSetLogLevel(OPTION_LOG_LEVEL);

    // Initialize the XCP singleton, activate XCP, must be called before starting the server
    // If XCP is not activated, the server will not start and all XCP instrumentation will be passive with minimal overhead
    if (!XcpInit(OPTION_PROJECT_NAME, OPTION_PROJECT_VERSION /* EPK version*/, OPTION_XCP_MODE)) {
        std::cerr << "Failed to initialize XCP" << std::endl;
        exit(1);
    }

    // Initialize the XCP Server
    if (!XcpEthServerInit(OPTION_SERVER_ADDR, OPTION_SERVER_PORT, OPTION_USE_TCP, OPTION_QUEUE_SIZE)) {
        std::cerr << "Failed to initialize XCP server" << std::endl;
        exit(1);
    }

    // Enable A2L generation
    // Set mode to write once to create stable A2L files, this also enables calibration segment persistence and freeze support
    if (!A2lInit(OPTION_SERVER_ADDR, OPTION_SERVER_PORT, OPTION_USE_TCP, OPTION_A2L_MODE)) {
        std::cerr << "Failed to initialize A2L generator" << std::endl;
        exit(1);
    }
}

void shutdown_xcp() {
    XcpDisconnect();        // Force disconnect the XCP client
    A2lFinalize();          // Finalize A2L generation, if not done yet
    XcpEthServerShutdown(); // Stop the XCP server
}

//-----------------------------------------------------------------------------------------------------

// Main loop parameters
struct MainloopParametersT {
    uint32_t idle_sleep_us;    // Maximum sleep time of the main loop, when there are no samples (in us)
    uint32_t queue_wake_level; // The main loop wakes up early when the sample queue holds this number of samples, 0 = off
#ifdef OPTION_LATENCY_HISTOGRAM
    uint32_t histogram_period_us; // Publish period of the poll latency histogram, 0 = every cycle of the main loop (in us)
    uint8_t histogram_reset;      // The histogram is reset once when this value is changed
#endif
};

int main() {

    std::cout << "\nXCP on Ethernet telemetry_demo C++ demo\n" << std::endl;
    signal(SIGINT, sig_handler);
    signal(SIGTERM, sig_handler);

#ifdef __linux__
    // Set the timer slack before init_xcp() and the signal generators create their threads
    if (prctl(PR_SET_TIMERSLACK, kTimerSlackNs, 0, 0, 0) != 0) {
        perror("prctl(PR_SET_TIMERSLACK)");
    }
#endif

    init_xcp();

    {

        // Enter the 'Main' context, it is the current context in the polling thread until the end
        DaqContext(Main);

        // The sample queue shared by all signal generators and the signal generator instances are created in the span initialize
        // and destroyed at the end of this block, the instances before the queue
        std::unique_ptr<signal_generator::SampleQueue> sample_queue;
        std::unique_ptr<signal_generator::SignalGenerator> signal_generators[kSignalGeneratorCount];

        // Sample queue, all signal generators push their samples to it, the main loop polls it
        // It measures the poll latency (time from the calculation of a sample until the main loop polls it) and owns the
        // poll latency histogram 'PollLatency' with its own event
        sample_queue = std::make_unique<signal_generator::SampleQueue>(kSampleQueueSize);

        // Create kSignalGeneratorCount instances SigGen0, SigGen1, ... with the index 0, 1, ...
        // All instances have the same default parameters, except for the waveform, which is selected by the index:
        // 0 = sine, 1 = square, 2 = triangle, 3 = sawtooth, 4 = uniform noise, 5 = gaussian noise, 6 = sine, ...
        // The parameters are the reference page of the calibration segment, the names are used by the calibration segment and the
        // context of the instance, both must outlive the instances (static)
        constexpr uint8_t kSignalTypeCount = signal_generator::SignalTypeT::GAUSSIAN_NOISE + 1;
        static signal_generator::SignalParametersT signal_parameters[kSignalGeneratorCount];
        static char signal_generator_names[kSignalGeneratorCount][16];
        for (uint32_t i = 0; i < kSignalGeneratorCount; i++) {
            signal_parameters[i] = {
                .ampl = 50.0,
                .phase = 0.0,
                .offset = 0.0,
                .period = 1.0 + (double)i, // s
                .clip_min = -100.0,
                .clip_max = +100.0,
                .sample_time_us = 100 + i * 10, // us
                .signal_type = static_cast<uint8_t>(i % kSignalTypeCount),
            };
            snprintf(signal_generator_names[i], sizeof(signal_generator_names[i]), "SigGen%u", i);

            // The instances are created stopped, they are started before the main loop
            signal_generators[i] = std::make_unique<signal_generator::SignalGenerator>(i, signal_generator_names[i], &signal_parameters[i], *sample_queue);
        }

        // Main loop calibration parameters
        // The reference page must outlive the calibration segment (static)
        static const MainloopParametersT kMainloopParameters = {
            .idle_sleep_us = 1000,                         // Queue polling every 1 ms at the latest
            .queue_wake_level = kSignalGeneratorCount * 2, // or when the queue is half full
#ifdef OPTION_LATENCY_HISTOGRAM
            .histogram_period_us = 10000, // measure the latency histogram every 10 ms
            .histogram_reset = 0,
#endif
        };
        A2lCreateTypedef(MainloopParametersT, "Typedef for MainloopParametersT", //
#ifdef OPTION_LATENCY_HISTOGRAM
                         A2L_PARAMETER_COMPONENT(histogram_period_us, "Publish period of the poll latency histogram, 0 = every cycle", "us", 0, 10000000), //
                         A2L_PARAMETER_COMPONENT(histogram_reset, "Change the value to reset the histogram once", "", 0, 255),
#endif
                         A2L_PARAMETER_COMPONENT(queue_wake_level, "Sample queue level which wakes up the main loop, 0 = off", "", 0, kSampleQueueSize), //
                         A2L_PARAMETER_COMPONENT(idle_sleep_us, "Maximum main loop sleep time when there are no samples", "us", 0, 100000)               //
        );
        xcp::CalSeg<MainloopParametersT> mainloop_parameters("Mainloop", &kMainloopParameters);
        mainloop_parameters.CreateA2lTypedefInstance("MainloopParametersT", "Main loop parameters");

        // Main loop
        double channel[kSignalGeneratorCount] = {}; // Latest value of each signal generator, the array index is the index of the instance
        double channel_sum = 0, channel_avg = 0;
        bool queue_wake = false; // This cycle was started by the sample queue level, not by the end of the idle sleep time

#ifdef OPTION_LATENCY_HISTOGRAM
        uint64_t histogram_publish_time_ns = 0; // Time of the last publish of the histogram
        uint8_t histogram_reset = 0;            // Last value of the parameter histogram_reset, a change resets the histogram
#endif

        // Start the signal generators one after the other
        // Start() returns after the first cycle of the task, the events of an instance are then created before those of the next one,
        // so the event ids and the A2L file do not depend on the thread start-up timing
        std::cout << "Starting main loop..." << std::endl;
        for (auto &signal_generator : signal_generators) {
            signal_generator->Start();
        }
        while (running) {

            // Poll loop: poll the sample queue until it is empty, the main loop does not sleep while samples are pending
            // The spans poll in SampleQueue::Poll are nested in poll_loop
            // A sample carries the index of its signal generator, the latest value of each one is stored in the array channel
            // Poll() triggers the event poll with the index, the value and the latency of each sample and feeds the latency histogram
            {
                DaqSpan(poll_loop);

                while (running) { // running: a consumer slower than the producers would never leave this loop
                    auto sample = sample_queue->Poll();
                    if (!sample) {
                        break; // Queue is empty
                    }
                    if (sample->index < kSignalGeneratorCount) {
                        channel[sample->index] = sample->value;
                    }
                    SimulateWork(100);
                }
            } // end of span 'poll_loop'

            // Analyze the last values we currently have
            {
                DaqSpan(analyze);

                // Calculate sum and average
                channel_sum = 0;
                for (double value : channel) {
                    channel_sum += value;
                }
                channel_avg = channel_sum / kSignalGeneratorCount;
                SimulateWork(1000); // 1ms

                // Trigger the XCP measurement event mainloop for the local variables in context 'Mainloop'
                DaqEventVar(analyse,                                                                                       //
                            A2L_MEAS_PHYS(channel_avg, "Average of all channels", "Volt", -100.0, +100.0),                 //
                            A2L_MEAS_ARRAY_PHYS(channel, "Latest value of each signal generator", "Volt", -100.0, +100.0), //
                            A2L_MEAS(channel[0], "SigGen1 value"),                                                         //
                            A2L_MEAS(channel[1], "SigGen2 value"),                                                         //
                            A2L_MEAS(queue_wake, "Main loop cycle was started by the sample queue level")                  //
                );

            } // end of span 'analyze'

// Publish the poll latency histogram with the period histogram_period_us, a large amount of data with a low event rate
// The histogram is written (in SampleQueue::Poll) and published by this thread only, each published histogram is consistent
#ifdef OPTION_LATENCY_HISTOGRAM
            {
                auto p = mainloop_parameters.lock();

                // Reset the histogram once when the parameter histogram_reset has been changed
                if (p->histogram_reset != histogram_reset) {
                    histogram_reset = p->histogram_reset;
                    sample_queue->ResetLatencyHistogram();
                }

                uint64_t now_ns = clockGetMonotonicNs();
                if (now_ns - histogram_publish_time_ns >= static_cast<uint64_t>(p->histogram_period_us) * 1000) {
                    DaqSpan(publish_histogram);
                    histogram_publish_time_ns = now_ns;
                    sample_queue->PublishLatencyHistogram();
                }
            }
#endif

            // The queue was empty, sleep until it holds queue_wake_level samples, at most idle_sleep_us
            // The calibration segment is not locked while sleeping
            uint32_t idle_sleep_us, queue_wake_level;
            {
                auto p = mainloop_parameters.lock();
                idle_sleep_us = p->idle_sleep_us;
                queue_wake_level = p->queue_wake_level;
            }
            queue_wake = sample_queue->Wait(idle_sleep_us, queue_wake_level);

        } // while (running)

    } // Destroy the signal generator instances and the sample queue before shutting down the XCP server and A2L generator

    shutdown_xcp();
    return 0;
}
