// One thread, one loop, many coroutines. Everything that waits - a model's reply, a command, a
// timer, a client - is a coroutine parked here, so a thousand agents cost a thousand small frames
// and no threads. The loop sleeps in epoll or kqueue until something happens: with nothing to do
// it does not wake at all.
//
// Rules that keep this safe:
//   - A coroutine is never destroyed while it is suspended. To stop one, fire its Cancel and let
//     it return.
//   - Waking never runs a coroutine on the spot; it is queued. So notify() and fire() can be
//     called from anywhere on the loop's thread.
//   - Work that would block goes through offload(), which is also the only place threads appear.
//   - A descriptor the loop has waited on is closed through a LoopFd, or forgotten first.
#pragma once

#include <coroutine>
#include <functional>
#include <map>
#include <memory>

#include "base.hpp"

namespace solo {

// --- Task -----------------------------------------------------------------------------------------

template <class T>
class [[nodiscard]] Task {
 public:
  struct promise_type {
    std::coroutine_handle<> next = std::noop_coroutine();
    std::optional<T> value;
    Task get_return_object() { return Task(std::coroutine_handle<promise_type>::from_promise(*this)); }
    std::suspend_always initial_suspend() noexcept { return {}; }
    struct Final {
      bool await_ready() noexcept { return false; }
      std::coroutine_handle<> await_suspend(std::coroutine_handle<promise_type> self) noexcept {
        return self.promise().next;
      }
      void await_resume() noexcept {}
    };
    Final final_suspend() noexcept { return {}; }
    template <class U>
    void return_value(U &&result) {
      value.emplace(std::forward<U>(result));
    }
    [[noreturn]] void unhandled_exception() { std::abort(); }
  };

  Task(Task &&other) noexcept : self_(std::exchange(other.self_, nullptr)) {}
  Task(const Task &) = delete;
  Task &operator=(const Task &) = delete;
  Task &operator=(Task &&) = delete;
  ~Task() {
    if (self_) self_.destroy();
  }

  bool await_ready() const noexcept { return false; }
  std::coroutine_handle<> await_suspend(std::coroutine_handle<> caller) noexcept {
    self_.promise().next = caller;
    return self_;
  }
  T await_resume() { return std::move(*self_.promise().value); }

 private:
  explicit Task(std::coroutine_handle<promise_type> self) : self_(self) {}
  std::coroutine_handle<promise_type> self_;
};

class Loop;
class Cancel;
class WaitList;

enum class Woke : u8 { ready, timeout, cancelled };

// One parked coroutine. It can sit in up to three places at once - a descriptor or a wait list, the
// timers, and a cancel scope - and leaves all of them when any one of them wakes it.
class Waiter {
 public:
  Waiter(Loop &loop, u64 deadline, Cancel *cancel) : loop_(loop), deadline_(deadline), cancel_(cancel) {}
  Waiter(Loop &loop, int fd, bool write, u64 deadline, Cancel *cancel)
      : loop_(loop), fd_(fd), write_(write), deadline_(deadline), cancel_(cancel) {}
  Waiter(Loop &loop, WaitList &list, u64 deadline, Cancel *cancel)
      : loop_(loop), list_(&list), deadline_(deadline), cancel_(cancel) {}
  Waiter(const Waiter &) = delete;
  Waiter &operator=(const Waiter &) = delete;

  bool await_ready() const noexcept { return false; }
  bool await_suspend(std::coroutine_handle<> handle);
  Woke await_resume() const noexcept { return woke_; }

 private:
  friend class Loop;
  friend class Cancel;
  friend class WaitList;
  Loop &loop_;
  std::coroutine_handle<> handle_;
  int fd_ = -1;
  bool write_ = false;
  bool parked_ = false;
  Woke woke_ = Woke::ready;
  WaitList *list_ = nullptr;
  u64 deadline_ = 0;  // mono_ms, 0 = none
  Cancel *cancel_ = nullptr;
  Waiter *list_prev_ = nullptr, *list_next_ = nullptr;
  Waiter *cancel_prev_ = nullptr, *cancel_next_ = nullptr;
  std::multimap<u64, Waiter *>::iterator timer_;
  bool timed_ = false;
};

// Coroutines waiting for something this process does itself. First come, first served.
class WaitList {
 public:
  WaitList() = default;
  WaitList(const WaitList &) = delete;
  WaitList &operator=(const WaitList &) = delete;
  void notify_all();
  bool notify_one();
  bool empty() const { return first_ == nullptr; }

 private:
  friend class Waiter;
  friend class Loop;
  Waiter *first_ = nullptr, *last_ = nullptr;
};

// A scope that can be told to stop. Firing one also fires those made under it.
class Cancel {
 public:
  explicit Cancel(Cancel *parent = nullptr);
  ~Cancel();
  Cancel(const Cancel &) = delete;
  Cancel &operator=(const Cancel &) = delete;
  void fire();
  bool fired() const { return fired_; }

 private:
  friend class Waiter;
  friend class Loop;
  bool fired_ = false;
  Waiter *waiters_ = nullptr;
  Cancel *parent_;
  Cancel *child_ = nullptr, *prev_ = nullptr, *next_ = nullptr;
};

// --- Loop -----------------------------------------------------------------------------------------

class Loop {
 public:
  Loop();
  ~Loop();
  Loop(const Loop &) = delete;
  Loop &operator=(const Loop &) = delete;

