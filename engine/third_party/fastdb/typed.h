// Typed tables: plain C++ structs in, plain C++ structs out, indexes kept for you.
//
//   struct Event {
//     uint64_t id;
//     uint64_t run;
//     uint32_t step;
//     std::string_view kind;
//   };
//   using Events = fastdb::TypedTable<Event, fastdb::Primary<&Event::id>,
//                                            fastdb::Index<&Event::run, &Event::step>>;
//
//   Events events;
//   events.open(*db, "events");
//   events.insert(w, {.id = 1, .run = 7, .step = 0, .kind = "prompt"});
//   for (const Event& e : events.where<&Event::run>(r, 7).from(10)) ...
//
// The struct is the schema. There are no macros and no generated files. A query
// names its columns, and the compiler picks the index: if none fits, it does not
// compile, because it would have to read the whole table.
//
// Fields may be integers, floats, bool, enums, std::string_view, std::string,
// arrays of numbers, Packed<number> for lists of any length, or std::optional
// of any of these except Packed. string_view and Packed point into the database instead of copying:
// from a ReadTxn they last until it ends, from a WriteTxn until its next change.
#pragma once

#include <algorithm>
#include <array>
#include <cstddef>
#include <iterator>
#include <limits>
#include <optional>
#include <ranges>
#include <span>
#include <tuple>
#include <utility>
#include <vector>

#include "fastdb.h"

namespace fastdb {

// Numbers stored inside a row, read without copying. They have no particular
// alignment there, so this reads them one at a time instead of handing out a T*.
// Compilers still turn loops over it into vector code.
template <class T>
  requires(std::is_arithmetic_v<T> && !std::is_same_v<T, long double>)
class Packed {
 public:
  Packed() = default;
  Packed(const T* p, size_t n) : p_(reinterpret_cast<const char*>(p)), n_(n) {}
  template <std::ranges::contiguous_range C>
    requires std::is_same_v<std::ranges::range_value_t<C>, T>
  Packed(const C& c) : Packed(std::ranges::data(c), std::ranges::size(c)) {}
  static Packed from_bytes(std::string_view s) {
    Packed v;
    v.p_ = s.data();
    v.n_ = s.size() / sizeof(T);
    return v;
  }

  size_t size() const { return n_; }
  bool empty() const { return n_ == 0; }
  T operator[](size_t i) const {
    T v;
    std::memcpy(&v, p_ + i * sizeof(T), sizeof(T));
    return v;
  }
  void copy_to(T* out) const {
    if (n_) std::memcpy(out, p_, n_ * sizeof(T));
  }
  std::string_view bytes() const { return {p_, n_ * sizeof(T)}; }

  struct Iterator {
    const char* p;
    T operator*() const {
      T v;
      std::memcpy(&v, p, sizeof(T));
      return v;
    }
    Iterator& operator++() { return p += sizeof(T), *this; }
    bool operator==(const Iterator&) const = default;
  };
  Iterator begin() const { return {p_}; }
  Iterator end() const { return {p_ + n_ * sizeof(T)}; }

 private:
  const char* p_ = nullptr;
  size_t n_ = 0;
};

namespace detail {

// ---- reading a struct's fields ---------------------------------------------

constexpr size_t kMaxFields = 40;

// How many fields: the most {}s it can be initialized with.
template <class T>
consteval size_t field_count() {
  if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 41;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 40;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 39;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 38;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 37;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 36;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 35;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 34;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 33;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 32;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 31;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 30;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 29;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 28;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 27;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 26;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 25;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 24;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 23;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 22;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 21;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 20;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 19;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 18;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 17;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 16;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 15;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 14;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 13;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 12;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 11;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 10;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}, {}}; }) return 9;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}, {}}; }) return 8;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}, {}}; }) return 7;
  else if constexpr (requires { T{{}, {}, {}, {}, {}, {}}; }) return 6;
  else if constexpr (requires { T{{}, {}, {}, {}, {}}; }) return 5;
  else if constexpr (requires { T{{}, {}, {}, {}}; }) return 4;
  else if constexpr (requires { T{{}, {}, {}}; }) return 3;
  else if constexpr (requires { T{{}, {}}; }) return 2;
  else if constexpr (requires { T{{}}; }) return 1;
  else return 0;
}

// References to every field, in order.
template <class T>
constexpr auto fields(T& t) {
  constexpr size_t N = field_count<std::remove_const_t<T>>();
  if constexpr (N == 1) { auto& [a0] = t; return std::tie(a0); }
  else if constexpr (N == 2) { auto& [a0, a1] = t; return std::tie(a0, a1); }
  else if constexpr (N == 3) { auto& [a0, a1, a2] = t; return std::tie(a0, a1, a2); }
  else if constexpr (N == 4) { auto& [a0, a1, a2, a3] = t; return std::tie(a0, a1, a2, a3); }
  else if constexpr (N == 5) { auto& [a0, a1, a2, a3, a4] = t; return std::tie(a0, a1, a2, a3, a4); }
  else if constexpr (N == 6) { auto& [a0, a1, a2, a3, a4, a5] = t; return std::tie(a0, a1, a2, a3, a4, a5); }
  else if constexpr (N == 7) { auto& [a0, a1, a2, a3, a4, a5, a6] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6); }
  else if constexpr (N == 8) { auto& [a0, a1, a2, a3, a4, a5, a6, a7] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7); }
  else if constexpr (N == 9) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8); }
  else if constexpr (N == 10) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9); }
  else if constexpr (N == 11) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10); }
  else if constexpr (N == 12) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11); }
  else if constexpr (N == 13) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12); }
  else if constexpr (N == 14) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13); }
  else if constexpr (N == 15) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14); }
  else if constexpr (N == 16) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15); }
  else if constexpr (N == 17) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16); }
  else if constexpr (N == 18) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17); }
  else if constexpr (N == 19) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18); }
  else if constexpr (N == 20) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19); }
  else if constexpr (N == 21) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20); }
  else if constexpr (N == 22) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21); }
  else if constexpr (N == 23) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22); }
  else if constexpr (N == 24) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23); }
  else if constexpr (N == 25) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24); }
  else if constexpr (N == 26) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25); }
  else if constexpr (N == 27) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26); }
  else if constexpr (N == 28) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27); }
  else if constexpr (N == 29) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28); }
  else if constexpr (N == 30) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29); }
  else if constexpr (N == 31) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30); }
  else if constexpr (N == 32) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31); }
  else if constexpr (N == 33) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32); }
  else if constexpr (N == 34) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32, a33] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32, a33); }
  else if constexpr (N == 35) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32, a33, a34] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32, a33, a34); }
  else if constexpr (N == 36) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32, a33, a34, a35] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32, a33, a34, a35); }
  else if constexpr (N == 37) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32, a33, a34, a35, a36] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32, a33, a34, a35, a36); }
  else if constexpr (N == 38) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32, a33, a34, a35, a36, a37] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32, a33, a34, a35, a36, a37); }
  else if constexpr (N == 39) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32, a33, a34, a35, a36, a37, a38] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32, a33, a34, a35, a36, a37, a38); }
  else if constexpr (N == 40) { auto& [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32, a33, a34, a35, a36, a37, a38, a39] = t; return std::tie(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13, a14, a15, a16, a17, a18, a19, a20, a21, a22, a23, a24, a25, a26, a27, a28, a29, a30, a31, a32, a33, a34, a35, a36, a37, a38, a39); }
}

// A place for a T without there being one. It is only ever pointed into, to learn
// field names and positions while compiling, and leaves nothing in the program.
template <class T>
union Nowhere {
  char none;
  T row;
  constexpr Nowhere() : none{} {}
  constexpr ~Nowhere() {}
};
template <class T>
inline constexpr Nowhere<T> nowhere{};

template <class T, size_t I>
consteval auto field_ptr() {
  return &std::get<I>(fields(nowhere<T>.row));
}
template <class T, auto M>
consteval size_t field_index() {
  size_t r = 0;
  [&]<size_t... I>(std::index_sequence<I...>) {
    ((static_cast<const void*>(field_ptr<T, I>()) == static_cast<const void*>(&(nowhere<T>.row.*M)) ? void(r = I) : void()), ...);
  }(std::make_index_sequence<field_count<T>()>{});
  return r;
}

