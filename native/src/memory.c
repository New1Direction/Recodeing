/* memory: how much there is, how much of it can still be had, and how tight it is. */
#include "memory_internal.h"

#include <string.h>

#if defined(__APPLE__)
#include <mach/mach.h>
#include <sys/sysctl.h>

static rcn_status read_system(rcn_memory_info *out) {
  uint64_t total;
  size_t size = sizeof total;
  if (sysctlbyname("hw.memsize", &total, &size, NULL, 0) != 0) return rcn_fail_sys(errno);
  out->total_bytes = total;

  int level = 0;
  size = sizeof level;
  if (sysctlbyname("kern.memorystatus_vm_pressure_level", &level, &size, NULL, 0) != 0) level = 0;
  out->pressure = level == 1   ? RCN_PRESSURE_NORMAL
                  : level == 2 ? RCN_PRESSURE_WARNING
                  : level == 4 ? RCN_PRESSURE_CRITICAL
                               : RCN_PRESSURE_UNKNOWN;

  vm_statistics64_data_t pages;
  mach_msg_type_number_t count = HOST_VM_INFO64_COUNT;
  mach_port_t host = mach_host_self();
  kern_return_t rc = host_statistics64(host, HOST_VM_INFO64, (host_info64_t)&pages, &count);
  mach_port_deallocate(mach_task_self(), host);
  if (rc == KERN_SUCCESS) {
    /* The speculative pages are in free_count already. */
    uint64_t sum = (uint64_t)pages.free_count + pages.inactive_count + pages.purgeable_count;
    uint64_t available = sum * vm_kernel_page_size;
    out->available_bytes = available < total ? available : total;
    out->has_available = 1;
  }
  return RCN_OK;
}

#elif defined(__linux__)
static rcn_status read_system(rcn_memory_info *out) { return mem_read_linux("", out) ? RCN_OK : RCN_E_UNSUPPORTED; }

#else
static rcn_status read_system(rcn_memory_info *out) {
  (void)out;
  return RCN_E_UNSUPPORTED;
}
#endif

/* recode-ffi has a copy of this struct, which is filled here to the last byte. It checks the same size. */
_Static_assert(sizeof(rcn_memory_info) == 24, "change the copy of rcn_memory_info in recode-ffi too");

rcn_status rcn_memory(rcn_memory_info *out) {
  if (out == NULL) return RCN_E_INVAL;
  memset(out, 0, sizeof *out);
  return read_system(out);
}
