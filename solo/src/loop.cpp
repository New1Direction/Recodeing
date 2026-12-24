#include "loop.hpp"

#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <unistd.h>

#include <algorithm>
#include <cerrno>
#include <condition_variable>
#include <deque>
#include <mutex>

#ifdef __linux__
#include <sys/epoll.h>
#else
#include <sys/event.h>
#endif

namespace solo {

Loop &loop() {
  static Loop *the_loop = new Loop;  // never destroyed: coroutines may outlive main's locals
  return *the_loop;
}

int cpu_count() {
  long count = sysconf(_SC_NPROCESSORS_ONLN);
  return count > 0 ? static_cast<int>(count) : 1;
}

// --- parking --------------------------------------------------------------------------------------

bool Waiter::await_suspend(std::coroutine_handle<> handle) {
  handle_ = handle;
  return loop_.park(*this);
}

// Returns false when the coroutine should carry on at once.
bool Loop::park(Waiter &w) {
  if (w.cancel_ != nullptr && w.cancel_->fired_) {
    w.woke_ = Woke::cancelled;
    return false;
  }
  w.parked_ = true;
  if (w.fd_ >= 0) {
    size_t at = static_cast<size_t>(w.fd_);
    if (slots_.size() <= at) slots_.resize(at + 16);
    Slot &slot = slots_[at];
    Waiter *&place = w.write_ ? slot.writer : slot.reader;
    u8 bit = w.write_ ? 2 : 1;
    // A regular file cannot be watched and never blocks: treat it as ready. Two coroutines on
    // one end of a descriptor would be a bug here; the newcomer polls instead of hanging.
    if (place != nullptr || ((slot.armed & bit) == 0 && !arm(w.fd_, slot.armed | bit))) {
      w.parked_ = false;
      w.fd_ = -1;
      w.woke_ = Woke::ready;
      ready_.push_back(w.handle_);
      return true;
    }
    place = &w;
  }
  if (WaitList *list = w.list_) {
    w.list_prev_ = list->last_;
    (list->last_ != nullptr ? list->last_->list_next_ : list->first_) = &w;
    list->last_ = &w;
  }
  if (w.deadline_ != 0) {
    w.timer_ = timers_.emplace(w.deadline_, &w);
    w.timed_ = true;
  }
  if (w.cancel_ != nullptr) {
    w.cancel_next_ = w.cancel_->waiters_;
    if (w.cancel_next_ != nullptr) w.cancel_next_->cancel_prev_ = &w;
    w.cancel_->waiters_ = &w;
  }
  return true;
}

void Loop::unpark(Waiter &w) {
  w.parked_ = false;
  if (w.fd_ >= 0) {
    Slot &slot = slots_[static_cast<size_t>(w.fd_)];
    (w.write_ ? slot.writer : slot.reader) = nullptr;
  }
  if (WaitList *list = w.list_) {
    (w.list_prev_ != nullptr ? w.list_prev_->list_next_ : list->first_) = w.list_next_;
    (w.list_next_ != nullptr ? w.list_next_->list_prev_ : list->last_) = w.list_prev_;
    w.list_prev_ = w.list_next_ = nullptr;
  }
  if (w.timed_) timers_.erase(w.timer_);
  w.timed_ = false;
  if (w.cancel_ != nullptr) {
    (w.cancel_prev_ != nullptr ? w.cancel_prev_->cancel_next_ : w.cancel_->waiters_) = w.cancel_next_;
    if (w.cancel_next_ != nullptr) w.cancel_next_->cancel_prev_ = w.cancel_prev_;
    w.cancel_prev_ = w.cancel_next_ = nullptr;
  }
}

void Loop::wake(Waiter &w, Woke why) {
  if (!w.parked_) return;
  unpark(w);
  w.woke_ = why;
  ready_.push_back(w.handle_);
}

void WaitList::notify_all() {
  while (first_ != nullptr) first_->loop_.wake(*first_, Woke::ready);
}
bool WaitList::notify_one() {
  if (first_ == nullptr) return false;
  first_->loop_.wake(*first_, Woke::ready);
  return true;
}

Cancel::Cancel(Cancel *parent) : parent_(parent) {
  if (parent_ == nullptr) return;
  fired_ = parent_->fired_;
  next_ = parent_->child_;
  if (next_ != nullptr) next_->prev_ = this;
  parent_->child_ = this;
}
Cancel::~Cancel() {
  for (Cancel *child = child_; child != nullptr; child = child->next_) child->parent_ = nullptr;
  if (parent_ != nullptr) {
    (prev_ != nullptr ? prev_->next_ : parent_->child_) = next_;
    if (next_ != nullptr) next_->prev_ = prev_;
  }
}
void Cancel::fire() {
  if (fired_) return;
  fired_ = true;
  while (waiters_ != nullptr) waiters_->loop_.wake(*waiters_, Woke::cancelled);
  for (Cancel *child = child_; child != nullptr; child = child->next_) child->fire();
}

// --- the kernel's side ----------------------------------------------------------------------------

namespace {
int nudge_fd = -1;  // for the signal handler
void on_signal_raised(int signo) {
  int saved = errno;
  char byte = static_cast<char>(signo);
  [[maybe_unused]] ssize_t sent = ::write(nudge_fd, &byte, 1);
  errno = saved;
}
void set_flags(int fd) {
  fcntl(fd, F_SETFL, fcntl(fd, F_GETFL) | O_NONBLOCK);
  fcntl(fd, F_SETFD, FD_CLOEXEC);
}
}  // namespace

Loop::Loop() {
#ifdef __linux__
  kernel_ = epoll_create1(EPOLL_CLOEXEC);
#else
  kernel_ = kqueue();
  fcntl(kernel_, F_SETFD, FD_CLOEXEC);
#endif
  int ends[2] = {-1, -1};
  if (kernel_ < 0 || pipe(ends) != 0) {
    [[maybe_unused]] ssize_t sent = ::write(2, "recode-solo: cannot create the event loop\n", 42);
    _exit(70);
  }
  nudge_read_ = Fd(ends[0]);
  nudge_write_ = Fd(ends[1]);
  set_flags(ends[0]);
  set_flags(ends[1]);
  signal(SIGPIPE, SIG_IGN);
  slots_.resize(64);
  arm(nudge_read_.get(), 1);
}

Loop::~Loop() { ::close(kernel_); }

bool Loop::arm(int fd, u8 mask) {
  Slot &slot = slots_[static_cast<size_t>(fd)];
  if (slot.armed == mask) return true;
#ifdef __linux__
  epoll_event event{};
  event.events = (mask & 1 ? EPOLLIN : 0u) | (mask & 2 ? EPOLLOUT : 0u);
  event.data.fd = fd;
  int op = slot.armed == 0 ? EPOLL_CTL_ADD : mask == 0 ? EPOLL_CTL_DEL : EPOLL_CTL_MOD;
  if (epoll_ctl(kernel_, op, fd, &event) != 0) return false;
#else
  struct kevent change[2];
  int count = 0;
  for (u8 bit : {u8{1}, u8{2}}) {
    if (((slot.armed ^ mask) & bit) == 0) continue;
    EV_SET(&change[count++], static_cast<uintptr_t>(fd), bit == 1 ? EVFILT_READ : EVFILT_WRITE,
           mask & bit ? EV_ADD : EV_DELETE, 0, 0, nullptr);
  }
  if (kevent(kernel_, change, count, nullptr, 0, nullptr) != 0) return false;
#endif
  slot.armed = mask;
  return true;
}

void Loop::forget(int fd) {
  if (fd < 0 || static_cast<size_t>(fd) >= slots_.size()) return;
  arm(fd, 0);
  slots_[static_cast<size_t>(fd)].armed = 0;
  slots_[static_cast<size_t>(fd)].raw = false;
}

void Loop::watch_raw(int fd, u8 mask) {
  size_t at = static_cast<size_t>(fd);
  if (slots_.size() <= at) slots_.resize(at + 16);
  slots_[at].raw = mask != 0;
  arm(fd, mask);
}

void Loop::on_event(int fd, u8 mask) {
  if (fd == nudge_read_.get()) return drain_nudges();
  Slot &slot = slots_[static_cast<size_t>(fd)];
  if (slot.raw) return on_raw(fd, mask);
  // Interest stays registered between waits, so a steady stream costs no extra system call. It
  // is dropped the first time something arrives that nobody is waiting for.
  u8 unwanted = 0;
  if (mask & 1) slot.reader != nullptr ? wake(*slot.reader, Woke::ready) : void(unwanted |= 1);
  if (mask & 2) slot.writer != nullptr ? wake(*slot.writer, Woke::ready) : void(unwanted |= 2);
  if ((slot.armed & unwanted) != 0) arm(fd, slot.armed & static_cast<u8>(~unwanted));
}

void Loop::poll(i64 timeout_ms) {
  constexpr int kBatch = 128;
#ifdef __linux__
  epoll_event events[kBatch];
  int count = epoll_wait(kernel_, events, kBatch, static_cast<int>(std::min<i64>(timeout_ms, INT32_MAX)));
  wakeups_ += timeout_ms != 0;
  for (int i = 0; i < count; i++) {
    u32 got = events[i].events;
    bool broken = (got & (EPOLLHUP | EPOLLERR)) != 0;
    u8 armed = slots_[static_cast<size_t>(events[i].data.fd)].armed;
    u8 mask = static_cast<u8>((got & EPOLLIN ? 1 : 0) | (got & EPOLLOUT ? 2 : 0) | (broken ? armed : 0));
    // A broken descriptor nobody has registered interest in would be reported for ever.
    if (mask != 0) on_event(events[i].data.fd, mask);
  }
#else
  struct kevent events[kBatch];
  timespec limit{static_cast<time_t>(timeout_ms / 1000), static_cast<long>(timeout_ms % 1000) * 1000000L};
  int count = kevent(kernel_, nullptr, 0, events, kBatch, timeout_ms < 0 ? nullptr : &limit);
  wakeups_ += timeout_ms != 0;
  for (int i = 0; i < count; i++)
    on_event(static_cast<int>(events[i].ident), events[i].filter == EVFILT_READ ? 1 : 2);
#endif
}

void Loop::run() {
  while (!stopping_) {
    if (!ready_.empty()) {
      running_.swap(ready_);
      for (std::coroutine_handle<> handle : running_) handle.resume();
      running_.clear();
    }
    if (stopping_) return;
    i64 timeout = -1;
    if (!ready_.empty()) {
      timeout = 0;
    } else if (!timers_.empty()) {
      u64 now = mono_ms(), next = timers_.begin()->first;
      timeout = next <= now ? 0 : static_cast<i64>(next - now);
    }
    poll(timeout);
    if (timers_.empty()) continue;
    u64 now = mono_ms();
    while (!timers_.empty() && timers_.begin()->first <= now) wake(*timers_.begin()->second, Woke::timeout);
  }
}

namespace {
struct Detached {
  struct promise_type {
    Detached get_return_object() { return {std::coroutine_handle<promise_type>::from_promise(*this)}; }
    std::suspend_always initial_suspend() noexcept { return {}; }
    std::suspend_never final_suspend() noexcept { return {}; }
    void return_void() {}
    [[noreturn]] void unhandled_exception() { std::abort(); }
  };
  std::coroutine_handle<promise_type> handle;
};
Detached detach(Task<Unit> task) { (void)co_await task; }
}  // namespace

void Loop::spawn(Task<Unit> task) { post(detach(std::move(task)).handle); }

void Loop::watch_signals() {
  nudge_fd = nudge_write_.get();
  struct sigaction action{};
  action.sa_handler = on_signal_raised;
  action.sa_flags = SA_RESTART;
  sigemptyset(&action.sa_mask);
  for (int signo : {SIGINT, SIGTERM, SIGHUP, SIGWINCH}) sigaction(signo, &action, nullptr);
}

// --- worker threads -------------------------------------------------------------------------------

struct Loop::Pool {
  struct Job {
    std::function<void()> work, done;
  };
  std::mutex mutex;
  std::condition_variable wake;
  std::deque<Job> jobs;
  std::vector<std::function<void()>> finished;
  int threads = 0, idle = 0;
  int nudge = -1;