template <class P>
struct Box {
  const P* p;
};
template <class P>
Box(const P*) -> Box<P>;
template <auto B>
consteval std::string_view spelled() {
  return __PRETTY_FUNCTION__;
}
consteval bool in_word(char c) {
  return c == '_' || (c >= '0' && c <= '9') || (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');
}
template <class T, size_t I>
consteval std::string_view field_name() {
  std::string_view s = spelled<Box{field_ptr<T, I>()}>();
  s = s.substr(s.rfind("nowhere"));
  size_t e = s.find('}');
  while (!in_word(s[e - 1])) e--;
  size_t b = e;
  while (in_word(s[b - 1])) b--;
  return s.substr(b, e - b);
}

template <size_t N>
struct Text {
  char s[N];
  consteval Text(const char (&a)[N]) { std::copy_n(a, N, s); }
};

// ---- how each type is stored, and how it sorts ------------------------------

template <class T>
concept Scalar = (std::is_arithmetic_v<T> && !std::is_same_v<T, long double> && !std::is_same_v<T, wchar_t>) || std::is_enum_v<T>;

template <class T>
struct plain {
  using type = T;
};
template <class T>
  requires std::is_enum_v<T>
struct plain<T> : std::underlying_type<T> {};
template <class T>
using plain_t = typename plain<T>::type;

template <Scalar T>
std::string scalar_name() {
  using P = plain_t<T>;
  if constexpr (std::is_same_v<P, bool>) return "bool";
  else if constexpr (std::is_same_v<P, char>) return "char";
  else return (std::is_floating_point_v<P> ? "f" : std::is_signed_v<P> ? "i" : "u") + std::to_string(sizeof(P) * 8);
}

template <size_t Cap>
struct KeyBytes {
  uint32_t n = 0;
  bool cut = false;  // did not fit
  char b[Cap];
  KeyBytes() {}  // leaves b uninitialized
  KeyBytes(const KeyBytes& o) : n(o.n), cut(o.cut) { std::memcpy(b, o.b, n); }
  KeyBytes& operator=(const KeyBytes& o) {
    n = o.n, cut = o.cut;
    std::memmove(b, o.b, n);
    return *this;
  }
  void add(const char* p, size_t k) {
    if (k > Cap - n) k = Cap - n, cut = true;
    if (k) std::memcpy(b + n, p, k);
    n += static_cast<uint32_t>(k);
  }
  std::string_view view() const { return {b, n}; }
  Key key() const { return Key(view()); }
  bool ok() const { return !cut && n <= 512; }
};

// Bytes that memcmp puts in the same order as the numbers.
template <Scalar T, class Out>
void add_scalar(Out& out, T value) {
  using P = plain_t<T>;
  P v = static_cast<P>(value);
  uint64_t x;
  if constexpr (std::is_floating_point_v<P>) {
    using U = std::conditional_t<sizeof(P) == 4, uint32_t, uint64_t>;
    if (v == 0) v = 0;                                    // -0.0 equals 0.0
    if (v != v) v = std::numeric_limits<P>::quiet_NaN();  // all NaNs are one value, after +inf
    constexpr U sign = U{1} << (sizeof(U) * 8 - 1);
    U u = std::bit_cast<U>(v);
    x = v == v && (u & sign) ? static_cast<U>(~u) : static_cast<U>((u & ~sign) | sign);
  } else if constexpr (std::is_same_v<P, bool> || std::is_same_v<P, char>) {
    x = static_cast<unsigned char>(v);  // char is signed on some machines and not on others
  } else if constexpr (std::is_signed_v<P>) {
    using U = std::make_unsigned_t<P>;
    x = static_cast<U>(static_cast<U>(v) ^ static_cast<U>(U{1} << (sizeof(U) * 8 - 1)));
  } else {
    x = static_cast<uint64_t>(v);
  }
  uint64_t be = Key::to_be(x << (64 - 8 * sizeof(P)));
  out.add(reinterpret_cast<const char*>(&be), sizeof(P));
}

// Zeros are escaped and the end is marked, so that columns after it still sort
// correctly. The last column of a key needs neither.
template <class Out>
void add_text(Out& out, std::string_view s, bool raw, bool open_ended = false) {
  if (raw) return out.add(s.data(), s.size());
  while (!s.empty()) {
    const void* z = std::memchr(s.data(), 0, s.size());
    size_t k = z ? static_cast<size_t>(static_cast<const char*>(z) - s.data()) + 1 : s.size();
    out.add(s.data(), k);
    if (z) out.add("\xff", 1);
    s.remove_prefix(k);
  }
  if (!open_ended) out.add("\0", 2);
}

// Field<M>: `fixed` bytes at a set place in the row. Those with `var` also keep
// bytes after the fixed part, whose end the fixed part records. `key_size` is 0
// when keys vary in length. Arg is what callers pass to look one up.
template <class M>
struct Field {
  static constexpr bool stored = false, keyed = false, var = false, nullable = false, text = false;
  static constexpr uint32_t fixed = 0, key_size = 0;
  struct Arg {};
};

template <Scalar M>
struct Field<M> {
  static constexpr bool stored = true, keyed = true, var = false, nullable = false, text = false;
  static constexpr uint32_t fixed = sizeof(M), key_size = sizeof(M);
  using Arg = M;
  static std::string name() { return scalar_name<M>(); }
  static void store(char* p, const M& v) { std::memcpy(p, &v, sizeof v); }
  static void load(const char* p, M& v) { std::memcpy(&v, p, sizeof v); }
  template <class Out>
  static void key(Out& o, const Arg& v, bool) {
    add_scalar(o, v);
  }
};

template <Scalar S, size_t N>
struct Field<std::array<S, N>> {
  using M = std::array<S, N>;
  static constexpr bool stored = true, keyed = true, var = false, nullable = false, text = false;
  static constexpr uint32_t fixed = sizeof(S) * N, key_size = sizeof(S) * N;
  using Arg = M;
  static std::string name() { return scalar_name<S>() + "[" + std::to_string(N) + "]"; }
  static void store(char* p, const M& v) { std::memcpy(p, v.data(), fixed); }
  static void load(const char* p, M& v) { std::memcpy(v.data(), p, fixed); }
  template <class Out>
  static void key(Out& o, const Arg& v, bool) {
    for (const S& s : v) add_scalar(o, s);
  }
};

template <class M>
  requires(std::is_same_v<M, std::string_view> || std::is_same_v<M, std::string>)
struct Field<M> {
  static constexpr bool stored = true, keyed = true, var = true, nullable = false, text = true;
  static constexpr uint32_t fixed = 4, key_size = 0;
  using Arg = std::string_view;
  static std::string name() { return "text"; }
  static std::string_view bytes(const M& v) { return v; }
  static void set(M& v, std::string_view s) { v = M(s); }
  template <class Out>
  static void key(Out& o, const Arg& v, bool raw) {
    add_text(o, v, raw);
  }
};

// The same as std::array, except that C arrays cannot be passed around as keys.
template <Scalar S, size_t N>
struct Field<S[N]> {
  static constexpr bool stored = true, keyed = false, var = false, nullable = false, text = false;
  static constexpr uint32_t fixed = sizeof(S) * N, key_size = 0;
  struct Arg {};
  static std::string name() { return Field<std::array<S, N>>::name(); }
  static void store(char* p, const S (&v)[N]) { std::memcpy(p, v, fixed); }
  static void load(const char* p, S (&v)[N]) { std::memcpy(v, p, fixed); }
};

template <class T>
struct Field<Packed<T>> {
  static constexpr bool stored = true, keyed = false, var = true, nullable = false, text = false;
  static constexpr uint32_t fixed = 4, key_size = 0;
  struct Arg {};
  static std::string name() { return scalar_name<T>() + "[]"; }
  static std::string_view bytes(const Packed<T>& v) { return v.bytes(); }
  static void set(Packed<T>& v, std::string_view s) { v = Packed<T>::from_bytes(s); }
};

template <class S>
  requires(Field<S>::stored && Field<S>::keyed && !Field<S>::nullable)
struct Field<std::optional<S>> {
  using M = std::optional<S>;
  using F = Field<S>;
  static constexpr bool stored = true, keyed = true, var = F::var, nullable = true, text = F::text;
  static constexpr uint32_t fixed = F::fixed + 1, key_size = 0;
  using Arg = std::optional<typename F::Arg>;
  static std::string name() { return F::name() + "?"; }
  static void store(char* p, const M& v) {
    p[F::fixed] = v.has_value();
    if (v) F::store(p, *v);
    else std::memset(p, 0, F::fixed);
  }
  static void load(const char* p, M& v) {
    if (p[F::fixed]) F::load(p, v.emplace());
    else v.reset();
  }
  static std::string_view bytes(const M& v) { return v ? F::bytes(*v) : std::string_view(); }
  static void set(M& v, std::string_view s) { F::set(v.emplace(), s); }
  template <class Out>
  static void key(Out& o, const Arg& v, bool raw) {  // empty sorts before everything
    o.add(v ? "\1" : "\0", 1);
    if (v) F::key(o, *v, raw);
  }
};

// ---- rows ------------------------------------------------------------------
//
// [2 bytes: size of the fixed part] [fixed part] [variable bytes, in field order]
//
// New fields go at the end. During migration a shorter row is decoded with
// the new defaults and saved once, so future changes cannot move its indexes.

template <class R>
struct Layout {
  static constexpr size_t N = field_count<R>();
  using Refs = decltype(fields(std::declval<R&>()));
  template <size_t I>
  using type = std::remove_reference_t<std::tuple_element_t<I, Refs>>;
  template <size_t I>
  using F = Field<type<I>>;
  static constexpr bool ok = []<size_t... I>(std::index_sequence<I...>) { return (F<I>::stored && ...); }(std::make_index_sequence<N>{});

  static constexpr auto offsets = []<size_t... I>(std::index_sequence<I...>) {
    std::array<uint32_t, N + 1> o{};
    if constexpr (ok) ((o[I + 1] = o[I] + F<I>::fixed), ...);
    return o;
  }(std::make_index_sequence<N>{});
  static constexpr uint32_t fixed = offsets[N];
  static constexpr auto var_before = []<size_t... I>(std::index_sequence<I...>) {
    std::array<int, N> b{};
    int last = -1;
    if constexpr (ok) ((b[I] = last, last = F<I>::var ? int(I) : last), ...);
    return b;
  }(std::make_index_sequence<N>{});
};

class RowBytes {
 public:
  template <class R>
  explicit RowBytes(const R& row) {
    using L = Layout<R>;
    const auto f = fields(row);
    [&]<size_t... I>(std::index_sequence<I...>) {
      // Reject an oversized row before copying any variable-length data.
      // Several individually legal fields can exceed the engine limit together.
      n_ = 2 + L::fixed;
      if (!(add_size<typename L::template F<I>>(std::get<I>(f)) && ...)) return;
      p_ = small_;
      if (n_ > sizeof small_) big_ = std::make_unique_for_overwrite<char[]>(n_), p_ = big_.get();
      uint16_t h = static_cast<uint16_t>(L::fixed);
      std::memcpy(p_, &h, 2);
      uint32_t end = 0;
      (put<typename L::template F<I>>(p_ + 2 + L::offsets[I], p_ + 2 + L::fixed, end, std::get<I>(f)), ...);
    }(std::make_index_sequence<L::N>{});
  }
  bool ok() const { return p_ != nullptr; }
  std::string_view view() const { return {p_, n_}; }

 private:
  template <class F, class M>
  bool add_size(const M& v) {
    if constexpr (F::var) {
      size_t bytes = F::bytes(v).size();
      if (bytes > kMaxValue - n_) return false;
      n_ += bytes;
    }
    return true;
  }
  template <class F, class M>
  static void put(char* at, char* var, uint32_t& end, const M& v) {
    if constexpr (F::var) {
      std::string_view s = F::bytes(v);
      if (!s.empty()) std::memcpy(var + end, s.data(), s.size());
      end += static_cast<uint32_t>(s.size());
      std::memcpy(at, &end, 4);
      if constexpr (F::nullable) at[4] = v.has_value();
    } else {
      F::store(at, v);
    }
  }
  char* p_ = nullptr;
  size_t n_;
  std::unique_ptr<char[]> big_;
  char small_[1024];
};

template <class R>
R decode(std::string_view bytes) {
  using L = Layout<R>;
  R row{};
  if (bytes.size() < 2) return row;
  uint16_t have;
  std::memcpy(&have, bytes.data(), 2);
  if (bytes.size() < 2u + have) return row;
  auto f = fields(row);
  auto read = [&]<size_t I>(std::integral_constant<size_t, I>, uint32_t fixed) {
    using F = typename L::template F<I>;
    const char* p = bytes.data() + 2;
    if (L::offsets[I + 1] > fixed) return;  // written before this field existed
    if constexpr (F::var) {
      const char* var = p + fixed;
      size_t total = bytes.size() - 2 - fixed;
      uint32_t from = 0, to;
      std::memcpy(&to, p + L::offsets[I], 4);
      if constexpr (L::var_before[I] >= 0) std::memcpy(&from, p + L::offsets[static_cast<size_t>(L::var_before[I])], 4);
      if (from > to || to > total) return;
      if constexpr (F::nullable)
        if (!p[L::offsets[I] + 4]) return std::get<I>(f).reset();
      F::set(std::get<I>(f), {var + from, to - from});
    } else {
      F::load(p + L::offsets[I], std::get<I>(f));
    }
  };
  [&]<size_t... I>(std::index_sequence<I...>) {
    if (have == L::fixed) (read(std::integral_constant<size_t, I>{}, L::fixed), ...);  // offsets known while compiling
    else (read(std::integral_constant<size_t, I>{}, have), ...);
  }(std::make_index_sequence<L::N>{});
  return row;
}

// ---- columns and indexes ---------------------------------------------------

template <class T>
struct member;
template <class R, class M>
struct member<M R::*> {
  using row = R;
  using type = M;
};

template <auto P>
struct Column {
  static_assert(std::is_member_object_pointer_v<decltype(P)>, "fastdb: name a column as &Row::field");
  using R = typename member<decltype(P)>::row;
  using M = typename member<decltype(P)>::type;
  using F = Field<M>;
  static constexpr auto ptr = P;
};

template <class... C>
struct List {
  static constexpr size_t size = sizeof...(C);
  static constexpr bool nullable = (C::F::nullable || ...);
  static constexpr bool keyed = (C::F::keyed && ...);
  static constexpr uint32_t key_size = [] {  // 0 when it varies
    if constexpr (((C::F::key_size > 0) && ...)) return (C::F::key_size + ... + 0u);
    else return 0u;
  }();
};
template <class A, class B>
struct join;
template <class... A, class... B>
struct join<List<A...>, List<B...>> {
  using type = List<A..., B...>;
};
template <class A, class B>
constexpr bool starts = false;
template <class... B>
constexpr bool starts<List<>, List<B...>> = true;
template <class X, class... A, class... B>
constexpr bool starts<List<X, A...>, List<X, B...>> = starts<List<A...>, List<B...>>;
template <size_t I, class L>
struct nth;
template <size_t I, class... C>
struct nth<I, List<C...>> : std::tuple_element<I, std::tuple<C...>> {};

struct NoColumn {
  struct F {
    struct Arg {};
    static constexpr bool text = false;
  };
};
template <size_t I, class L>
struct nth_or {
  using type = NoColumn;
};
template <size_t I, class L>
  requires(I < L::size)
struct nth_or<I, L> : nth<I, L> {};

enum class Kind { Primary, Index, Unique };

// How one index lays out its keys. A plain index ends each key with the primary
// key, which tells equal values apart and leads back to the row. A unique one
// keeps the primary key as its value. As in SQL, empty values never clash.
template <class Own_, class Pk, Kind K>
struct Path {
  using Own = Own_;
  static constexpr Kind kind = K;
  using Columns = typename std::conditional_t<K == Kind::Index, join<Own, Pk>, std::type_identity<Own>>::type;
  static constexpr bool raw_end = K != Kind::Unique || !Own::nullable;
  static constexpr bool pk_moves = K == Kind::Index && Pk::key_size == 0;  // the key's tail varies in length
  // Bounds need a byte more than keys, and must be longer than any key that fits.
  static constexpr size_t cap = Columns::key_size ? Columns::key_size + 1 : 520;
  using Bytes = KeyBytes<cap>;

  template <size_t I, class Out, class Arg>
  static void add(Out& o, const Arg& v) {
    nth<I, Columns>::type::F::key(o, v, raw_end && I + 1 == Columns::size);
  }
  template <class R>
  static void encode(Bytes& o, const R& row, uint32_t* pk_at) {
    [&]<size_t... I>(std::index_sequence<I...>) {
      ((I == Own::size ? void(*pk_at = o.n) : void(), add<I>(o, typename nth<I, Columns>::type::F::Arg(row.*nth<I, Columns>::type::ptr))), ...);
    }(std::make_index_sequence<Columns::size>{});
    if constexpr (K == Kind::Unique && Own::nullable)
      if (has_empty(row, Own{}))
        [&]<class... C>(List<C...>) { (C::F::key(o, typename C::F::Arg(row.*C::ptr), false), ...); }(Pk{});
  }
  template <class R, class... C>
  static bool has_empty(const R& row, List<C...>) {
    return (is_empty<C>(row) || ...);
  }
  template <class C, class R>
  static bool is_empty(const R& row) {
    if constexpr (C::F::nullable) return !(row.*C::ptr).has_value();
    else return false;
  }
};

// ---- schemas ---------------------------------------------------------------

struct Shape {
  struct Col {
    std::string name, type;
  };
  std::vector<Col> cols;
  std::string primary;               // field numbers: "0" or "0,2"
  std::vector<std::string> indexes;  // "i1,2" or "u3"
  bool complete = false;  // legacy tables may contain rows with fewer fields

  std::string text() const {
    std::string s = "fastdb-table 1\nrows complete\n";
    for (const Col& c : cols) s += "field " + c.name + " " + c.type + "\n";
    s += "primary " + primary + "\n";
    for (const std::string& i : indexes) s += "index " + i + "\n";
    return s;
  }
  static bool parse(std::string_view t, Shape* out) {
    if (!t.starts_with("fastdb-table 1\n")) return false;
    while (!t.empty()) {
      size_t nl = t.find('\n');
      if (nl == t.npos) return false;
      std::string_view line = t.substr(0, nl);
      t.remove_prefix(nl + 1);
      size_t a = line.find(' '), b = line.rfind(' ');
      if (a == line.npos) return false;
      std::string_view what = line.substr(0, a), rest = line.substr(a + 1);
      if (what == "field") out->cols.push_back({std::string(line.substr(a + 1, b - a - 1)), std::string(line.substr(b + 1))});
      else if (what == "primary") out->primary = rest;
      else if (what == "index") out->indexes.emplace_back(rest);
      else if (line == "rows complete") out->complete = true;
    }
    return true;
  }
};

// Whether rows written as `old` can be read as `now`. Anything that could mix up
// data without anyone noticing is refused.
inline bool compatible(const Shape& old, const Shape& now, const std::vector<std::pair<std::string, std::string>>& renamed, std::string* why) {
  if (now.cols.size() < old.cols.size())
    return *why = "the table has " + std::to_string(old.cols.size()) + " fields but the struct has " + std::to_string(now.cols.size()) +
                  ". Fields cannot be removed; is this an older version of the program?",
           false;
  for (size_t i = 0; i < old.cols.size(); i++) {
    const Shape::Col &a = old.cols[i], &b = now.cols[i];
    bool same = a.name == b.name;
    for (const auto& [to, from] : renamed) same |= to == b.name && from == a.name;
    if (!same)
      return *why = "field " + std::to_string(i + 1) + " is '" + a.name + "' in the table and '" + b.name +
                    "' in the struct. New fields go at the end. If only the name changed, add Renamed<&Row::" + b.name + ", \"" + a.name + "\">.",
             false;
    if (a.type != b.type) return *why = "field '" + b.name + "' is " + a.type + " in the table and " + b.type + " in the struct.", false;
  }
  if (old.primary != now.primary) return *why = "the primary key has changed.", false;
  return true;
}

inline std::string index_table(std::string_view table, const std::string& index) {
  std::string s = std::string(table) + "#" + index;
  if (s.size() <= 31) return s;
  uint32_t h = 2166136261u;
  for (char c : index) h = (h ^ static_cast<unsigned char>(c)) * 16777619u;
  s = std::string(table) + "#~";
  for (int i = 0; i < 8; i++) s += "0123456789abcdef"[h >> (28 - 4 * i) & 15];
  return s;
}

// The first key after every key that starts with b. False if there is none.
template <size_t Cap>
bool after_prefix(KeyBytes<Cap>& k) {
  while (k.n && static_cast<unsigned char>(k.b[k.n - 1]) == 0xff) k.n--;
  if (!k.n) return false;
  k.b[k.n - 1] = static_cast<char>(k.b[k.n - 1] + 1);
  return true;
}

template <class L>
struct key_arg;
template <class... C>
struct key_arg<List<C...>> {
  using type = std::tuple<typename C::F::Arg...>;
};
template <class C>
struct key_arg<List<C>> {
  using type = typename C::F::Arg;
};

template <class>
constexpr bool all_different = true;
template <class A, class... B>
constexpr bool all_different<std::tuple<A, B...>> = (!std::is_same_v<A, B> && ...) && all_different<std::tuple<B...>>;

#ifndef FASTDB_CLIP
#if defined(__APPLE__) && defined(__aarch64__)
#define FASTDB_CLIP FASTDB_CURSOR
#else
#define FASTDB_CLIP 0
#endif
#endif

// Primary iteration on a frozen tree has one row per slot. Consume the
// limit a leaf at a time. The cursor is private to the iterator and its
// current leaf has already been clipped by both query bounds.
struct PageHint {
  static Lookup primary(const Cursor& c) { return Lookup(c.base_, c.root_); }

  // Called on a live entry with a positive remaining limit. On return
  // left counts only rows allowed beyond this leaf.
  static void clip(Cursor& c, uint64_t& left) {
    const auto n = left == 1 ? 1 : std::min<uint64_t>(left, c.end_ - c.cur_);
    c.end_ = c.cur_ + n;
    left -= n;
  }
  static void step(Cursor& c, uint64_t& left) {
    if (!c.cur_ || ++c.cur_ != c.end_) return;
    if (!left) c.cur_ = nullptr;
    else if (c.forward()) clip(c, left);
  }

  // Estimate result capacity on a private copy of the active path.
  template <class Iterator>
  static size_t available(const Iterator& it) {
    static_assert(Iterator::kForwardPrimary);
    if (it == std::default_sentinel) return 0;
    const Cursor& c = it.c_;
    size_t n = static_cast<size_t>(c.end_ - c.cur_);
    const size_t wanted = std::min<uint64_t>(it.left_ + (Iterator::kClip ? n : 0), 256);
    if (n < wanted && c.more_right_) {
      // Later leaves are strictly above the current key. Only the
      // upper bound can still clip them. Copy just the active path.
      int depth = c.depth_;
      while (depth && c.lv_[depth - 1].i == c.lv_[depth - 1].p->n) --depth;
      if (!depth) return n;
      Cursor scan(c.base_, c.root_, nullptr, c.has_hi_ ? &c.hi_ : nullptr);
      scan.more_right_ = true;
      scan.depth_ = depth;
      std::copy_n(c.lv_, depth, scan.lv_);
      while (n < wanted && scan.forward())
        n += static_cast<size_t>(scan.end_ - scan.cur_);
    }
    return std::min(n, wanted);
  }
};

}  // namespace detail

