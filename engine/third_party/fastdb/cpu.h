// What the processor can do. It is asked itself: the compiler has a builtin for that, but its answers are in the
// compiler's own library (libgcc), and the static Linux program is linked without that.
#pragma once

#if defined(__x86_64__)
#include <cpuid.h>

namespace fastdb::detail {
// Whether it has the CRC32 instruction, which came with SSE4.2.
inline bool has_crc32() {
  static const bool has = [] {
    unsigned eax, ebx, ecx, edx;
    return __get_cpuid(1, &eax, &ebx, &ecx, &edx) && (ecx & bit_SSE4_2);
  }();
  return has;
}
}  // namespace fastdb::detail
#endif