  static void *main(void *self) {
    static_cast<Pool *>(self)->serve();
    return nullptr;
  }
  // Threads start when there is work and leave after two quiet seconds, so an idle process is
  // back to one thread and its stacks are returned.
  void serve() {
    std::unique_lock lock(mutex);
    for (;;) {
      idle++;
      bool work = wake.wait_for(lock, std::chrono::seconds(2), [&] { return !jobs.empty(); });
      idle--;
      if (!work) break;
      Job job = std::move(jobs.front());
      jobs.pop_front();
      lock.unlock();
      job.work();
      lock.lock();
      finished.push_back(std::move(job.done));
      char zero = 0;
      [[maybe_unused]] ssize_t sent = ::write(nudge, &zero, 1);
    }
    threads--;
  }
};

void Loop::submit(std::function<void()> work, std::function<void()> done) {
  if (pool_ == nullptr) {
    pool_ = new Pool;
    pool_->nudge = nudge_write_.get();
  }
  std::unique_lock lock(pool_->mutex);
  if (pool_->idle <= static_cast<int>(pool_->jobs.size()) && pool_->threads < std::clamp(cpu_count(), 2, 8)) {
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setstacksize(&attr, size_t{1} << 20);
    pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
    // Signals belong to the loop's thread.
    sigset_t all, before;
    sigfillset(&all);
    pthread_sigmask(SIG_BLOCK, &all, &before);
    pthread_t thread;
    if (pthread_create(&thread, &attr, Pool::main, pool_) == 0) pool_->threads++;
    pthread_sigmask(SIG_SETMASK, &before, nullptr);
    pthread_attr_destroy(&attr);
  }
  if (pool_->threads == 0) {  // no thread to be had: do it here rather than never
    lock.unlock();
    work();
    done();
    return;
  }
  pool_->jobs.push_back({std::move(work), std::move(done)});
  lock.unlock();
  pool_->wake.notify_one();
}

void Loop::drain_nudges() {
  char bytes[256];
  ssize_t got;
  while ((got = ::read(nudge_read_.get(), bytes, sizeof bytes)) > 0) {
    for (ssize_t i = 0; i < got; i++) {
      if (bytes[i] != 0 && on_signal) on_signal(bytes[i]);
    }
  }
  if (pool_ == nullptr) return;
  std::vector<std::function<void()>> finished;
  {
    std::scoped_lock lock(pool_->mutex);
    finished.swap(pool_->finished);
  }
  for (auto &done : finished) done();
}

// --- helpers --------------------------------------------------------------------------------------

LoopFd::LoopFd(int fd) : fd_(fd) {
  if (fd >= 0) set_flags(fd);
}
void LoopFd::reset() {
  if (fd_ < 0) return;
  loop().forget(fd_);
  ::close(fd_);
  fd_ = -1;
}

Task<bool> Semaphore::acquire(Cancel *cancel) {
  while (free_ <= 0) {
    if (co_await loop().wait(waiting_, 0, cancel) == Woke::cancelled) {
      if (free_ > 0) waiting_.notify_one();  // hand on a wake-up this one will not use
      co_return false;
    }
  }
  free_--;
  co_return true;
}
void Semaphore::release() {
  if (++free_ > 0) waiting_.notify_one();
}
void Semaphore::resize(int by) {
  free_ += by;
  for (int i = 0; i < free_; i++) {
    if (!waiting_.notify_one()) break;
  }
}

}  // namespace solo