template <auto... M>
struct Primary {};
template <auto... M>
struct Index {};
template <auto... M>
struct Unique {};
// This field used to have another name: Renamed<&Event::body, "text">.
template <auto M, detail::Text Old>
struct Renamed {};

template <class Row, class PrimaryKey, class... Extras>
class TypedTable;

// Rows from one index, in its order. Loop over it, or narrow it first. Each step
// returns a new range, and the values it takes belong to the next column of the
// index, or of the primary key once the index's own are used up.
template <class Table_, class Txn, size_t At, size_t K, bool Reversed>
class Range {
  using T = Table_;
  using Path = typename T::template PathAt<At>;
  using Columns = typename Path::Columns;
  using Next = typename detail::nth_or<K, Columns>::type::F;
  using Row = typename T::Row;
  static constexpr bool kMore = K < Columns::size;
  static constexpr bool kRaw = Path::raw_end && K + 1 == Columns::size;  // next column's text is stored bare

 public:
  using Value = typename Next::Arg;

  Range from(const Value& v) const requires kMore { return with_lo(v, false); }     // >=
  Range after(const Value& v) const requires kMore { return with_lo(v, true); }     // >
  Range until(const Value& v) const requires kMore { return with_hi(v, false); }    // <
  Range through(const Value& v) const requires kMore { return with_hi(v, true); }   // <=
  Range starts_with(std::string_view s) const requires(kMore && Next::text) {
    Range r = *this;
    r.lo_.n = plen_;
    if constexpr (Next::nullable) r.lo_.add("\1", 1);
    detail::add_text(r.lo_, s, kRaw, true);
    r.has_lo_ = true;
    r.hi_ = r.lo_;
    r.has_hi_ = detail::after_prefix(r.hi_);
    return r;
  }
  // The next column equals v.
  auto eq(const Value& v) const requires kMore {
    Range<T, Txn, At, K + 1, Reversed> r(*t_, *x_);
    r.limit_ = limit_;
    r.lo_ = lo_;
    r.lo_.n = plen_;
    Path::template add<K>(r.lo_, v);
    r.plen_ = r.lo_.n;
    r.has_lo_ = true;
    r.hi_ = r.lo_;
    r.has_hi_ = step_past(r.hi_);
    return r;
  }
  auto reverse() const {
    Range<T, Txn, At, K, !Reversed> r(*t_, *x_);
    r.lo_ = lo_, r.hi_ = hi_, r.has_lo_ = has_lo_, r.has_hi_ = has_hi_, r.plen_ = plen_, r.limit_ = limit_;
    return r;
  }
  Range limit(uint64_t n) const {
    Range r = *this;
    r.limit_ = std::min(limit_, n);
    return r;
  }

