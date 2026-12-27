# thread_context_demo — context, spans and span links

Shows how to measure code which runs for several class instances and in several threads, so that each instance gets its own signals. The ideas are taken from OpenTelemetry (OTel): context, scope, span and span link.

> **Needs `OPTION_DAQ_CONTEXT_LIST` in [src/xcplib_cfg.h](../../src/xcplib_cfg.h).** Without it the demo builds and runs, but the signals of all instances are mixed, see [Without OPTION_DAQ_CONTEXT_LIST](#without-option_daq_context_list).

---

## The problem

An XCP event belongs to a code location. When several instances or threads execute the same code, they all trigger the same event, and the tool receives one signal with the values of all of them mixed.

The usual solution is one event per instance, created with the instance name (see [cpp_demo](../cpp_demo/README.md)). The instrumented code must then know its instance. A helper function which does not know for whom it works can not be measured this way.

## The idea

The thread knows for whom it works, the instrumented code does not have to.

| Concept | What it is | In the code |
|---|---|---|
| **Context** | A name for "who is executing", here one per signal generator and one for the main thread. Each context has its own events and signals: `<context>.<event>`, `<context>.<signal>` | `xcp::Context`, `DaqContext(name)` |
| **Scope** | Makes a context the current one of the thread, until the end of the block | `xcp::Scope` |
| **Context-aware event** | One line of code, a separate event and separate signals for each context which executes it | `DaqEventCtxVar(name, ...)` |
| **Span** | A named section of code. Begin and end are recorded with a timestamp, spans can be nested | `DaqSpan(name)` |
| **Span link** | Connects a span to the span in another thread which caused it. It travels with the data, for example in a queue | `xcp::CaptureSpanLink()`, `xcp::LinkSpan(link)` |

```cpp
xcp::Context context_;                        // class member, constructed with the instance name, e.g. "SigGen0"

void SignalGenerator::Task() {
    xcp::Scope scope(context_);               // this thread now works for this instance
    while (running_) {
        DaqSpan(task);                        // span, ends at the end of the block
        value_ = Clip(...);                   // Clip() uses DaqSpan and DaqEventCtxVar too, it needs no instance name
        queue_.Push({value_, ..., xcp::CaptureSpanLink()});    // the sample carries a link to the span 'task'
        DaqEventCtxVar(siggen, A2L_MEAS(value_, "Output"));    // event SigGen0.siggen, signal SigGen0.value_
    }
}

std::optional<SampleT> SampleQueue::Poll() {  // called by the main thread, so it runs in the context 'Main'
    DaqSpan(poll);
    auto sample = queue_.Pop();
    if (sample) xcp::LinkSpan(sample->link);  // links this span 'poll' to the span 'task' which calculated the sample
    return sample;
}
```

This is shortened, the real code is in [src/sig_gen.cpp](src/sig_gen.cpp) and [src/main.cpp](src/main.cpp).

The tool needs no special support: it sees ordinary events and signals, and only the selected ones are transferred.

---

## The demo

```
 SigGen0  thread ──┐
 SigGen1  thread ──┤  push   ┌─────────────┐  poll   ┌─────────────┐
 SigGen2  thread ──┼────────►│ SampleQueue │────────►│ main thread │
 SigGen3  thread ──┘         └─────────────┘         └─────────────┘
 context SigGen<n>            one for all             context Main
```

* Each `SignalGenerator` calculates a waveform in its own thread and pushes samples (value, time, index of the instance, span link) to one shared queue. The default waveform depends on the index: sine, square, triangle, sawtooth, ...
* The queue is lock-free, for multiple producers and a single consumer. When it is full, the sample is dropped and counted.
* The main thread polls the queue until it is empty, stores the latest value of each generator in the array `channel` and sleeps until its idle time has elapsed or the queue holds enough samples.

### What can be measured

| Event | Signals | Triggered by |
|---|---|---|
| `SigGen<n>.siggen` | `.value_`, `.overflows_` (dropped samples) | Thread of the generator, each sample |
| `SigGen<n>.clip` | `.clipped` | `Clip()`, called by the thread of the generator |
| `Main.poll` | `.index` (generator of the sample), `.polled` (value), `.latency` (from calculation to poll) | Main thread, each sample |
| `Main.links` | `.link_context`, `.link_span`, `.link_time`: the span which calculated the sample | `xcp::LinkSpan()`, each sample |
| `<context>.spans` | `.span` (name as enum), `.level` (nesting), `.span_dt` (duration of the span which ended) | Begin and end of each span |
| `analyse` | `channel`, `channel_avg`, `queue_wake` (woken up by the queue level) | Main thread, each cycle. An ordinary event, not context-aware |
| `PollLatency` | `.bins`, `.count`, `.overflow`, `.max_ns`, `.mean_ns`, `.bin_width_ns`: histogram of the poll latency | Main thread, cyclic. An ordinary event |

| Context | Spans, nested |
|---|---|
| `SigGen<n>` | `task` › `calc` › `clip` |
| `Main` | `poll_loop` › `poll`, then `analyze`, then `publish_histogram` when it is due |

`Poll()` shows that the context comes from the caller: it is code of the queue, but its span and its signals belong to `Main`.

### Without OPTION_DAQ_CONTEXT_LIST

The option enables contexts, spans and links in the library. It needs on-target A2L generation and is available in the default and the shm configuration. When it is not defined in `xcplib_cfg.h`, the demo replaces the macros: `DaqSpan` and `DaqContext` do nothing, `DaqEventCtxVar` becomes the ordinary `DaqEventVar`.

| | With the option | Without |
|---|---|---|
| Generator output | `SigGen0.value_`, `SigGen1.value_`, ... each a clean waveform | One signal `value_`, the values of all generators mixed. The same for `clipped` and `overflows_` |
| Events | `SigGen0.siggen`, `SigGen1.siggen`, ..., `Main.poll` | `siggen`, `clip`, `poll` |
| Timestamps | In order in each event | May decline in `siggen` and `clip`, several threads trigger the same event |
| Spans and links | Yes | None, so no Gantt chart and no arrows in Perfetto |
| `channel`, histogram, calibration parameters | Yes | The same |

Consecutive samples of the mixed signal `value_` are for example `-46.1, 31.3, -12.6, -50.0`: one from each generator, and nothing in the data tells which.

Try both to see the problem and its solution. Delete the generated `.a2l` and `.bin` files after the change, otherwise the demo keeps the old A2L file.

---

## Build and run

```bash
./build.sh examples
./build/thread_context_demo
```

Measure and calibrate with [xcpclient](../../tools/xcpclient/README.md):

```bash
xcpclient --udp --mea '.*' --time 5 --mdf trace.mf4                 # CANape and other MDF tools
xcpclient --udp --mea '.*' --time 5 --mcap trace.mcap               # Lichtblick, Foxglove
xcpclient --udp --mea 'Main.polled' --time 5 --perfetto trace.json  # Perfetto
xcpclient --udp --cal SigGen1.ampl 20                               # Change a parameter
```

### Perfetto

Open `trace.json` in [ui.perfetto.dev](https://ui.perfetto.dev). Select at least one signal of a context with `--mea`, xcpclient then adds the spans and links by itself. Each context has a track with its nested spans and a track for each signal. Click a `poll` slice to see the arrow from the `task` slice which calculated the sample. To see many arrows, select an area of the `spans` track of `Main` and tick `span_link` in the tab "Flow events".

<img src="perfetto3.png" alt="Perfetto: nested spans and span links" width="900">

### CANape

The project in the folder `CANape` shows the signals and the current span of each context as an enum. CANape has no Gantt chart for nested spans.

<img src="CANape.png" alt="CANape: signals and spans of two signal generators" width="900">

Both screenshots are from an earlier version with two generators, some names have changed since.

---

## Parameters

Calibration parameters, can be changed while the demo is running:

| Parameter | Meaning |
|---|---|
| `SigGen<n>.signal_type` | Waveform: sine, square, triangle, sawtooth, uniform noise, gaussian noise |
| `SigGen<n>.ampl`, `.offset`, `.period`, `.phase` | Shape of the waveform. The phase is used by the sine only, noise has no period |
| `SigGen<n>.clip_min`, `.clip_max` | Limits of the output, applied in `Clip()` |
| `SigGen<n>.sample_time_us` | Sleep time of the generator between two samples, sets the data rate |
| `Mainloop.idle_sleep_us` | Longest sleep of the main thread when the queue is empty |
| `Mainloop.queue_wake_level` | Queue level which wakes up the main thread earlier, 0 = off |
| `Mainloop.histogram_period_us` | Publish period of the latency histogram, 0 = every cycle |
| `Mainloop.histogram_reset` | Any change of the value clears the histogram |

Compile time options in [src/main.hpp](src/main.hpp):

| Option | Meaning |
|---|---|
| `kSignalGeneratorCount` | Number of generators, each needs one context and three events |
| `kSampleQueueSize` | Size of the shared queue in samples |
| `OPTION_SIMULATE_WORK` | Sleeps in the spans: longer spans which are easy to follow, and a low data rate |
| `OPTION_LATENCY_HISTOGRAM`, `kHistogramBins`, `kHistogramBinWidthNs` | Latency histogram, number and width of its bins |

Library options in `xcplib_cfg.h`, details in [docs/xcplib_cfg.md](../../docs/xcplib_cfg.md):

| Option | Meaning |
|---|---|
| `OPTION_DAQ_CONTEXT_LIST` | Contexts, spans and links, **required** |
| `OPTION_DAQ_CONTEXT_COUNT`, `OPTION_DAQ_EVENT_COUNT` | Maximum number of contexts and events, increase them for more generators |
| `OPTION_DAQ_SPAN_THREAD` | Also records the thread of each span, for a context used by several threads at the same time |

### High data rates

Each span sends two packets, so short sample times give up to millions of events per second. When packets are lost:

* Increase the transmit queue (`OPTION_QUEUE_SIZE` in [src/main.cpp](src/main.cpp)), it must hold the data of at least 10 ms.
* Use jumbo frames (`OPTION_MTU` in `xcplib_cfg.h`), if the network supports them.
* On Linux, allow a larger UDP receive buffer for xcpclient: `sudo sysctl -w net.core.rmem_max=8388608`.
* Measure fewer spans, or increase `sample_time_us`.

---

## Rules and limits

* **One thread at a time in a context.** Two threads at the same time would mix up the nesting of their spans, and timestamps may decline. The other way round is fine: one thread may work in several contexts, one after the other. For a pool of workers, use one context per worker. Background: [docs/TIME_AND_CAUSALITY.md](../../docs/TIME_AND_CAUSALITY.md).
* **A new thread has no context.** It does not inherit the one of its creator, it has to enter it with `xcp::Scope`.
* **Execute it once before connecting.** Contexts and their events are created when the code runs for the first time. What has not run before the A2L file is finalized is missing in it. This is why `Start()` waits for the first cycle of each generator.
* **A span begins and ends in the same block.** A span which ends in another thread is not possible, use a span link.
* **GCC:** `DaqSpan` can not be used in templates, inline functions and functions defined in the class body.
* **C++ only**, there is no C API for contexts.

## Compared with OpenTelemetry and Rust `tracing`

| | OpenTelemetry | Rust `tracing` | XCPlite |
|---|---|---|---|
| Context | Anonymous, one per request | None, a long-lived span with a field | Named and long-lived, declared in the A2L file |
| Instances are separated by | Attributes, in the backend | Fields, in the subscriber | Signals of their own, in the target |
| Cause in another thread | Span link | `follows_from` | `xcp::SpanLink` |
| What is recorded is decided by | The code | The code and a filter | The tool, at runtime |
| Across processes | Yes | With OTel | No |

The folder [otel](otel/src/main.cpp) has the demo in an earlier form, instrumented with `opentelemetry-cpp` instead of XCP. It is for reading and comparing only, it is not part of the build.

## Further reading

* [inc/xcplib_context.hpp](../../inc/xcplib_context.hpp): the API with comments
* [docs/TIME_AND_CAUSALITY.md](../../docs/TIME_AND_CAUSALITY.md): XCP, OpenTelemetry, clocks and causality
* [perfetto_flow/README.md](perfetto_flow/README.md): how span links become arrows in Perfetto
* [tools/xcpclient/README.md](../../tools/xcpclient/README.md): the trace options of xcpclient