  void run();  // until stop()
  void stop() { stopping_ = true; }
  void restart() { stopping_ = false; }  // for tests, which run several loops one after another

  // Starts a coroutine that nobody waits for. It runs from the loop, not from here.
  void spawn(Task<Unit> task);
  void post(std::coroutine_handle<> handle) { ready_.push_back(handle); }

  // Deadlines are mono_ms() times; 0 means none.
  Waiter readable(int fd, u64 deadline = 0, Cancel *cancel = nullptr) { return {*this, fd, false, deadline, cancel}; }
  Waiter writable(int fd, u64 deadline = 0, Cancel *cancel = nullptr) { return {*this, fd, true, deadline, cancel}; }
  Waiter wait(WaitList &list, u64 deadline = 0, Cancel *cancel = nullptr) { return {*this, list, deadline, cancel}; }
  Waiter sleep(u64 ms, Cancel *cancel = nullptr) { return {*this, mono_ms() + ms, cancel}; }
  Waiter sleep_until(u64 deadline, Cancel *cancel = nullptr) { return {*this, deadline, cancel}; }
  Waiter yield() { return {*this, 1, nullptr}; }

  // Runs `work` on a worker thread and resumes with its result. `work` must not touch anything the
  // loop's thread may change meanwhile.
  template <class T>
  Task<T> offload(std::function<T()> work) {
    std::optional<T> result;
    WaitList done;
    bool finished = false;
    submit([&] { result.emplace(work()); }, [&] { finished = true, done.notify_all(); });
    while (!finished) (void)co_await wait(done);
    co_return std::move(*result);
  }

  // Must be called before closing a descriptor that was waited on.
  void forget(int fd);

  // For a library with its own state machine (libcurl): report readiness of `fd` to on_raw instead
  // of to a coroutine. A mask of 0 stops it.
  void watch_raw(int fd, u8 mask);
  std::function<void(int fd, u8 mask)> on_raw;

  // Called on the loop's thread for SIGINT, SIGTERM, SIGHUP and SIGWINCH.
  std::function<void(int)> on_signal;
  void watch_signals();

  u64 wakeups() const { return wakeups_; }  // times the loop slept and was woken

 private:
  friend class Waiter;
  friend class WaitList;
  friend class Cancel;
  struct Slot {
    Waiter *reader = nullptr;
    Waiter *writer = nullptr;
    u8 armed = 0;  // what the kernel is asked to report: 1 read, 2 write
    bool raw = false;
  };
  struct Pool;
  bool park(Waiter &waiter);
  void unpark(Waiter &waiter);
  void wake(Waiter &waiter, Woke why);
  bool arm(int fd, u8 mask);
  void on_event(int fd, u8 mask);
  void poll(i64 timeout_ms);
  void submit(std::function<void()> work, std::function<void()> done);
  void drain_nudges();

  int kernel_ = -1;  // epoll or kqueue
  Fd nudge_read_, nudge_write_;
  std::vector<Slot> slots_;
  std::vector<std::coroutine_handle<>> ready_, running_;
  std::multimap<u64, Waiter *> timers_;
  Pool *pool_ = nullptr;
  bool stopping_ = false;
  u64 wakeups_ = 0;
};

// Keeps an object alive until a coroutine of its own has ended. A coroutine starts only when the loop
// gets to it, so a pointer taken in its first line can come too late.
template <class T>
Task<Unit> held(std::shared_ptr<T> owner, Task<Unit> task) {
  (void)co_await task;
  (void)owner;
  co_return Unit{};
}

// The one loop of the process.
Loop &loop();

// A descriptor used with the loop: non-blocking, and forgotten before it is closed.
class LoopFd {
 public:
  LoopFd() = default;
  explicit LoopFd(int fd);
  LoopFd(LoopFd &&other) noexcept : fd_(std::exchange(other.fd_, -1)) {}
  LoopFd &operator=(LoopFd &&other) noexcept {
    if (this != &other) {
      reset();
      fd_ = std::exchange(other.fd_, -1);
    }
    return *this;
  }
  ~LoopFd() { reset(); }
  int get() const { return fd_; }
  explicit operator bool() const { return fd_ >= 0; }
  void reset();

 private:
  int fd_ = -1;
};

// Counts of something that only so many may have at once.
class Semaphore {
 public:
  explicit Semaphore(int count) : free_(count) {}
  Task<bool> acquire(Cancel *cancel);  // false when cancelled
  void release();
  int free() const { return free_; }
  void resize(int by);  // may leave free_ negative until enough are released

 private:
  int free_;
  WaitList waiting_;
};

// Waits for a number of spawned coroutines.
class Group {
 public:
  void add() { count_++; }
  void done() {
    if (--count_ == 0) list_.notify_all();
  }
  Task<Unit> wait() {
    while (count_ > 0) (void)co_await loop().wait(list_);
    co_return Unit{};
  }

 private:
  int count_ = 0;
  WaitList list_;
};

int cpu_count();

}  // namespace solo