  std::optional<Row> first() const {
    Iterator i = begin();
    if (i == end()) return std::nullopt;
    return *i;
  }
  bool empty() const { return limit_ == 0 || !cursor().first(); }
  uint64_t count() const {  // looks at the index only
    if (!has_lo_ && !has_hi_) return std::min(limit_, x_->count(t_->template raw<At>()));
    Cursor c = cursor();
    return c.first() ? std::min(limit_, c.remaining()) : 0;
  }

  // Changing the table inside a loop over a WriteTxn is safe: the loop carries on
  // from the key it had reached. Rows that a change moves further along the same
  // index are met again there.
  //
  // Rows reached through an index are scattered, and each is a trip to memory. In
  // a ReadTxn, where nothing can change, the loop finds up to 16 rows ahead so that
  // those trips overlap. It starts with one, so reading only the first costs no more.
  class Iterator {
    static constexpr bool kForwardPrimary = At == 0 && !Reversed;
    static constexpr bool kWrites = std::is_same_v<Txn, WriteTxn>;
    static constexpr bool kPrimaryRead = FASTDB_CLIP && At == 0 && !kWrites;
    static constexpr bool kClip = kPrimaryRead && !Reversed;
    static constexpr size_t kPk = T::kPkSize;
    static constexpr size_t kAhead = !kWrites && At != 0 && kPk > 0 && kPk <= 32 ? 16 : 0;
    struct Nothing {};
    struct Ahead {
      std::string_view rows[kAhead ? kAhead : 1];
      size_t at = 0, n = 0, want = 1;
      bool more = false;
    };

