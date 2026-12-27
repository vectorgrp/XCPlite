#pragma once

//-----------------------------------------------------------------------------------------------------
// Bounded multi producer single consumer (MPSC) queue, size given at runtime

/*
Any number of threads may call Push(), exactly one thread may call Pop() and Clear().
Pop() returns an empty std::optional when there is no new element.
Push() returns false when the queue is full, the new element is dropped.

FIFO ring buffer after the bounded queue of Dmitry Vyukov:
  head_ and tail_ are free running 64 bit counters, the slot index is counter % size_.
  Each slot has a sequence counter, which tells whose turn it is:
    seq == position          the slot is free for the producer which claims this position
    seq == position + 1      the slot holds the element of this position, ready for the consumer
    seq == position + size_  the slot was read, free for the producer of the next round
  A producer claims a position with a compare and swap of head_, writes the element and then publishes it with the sequence counter.

There are no locks and a producer never waits for the consumer or for another producer.
The elements are read in the order of their positions: a producer which is preempted between its claim and its publish
hides the elements pushed after it, Pop() returns empty until it has published.
*/

#include <atomic>   // for std::atomic
#include <cstddef>  // for size_t
#include <cstdint>  // for uintxx_t
#include <memory>   // for std::unique_ptr
#include <optional> // for std::optional

template <typename T> class MpscQueue {

  private:
    struct Slot {
        std::atomic<uint64_t> seq;
        T element;
    };

    size_t size_;                   // Queue size in elements
    std::unique_ptr<Slot[]> slots_; // size_ slots

    std::atomic<uint64_t> head_{0}; // Next position to write, claimed by the producers
    std::atomic<uint64_t> tail_{0}; // Next position to read, written by the consumer only

  public:
    explicit MpscQueue(size_t size) : size_(size < 1 ? 1 : size), slots_(new Slot[size_]) {
        for (size_t i = 0; i < size_; i++) {
            slots_[i].seq.store(i, std::memory_order_relaxed);
        }
    }

    // Any thread
    // Returns false when the queue is full, the element is dropped
    bool Push(const T &element) {
        uint64_t head = head_.load(std::memory_order_relaxed);
        for (;;) {
            Slot &slot = slots_[head % size_];
            uint64_t seq = slot.seq.load(std::memory_order_acquire);
            if (seq == head) {
                // The slot is free, claim the position
                if (head_.compare_exchange_weak(head, head + 1, std::memory_order_relaxed)) {
                    slot.element = element;
                    slot.seq.store(head + 1, std::memory_order_release); // Publish the element to the consumer
                    return true;
                }
                // Another producer was faster, head is updated, try again
            } else if (seq < head) {
                return false; // Full, the slot still holds an unread element of the previous round
            } else {
                head = head_.load(std::memory_order_relaxed); // Another producer has claimed this position, try again
            }
        }
    }

    // Consumer thread only
    std::optional<T> Pop() {
        uint64_t tail = tail_.load(std::memory_order_relaxed);
        Slot &slot = slots_[tail % size_];
        if (slot.seq.load(std::memory_order_acquire) != tail + 1) {
            return std::nullopt; // Empty, or the element of this position is not published yet
        }
        T element = slot.element;
        slot.seq.store(tail + size_, std::memory_order_release); // Hand the slot back to the producers
        tail_.store(tail + 1, std::memory_order_relaxed);
        return element;
    }

    // Discard all unread elements, consumer thread only
    // Safe while the producers push: an element pushed at the same time is either discarded or remains
    void Clear() {
        while (Pop()) {
        }
    }

    // Number of unread elements, any thread
    // A snapshot: other threads may push or pop at the same time, includes elements which are claimed but not published yet
    uint32_t Count() const {
        uint64_t tail = tail_.load(std::memory_order_relaxed);
        uint64_t head = head_.load(std::memory_order_relaxed);
        return head > tail ? static_cast<uint32_t>(head - tail) : 0;
    }
};