   public:
    using value_type = Row;
    using difference_type = std::ptrdiff_t;
    using iterator_concept = std::input_iterator_tag;

    Row operator*() const {
      if constexpr (At == 0) return detail::decode<Row>(c_.value());
      else if constexpr (kAhead > 0) return detail::decode<Row>(ahead_.rows[ahead_.at]);
      else return detail::decode<Row>(row_);
    }
    Iterator& operator++() {
      if constexpr (kAhead > 0) {
        if (++ahead_.at == ahead_.n) look_ahead();
        return *this;
      }
      if constexpr (kClip) {
        detail::PageHint::step(c_, left_);
        return *this;
      }
      if (--left_ == 0) return live_ = false, *this;
      if constexpr (kWrites) {
        if (r_->x_->changes() != seen_) {
          c_ = r_->cursor();
          rows_ = r_->x_->lookup(r_->t_->template raw<0>());
          Key k = at_.key();
          if constexpr (Reversed) live_ = c_.seek_before(k);
          else live_ = c_.seek(k) && (c_.key() != at_.view() || c_.next());
          settle();
          return *this;
        }
      }
      live_ = step();
      settle();
      return *this;
    }
    void operator++(int) { ++*this; }
    bool operator==(std::default_sentinel_t) const {
      if constexpr (kClip) return !c_.valid();
      return !live_;
    }

   private:
    friend class Range;
    friend struct detail::PageHint;
    explicit Iterator(const Range* r)
        : r_(r), c_(r->cursor()),
          rows_(kPrimaryRead ? detail::PageHint::primary(c_) : r->x_->lookup(r->t_->template raw<0>())),
          left_(r->limit_) {
      live_ = left_ && (Reversed ? c_.last() : c_.first());
      if constexpr (kClip) {
        if (live_) detail::PageHint::clip(c_, left_);
      } else if constexpr (kAhead > 0) ahead_.more = live_, look_ahead();
      else settle();
    }
    bool step() { return Reversed ? c_.prev() : c_.next(); }
    void settle() {
      if constexpr (At != 0)
        while (live_ && !rows_.get(Key(T::template pk_of<At>(c_)), &row_)) live_ = step();
      if constexpr (kWrites) {
        seen_ = r_->x_->changes();
        at_.n = 0;
        if (live_) at_.add(c_.key().data(), c_.key().size());
      }
    }
    void look_ahead() {
      Ahead& a = ahead_;
      a.at = a.n = 0;
      while (a.n == 0 && a.more && left_) {
        const size_t want = static_cast<size_t>(std::min<uint64_t>(a.want, left_));
        if (FASTDB_BATCH && want >= 8) {
          gather(want);
        } else {
          // Preserve the inexpensive original split for small limits/top-k.
          char keys[kAhead][kPk];
          const detail::Page* leaf[kAhead];
          size_t m = 0;
          while (m < want && a.more) {
            std::memcpy(keys[m], T::template pk_of<At>(c_).data(), kPk);
            leaf[m] = rows_.leaf(Key(std::string_view(keys[m], kPk)));
            m++;
            a.more = step();
          }
          for (size_t i = 0; i < m; i++)
            if (rows_.find(leaf[i], Key(std::string_view(keys[i], kPk)), &a.rows[a.n])) ++a.n;
        }
        if constexpr (FASTDB_PREFETCH) {
          for (size_t i = 0; i < a.n; ++i) {
            auto row = a.rows[i];
            __builtin_prefetch(row.data());
            if (row.size() > 64) __builtin_prefetch(row.data() + 64);
          }
        }
        left_ -= a.n;
        a.want = std::min(kAhead, a.want * 2);
      }
      live_ = a.n > 0;
    }
    void gather(size_t want) {
      Ahead& a = ahead_;
      char keys[kAhead][kPk];
      auto queries = []<size_t... I>(std::index_sequence<I...>) {
        return std::array<Key, sizeof...(I)>{Key(I)...};
      }(std::make_index_sequence<kAhead>{});
      std::optional<std::string_view> values[kAhead];
      size_t m = 0;
      while (m < want && a.more) {
        std::memcpy(keys[m], T::template pk_of<At>(c_).data(), kPk);
        queries[m] = Key(std::string_view(keys[m], kPk));
        ++m;
        a.more = step();
      }
      (void)rows_.get_many({queries.data(),m}, {values,m});
      for (size_t i = 0; i < m; ++i)
        if (values[i]) a.rows[a.n++] = *values[i];
    }
    const Range* r_;
    Cursor c_;
    Lookup rows_;
    std::string_view row_;
    uint64_t left_;
    uint64_t seen_ = 0;
    [[no_unique_address]] std::conditional_t<kWrites, typename Path::Bytes, Nothing> at_;
    [[no_unique_address]] std::conditional_t<(kAhead > 0), Ahead, Nothing> ahead_;
    bool live_;
  };
  Iterator begin() const { return Iterator(this); }
  std::default_sentinel_t end() const { return {}; }

 private:
  template <class, class, size_t, size_t, bool>
  friend class Range;
  friend T;
  Range(const T& t, const Txn& x) : t_(&t), x_(&x) {}

  // The next key after all those whose next column is what b ends with.
  static bool step_past(typename Path::Bytes& b) {
    if constexpr (kRaw && Next::text) return b.add("\0", 1), true;
    else return detail::after_prefix(b);
  }
  Range with_lo(const Value& v, bool past) const {
    Range r = *this;
    r.lo_.n = plen_;
    Path::template add<K>(r.lo_, v);
    r.has_lo_ = true;
    if (past && !step_past(r.lo_)) r.limit_ = 0;
    return r;
  }
  Range with_hi(const Value& v, bool past) const {
    Range r = *this;
    r.hi_ = lo_;
    r.hi_.n = plen_;
    Path::template add<K>(r.hi_, v);
    r.has_hi_ = !past || step_past(r.hi_);
    return r;
  }
  Cursor cursor() const {
    Key lo = lo_.key(), hi = hi_.key();
    return x_->cursor(t_->template raw<At>(), has_lo_ ? &lo : nullptr, has_hi_ ? &hi : nullptr);
  }
  const T* t_;
  const Txn* x_;
  typename Path::Bytes lo_, hi_;  // lo_ always begins with the columns fixed by eq
  uint32_t plen_ = 0;
  bool has_lo_ = false, has_hi_ = false;
  uint64_t limit_ = std::numeric_limits<uint64_t>::max();
};

template <class Row_, auto... Pk, class... Extras>
class TypedTable<Row_, Primary<Pk...>, Extras...> {
  static_assert(std::is_aggregate_v<Row_>, "fastdb: a row must be a plain struct, without constructors, private members or base classes");
  static_assert(!std::is_aggregate_v<Row_> || (detail::field_count<Row_>() > 0 && detail::field_count<Row_>() <= detail::kMaxFields), "fastdb: a row must have 1 to 40 fields");
  using L = detail::Layout<Row_>;
  static_assert(L::ok, "fastdb: a field has a type that cannot be stored. Use numbers, bool, enums, std::string_view, std::string, arrays of numbers, fastdb::Packed or std::optional");
  static_assert(L::fixed <= 65535, "fastdb: the row's fixed-size fields are too large. Use Packed for big arrays");
  static_assert(sizeof...(Pk) > 0, "fastdb: Primary<> needs at least one column");

  template <class>
  struct extra;
  template <auto... M>
  struct extra<Index<M...>> {
    using path = std::tuple<detail::Path<detail::List<detail::Column<M>...>, detail::List<detail::Column<Pk>...>, detail::Kind::Index>>;
  };
  template <auto... M>
  struct extra<Unique<M...>> {
    using path = std::tuple<detail::Path<detail::List<detail::Column<M>...>, detail::List<detail::Column<Pk>...>, detail::Kind::Unique>>;
  };
  template <auto M, detail::Text Old>
  struct extra<Renamed<M, Old>> {
    using path = std::tuple<>;
  };
  using PkList = detail::List<detail::Column<Pk>...>;
  using Paths = decltype(std::tuple_cat(std::declval<std::tuple<detail::Path<PkList, PkList, detail::Kind::Primary>>>(), std::declval<typename extra<Extras>::path>()...));
  static constexpr size_t kPaths = std::tuple_size_v<Paths>;
  static_assert([]<class... P>(std::type_identity<std::tuple<P...>>) { return (P::Columns::keyed && ...); }(std::type_identity<Paths>{}),
                "fastdb: Packed fields and C arrays cannot be part of a key or an index. std::array can");
  static_assert(detail::all_different<Paths>, "fastdb: the same index is listed twice");

 public:
  using Row = Row_;
  // What names one row: the key's value, or for several columns a std::tuple,
  // which can be written {a, b}.
  using KeyArg = typename detail::key_arg<PkList>::type;
  template <size_t I>
  using PathAt = std::tuple_element_t<I, Paths>;

  // Creates the table, or checks that the one on disk matches the struct. Fields
  // added at the end are fine, and indexes are built or dropped as needed, all in
  // one transaction. Anything else is refused with Status::Schema and a reason.
  // Do this once at startup, before other threads use the table.
  Status open(Db& db, std::string_view name, std::string* why = nullptr) {
    if (why) why->clear();
    if (!valid_name(name, why)) return Status::Invalid;
    const auto now = shape();
    const std::string text = now.text();
    std::array<Table, kPaths> t;
    {
      ReadTxn r = db.read();
      Table list;
      std::string_view old;
      bool same = r.table("fastdb.tables", &list) && r.get(list, name, &old) && old == text && r.table(name, &t[0]);
      for (size_t i = 1; same && i < kPaths; i++) same = r.table(detail::index_table(name, now.indexes[i - 1]), &t[i]);
      if (same) return raw_ = t, Status::Ok;
    }
    WriteTxn w = db.write();
    TypedTable staged;
    Status s = staged.prepare(w, name, now, text, why);
    if (s == Status::Ok) s = w.commit();
    if (s == Status::Ok) raw_ = staged.raw_;
    return s;
  }

  // Initialize several related tables in one transaction. Use the resulting
  // handles outside w only after a successful commit. A failure aborts the group.
  Status open(WriteTxn& w, std::string_view name, std::string* why = nullptr) {
    if (why) why->clear();
    if (!valid_name(name, why)) return w.fail(Status::Invalid), Status::Invalid;
    const auto now = shape();
    Status s = prepare(w, std::string(name), now, now.text(), why);
    if (s != Status::Ok) w.fail(s);
    return s;
  }

  // Open an existing typed table without writing or migrating. Works on both
  // normal databases and read-only checkpoint snapshots.
  Status open_readonly(const ReadTxn& r, std::string_view name, std::string* why = nullptr) {
    if (why) why->clear();
    if (!valid_name(name, why)) return Status::Invalid;
    const auto now = shape();
    const std::string text = now.text();
    Table list;
    std::string_view old;
    if (!r.table("fastdb.tables", &list) || !r.get(list, name, &old)) {
      if (why) *why = "table not found";
      return Status::NotFound;
    }
    if (old != text) {
      if (why) *why = "schema does not match without migration";
      return Status::Schema;
    }
    std::array<Table, kPaths> t;
    if (!r.table(name, &t[0])) return Status::Corrupt;
    for (size_t i = 1; i < kPaths; i++)
      if (!r.table(detail::index_table(name, now.indexes[i - 1]), &t[i])) return Status::Corrupt;
    raw_ = t;
    return Status::Ok;
  }

  Status open_readonly(Db& db, std::string_view name, std::string* why = nullptr) {
    return open_readonly(db.read(), name, why);
  }

  // ---- reading: from a ReadTxn or a WriteTxn ----

  template <class Txn>
  std::optional<Row> get(const Txn& x, const KeyArg& key) const {
    std::string_view v;
    if (!x.get(raw_[0], key_bytes(key).key(), &v)) return std::nullopt;
    return detail::decode<Row>(v);
  }
  template <class Txn>
  bool contains(const Txn& x, const KeyArg& key) const {
    return x.get(raw_[0], key_bytes(key).key(), nullptr);
  }
  template <class Txn>
  uint64_t count(const Txn& x) const {
    return x.count(raw_[0]);
  }
  // Every row, in primary key order.
  template <class Txn>
  auto all(const Txn& x) const {
    return Range<TypedTable, Txn, 0, 0, false>(*this, x);
  }
  // Every row, ordered by an index that starts with these columns.
  template <auto... M, class Txn>
  auto by(const Txn& x) const {
    constexpr size_t I = find_path<M...>();
    static_assert(I < kPaths, "fastdb: no index starts with these columns, so this would read the whole table. Add an Index<> for them, or loop over all() and check each row");
    return Range<TypedTable, Txn, I < kPaths ? I : 0, 0, false>(*this, x);
  }
  // Rows where these columns have these values, ordered by the index's next column.
  template <auto... M, class Txn>
  auto where(const Txn& x, const typename detail::Column<M>::F::Arg&... v) const {
    return narrow(by<M...>(x), v...);
  }

  // ---- changing ----
  //
  // Exists: the primary key, or a value declared Unique, belongs to another row.
  // Invalid: a key is over 512 bytes, or the table is not open. After these the
  // table is as it was and the transaction can go on. If anything goes wrong
  // halfway, such as a full database, the transaction can only be aborted.

  Status insert(WriteTxn& w, const Row& row) const { return apply(w, row_key(row), nullptr, &row, true); }

  // Inserts the row, or replaces the one with the same primary key.
  Status put(WriteTxn& w, const Row& row) const {
    const PkBytes pk = row_key(row);
    if constexpr (kPaths > 1) {
      std::string_view old;
      if (w.get(raw_[0], pk.key(), &old)) {
        const Row was = detail::decode<Row>(old);
        return apply(w, pk, &was, &row, false);
      }
    }
    return apply(w, pk, nullptr, &row, false);
  }

  // Gives the row the next free number as its key: one more than the largest.
  Status append(WriteTxn& w, Row& row) const {
    using C = typename detail::nth<0, PkList>::type;
    static_assert(sizeof...(Pk) == 1 && std::is_integral_v<typename C::M> && !std::is_same_v<typename C::M, bool>, "fastdb: append() needs a primary key that is a single integer");
    typename C::M next = 1;
    if (Cursor c = w.cursor(raw_[0]); c.last()) {
      next = detail::decode<Row>(c.value()).*C::ptr;
      if (next == std::numeric_limits<typename C::M>::max()) return Status::Full;
      next++;
    }
    row.*C::ptr = next;
    return insert(w, row);
  }

  // Calls change(row) and saves the result. The primary key must stay the same.
  template <class F>
  Status update(WriteTxn& w, const KeyArg& key, F&& change) const {
    const PkBytes pk = key_bytes(key);
    std::string_view old;
    if (!w.get(raw_[0], pk.key(), &old)) return Status::NotFound;
    const Row was = detail::decode<Row>(old);
    Row now = was;
    const uint64_t before = w.changes();
    change(now);
    if (w.changes() != before || row_key(now).view() != pk.view()) return Status::Invalid;
    return apply(w, pk, &was, &now, false);
  }

  Status erase(WriteTxn& w, const KeyArg& key) const {
    const PkBytes pk = key_bytes(key);
    if constexpr (kPaths == 1) {
      if (!pk.ok()) return Status::NotFound;
      return w.del(raw_[0], pk.key());
    }
    std::string_view old;
    if (!w.get(raw_[0], pk.key(), &old)) return Status::NotFound;
    const Row was = detail::decode<Row>(old);
    return apply(w, pk, &was, nullptr, false);
  }

  Status clear(WriteTxn& w) const {
    for (Table t : raw_)
      if (Status s = w.clear(t); s != Status::Ok) return w.fail(s), s;
    return Status::Ok;
  }

  // Checks that every index holds exactly the rows it should.
  template <class Txn>
  Status verify(const Txn& x) const {
    for (Table t : raw_)
      if (x.count(t) != x.count(raw_[0])) return Status::Corrupt;
    bool ok = true;
    Cursor c = x.cursor(raw_[0]);
    for (bool more = c.first(); more && ok; more = c.next()) {
      const Row row = detail::decode<Row>(c.value());
      const PkBytes pk = row_key(row);
      ok = pk.view() == c.key();
      each_index([&]<size_t I>() {
        Edit<I> e;
        PathAt<I>::encode(e.now, row, &e.pk_at);
        std::string_view v;
        ok = ok && x.get(raw_[I], e.now.key(), &v) && v == payload<I>(e, pk);
      });
    }
    return ok ? Status::Ok : Status::Corrupt;
  }

  // The untyped table behind the rows (0) or behind an index, in declared order.
  template <size_t I>
  Table raw() const {
    return raw_[I];
  }

 private:
  template <class, class, size_t, size_t, bool>
  friend class Range;
  using PkBytes = typename PathAt<0>::Bytes;
  static constexpr size_t kPkSize = PkList::key_size;

  template <class F>
  static void each_index(F&& f) {
    [&]<size_t... I>(std::index_sequence<I...>) { (f.template operator()<I + 1>(), ...); }(std::make_index_sequence<kPaths - 1>{});
  }

  template <auto... M>
  static consteval size_t find_path() {
    size_t r = kPaths;
    [&]<size_t... I>(std::index_sequence<I...>) {
      ((r == kPaths && detail::starts<detail::List<detail::Column<M>...>, typename PathAt<I>::Columns> ? void(r = I) : void()), ...);
    }(std::make_index_sequence<kPaths>{});
    return r;
  }

  template <class R>
  static auto narrow(const R& r) {
    return r;
  }
  template <class R, class V, class... More>
  static auto narrow(const R& r, const V& v, const More&... more) {
    return narrow(r.eq(v), more...);
  }

  static PkBytes key_bytes(const KeyArg& key) {
    PkBytes b;
    if constexpr (sizeof...(Pk) == 1) {
      PathAt<0>::template add<0>(b, key);
    } else {
      [&]<size_t... I>(std::index_sequence<I...>) { (PathAt<0>::template add<I>(b, std::get<I>(key)), ...); }(std::make_index_sequence<sizeof...(Pk)>{});
    }
    return b;
  }
  static PkBytes row_key(const Row& row) {
    PkBytes b;
    PathAt<0>::encode(b, row, nullptr);
    return b;
  }

  // Where an index entry's row is.
  template <size_t I>
  static std::string_view pk_of(const Cursor& c) {
    using P = PathAt<I>;
    if constexpr (P::kind == detail::Kind::Unique) {
      return c.value();
    } else if constexpr (P::pk_moves) {
      uint16_t at = 0;
      if (c.value().size() == 2) std::memcpy(&at, c.value().data(), 2);
      return c.key().substr(std::min<size_t>(at, c.key().size()));
    } else {
      return c.key().substr(c.key().size() - PkList::key_size);
    }
  }

  template <size_t I>
  struct Edit {
    typename PathAt<I>::Bytes now, before;
    uint32_t pk_at = 0;
    uint16_t at16 = 0;
    bool same = false;
  };
  template <size_t I>
  static std::string_view payload(Edit<I>& e, const PkBytes& pk) {
    using P = PathAt<I>;
    if constexpr (P::kind == detail::Kind::Unique) return pk.view();
    else if constexpr (!P::pk_moves) return {};
    e.at16 = static_cast<uint16_t>(e.pk_at);
    return bytes_of(e.at16);
  }

  template <size_t I>
  Status plan(WriteTxn& w, Edit<I>& e, const PkBytes& pk, const Row* was, const Row* now) const {
    using P = PathAt<I>;
    if (was) P::encode(e.before, *was, &e.pk_at);
    if (now) {
      P::encode(e.now, *now, &e.pk_at);
      if (!e.now.ok()) return Status::Invalid;
    }
    e.same = was && now && e.now.view() == e.before.view();
    if constexpr (P::kind == detail::Kind::Unique) {
      std::string_view other;
      if (now && !e.same && w.get(raw_[I], e.now.key(), &other) && other != pk.view()) return Status::Exists;
    }
    return Status::Ok;
  }
  template <size_t I>
  Status carry_out(WriteTxn& w, Edit<I>& e, const PkBytes& pk, bool was, bool now) const {
    if (e.same) return Status::Ok;
    if (was)
      if (Status s = w.del(raw_[I], e.before.key()); s != Status::Ok) return s == Status::NotFound ? Status::Corrupt : s;
    return now ? w.put(raw_[I], e.now.key(), payload<I>(e, pk)) : Status::Ok;
  }

  // Works everything out before changing anything. The rows may point into pages
  // that are about to change, and a refusal must leave no trace.
  Status apply(WriteTxn& w, const PkBytes& pk, const Row* was, const Row* now, bool only_new) const {
    if (!pk.ok()) return Status::Invalid;
    return [&]<size_t... I>(std::index_sequence<I...>) {
      std::tuple<Edit<I + 1>...> e;
      Status s = Status::Ok;
      ((s = s == Status::Ok ? plan<I + 1>(w, std::get<I>(e), pk, was, now) : s), ...);
      if (s != Status::Ok) return s;
      if (!now) {
        s = w.del(raw_[0], pk.key());
      } else {
        const detail::RowBytes bytes(*now);
        if (!bytes.ok()) return Status::Invalid;
        s = only_new ? w.insert(raw_[0], pk.key(), bytes.view()) : w.put(raw_[0], pk.key(), bytes.view());
      }
      if (s != Status::Ok) return s;
      ((s = s == Status::Ok ? carry_out<I + 1>(w, std::get<I>(e), pk, was, now) : s), ...);
      if (s != Status::Ok) w.fail(s);
      return s;
    }(std::make_index_sequence<kPaths - 1>{});
  }

  static bool valid_name(std::string_view name, std::string* why) {
    if (!name.empty() && name.size() <= 20 && name.find('#') == name.npos &&
        name.find('\0') == name.npos && !name.starts_with("fastdb.")) return true;
    if (why) *why = "use 1 to 20 bytes, no '#' or NUL, and no 'fastdb.' prefix";
    return false;
  }

  Status prepare(WriteTxn& w, std::string_view name, const detail::Shape& now,
                 const std::string& text, std::string* why) {
    std::string ignored;
    if (!why) why = &ignored;
    Table list;
    if (Status s = w.table("fastdb.tables", &list); s != Status::Ok) return s;
    std::array<Table, kPaths> t;
    detail::Shape old;
    std::string_view stored;
    bool exists = w.get(list, name, &stored);
    bool same = exists && stored == text;
    if (exists) {
      if (!w.find_table(name, &t[0])) return Status::Corrupt;
      if (!detail::Shape::parse(stored, &old)) return *why = "unknown fastdb table schema", Status::Schema;
      if (!detail::compatible(old, now, renames(), why)) return Status::Schema;
    } else {
      if (Status s = w.table(name, &t[0]); s != Status::Ok) return s;
      if (w.count(t[0])) return *why = "a raw table with this name already holds data", Status::Schema;
    }
    for (const std::string& i : old.indexes) {
      if (std::find(now.indexes.begin(), now.indexes.end(), i) != now.indexes.end()) continue;
      Table gone;
      if (w.find_table(detail::index_table(name, i), &gone))
        if (Status s = w.drop(gone); s != Status::Ok) return s;
    }
    std::array<bool, kPaths> rebuild{};
    for (size_t j = 1; j < kPaths; ++j) {
      const auto& i = now.indexes[j - 1];
      auto physical = detail::index_table(name, i);
      bool present = w.find_table(physical, &t[j]);
      bool declared = std::find(old.indexes.begin(), old.indexes.end(), i) != old.indexes.end();
      if (present && !declared && w.count(t[j]))
        return *why = "index name is already in use by another table", Status::Schema;
      if (!present)
        if (Status s = w.table(physical, &t[j]); s != Status::Ok) return s;
      rebuild[j] = !present || !declared;
    }
    if (exists && (!old.complete || old.cols.size() != L::N)) {
      Status s = materialize(w, t, rebuild, old.cols.size(), why);
      if (s != Status::Ok) return s;
    }
    Status s = Status::Ok;
    each_index([&]<size_t I>() {
      if (s == Status::Ok && rebuild[I]) s = build<I>(w, t[0], t[I], why);
    });
    if (s == Status::Ok && !same) s = w.put(list, name, text);
    if (s == Status::Ok) raw_ = t;
    return s;
  }

  // A default belongs to the migration that introduced the field. Once
  // persisted it no longer depends on how a later binary initializes Row{}.
  // Re-seek after each write because cursors and views may have been invalidated.
  static Status materialize(WriteTxn& w, const std::array<Table, kPaths>& t,
                            const std::array<bool, kPaths>& rebuild, size_t old_fields, std::string* why) {
    Cursor c = w.cursor(t[0]);
    for (bool more = c.first(); more; more = c.next()) {
      std::string_view v = c.value();
      uint16_t have;
      if (v.size() < sizeof have) return Status::Corrupt;
      std::memcpy(&have, v.data(), sizeof have);
      if (v.size() < 2u + have || have > L::offsets[old_fields]) return Status::Corrupt;
      if (have == L::fixed) continue;
      if (std::find(L::offsets.begin() + 1, L::offsets.end(), have) == L::offsets.end()) return Status::Corrupt;
      const Row row = detail::decode<Row>(v);
      const PkBytes pk = row_key(row);
      if (!pk.ok() || pk.view() != c.key()) return Status::Corrupt;

      // Older releases kept short rows. Their retained indexes are evidence of
      // the original defaults. Refuse a conflicting initializer without writing.
      if (have < L::offsets[old_fields]) {
        bool matches = true;
        each_index([&]<size_t I>() {
          if (rebuild[I]) return;
          Edit<I> e;
          PathAt<I>::encode(e.now, row, &e.pk_at);
          std::string_view value;
          matches = matches && e.now.ok() && w.get(t[I], e.now.key(), &value) && value == payload<I>(e, pk);
        });
        if (!matches) return *why = "legacy row disagrees with its index. Reopen with the original field defaults.", Status::Schema;
      }
      detail::RowBytes bytes(row);
      if (!bytes.ok()) return Status::Invalid;
      if (Status s = w.put(t[0], pk.key(), bytes.view()); s != Status::Ok) return s;
      c = w.cursor(t[0]);
      if (!c.seek(pk.key()) || c.key() != pk.view()) return Status::Corrupt;
    }
    return Status::Ok;
  }

  // Fills a new index from the rows already there, in sorted order, which packs
  // its pages full.
  template <size_t I>
  static Status build(WriteTxn& w, Table rows, Table index, std::string* why) {
    using P = PathAt<I>;
    if (Status s = w.clear(index); s != Status::Ok) return s;
    struct Entry {
      size_t at;
      uint32_t key, value;
    };
    std::vector<char> bytes;
    std::vector<Entry> entries;
    entries.reserve(w.count(rows));
    Cursor c = w.cursor(rows);
    for (bool more = c.first(); more; more = c.next()) {
      const Row row = detail::decode<Row>(c.value());
      Edit<I> e;
      P::encode(e.now, row, &e.pk_at);
      if (!e.now.ok()) return *why = "a row's value is too long for the new index: keys can be 512 bytes.", Status::Invalid;
      const PkBytes pk = row_key(row);
      std::string_view k = e.now.view(), v = payload<I>(e, pk);
      entries.push_back({bytes.size(), static_cast<uint32_t>(k.size()), static_cast<uint32_t>(v.size())});
      bytes.insert(bytes.end(), k.begin(), k.end());
      bytes.insert(bytes.end(), v.begin(), v.end());
    }
    auto key = [&](const Entry& e) { return std::string_view(bytes.data() + e.at, e.key); };
    std::sort(entries.begin(), entries.end(), [&](const Entry& a, const Entry& b) { return key(a) < key(b); });
    for (size_t i = 0; i < entries.size(); i++) {
      const Entry& e = entries[i];
      if (i && key(e) == key(entries[i - 1])) return *why = "two rows already share a value that is now declared Unique.", Status::Exists;
      if (Status s = w.put(index, Key(key(e)), {bytes.data() + e.at + e.key, e.value}); s != Status::Ok) return s;
    }
    return Status::Ok;
  }

  template <auto... M>
  static std::string numbers() {
    std::string s;
    ((s += (s.empty() ? "" : ",") + std::to_string(detail::field_index<Row, M>())), ...);
    return s;
  }
  template <class... C>
  static std::string numbers(detail::List<C...>) {
    return numbers<C::ptr...>();
  }
  static detail::Shape shape() {
    detail::Shape s;
    [&]<size_t... I>(std::index_sequence<I...>) {
      (s.cols.push_back({std::string(detail::field_name<Row, I>()), L::template F<I>::name()}), ...);
    }(std::make_index_sequence<L::N>{});
    s.primary = numbers<Pk...>();
    each_index([&]<size_t I>() { s.indexes.push_back((PathAt<I>::kind == detail::Kind::Unique ? "u" : "i") + numbers(typename PathAt<I>::Own{})); });
    return s;
  }
  static std::vector<std::pair<std::string, std::string>> renames() {
    std::vector<std::pair<std::string, std::string>> r;
    [[maybe_unused]] auto one = [&]<auto M, detail::Text Old>(std::type_identity<Renamed<M, Old>>) { r.emplace_back(detail::field_name<Row, detail::field_index<Row, M>()>(), Old.s); };
    [[maybe_unused]] auto pick = [&]<class E>(std::type_identity<E> e) {
      if constexpr (requires { one(e); }) one(e);
    };
    (pick(std::type_identity<Extras>{}), ...);
    return r;
  }

  std::array<Table, kPaths> raw_;
};

}  // namespace fastdb
