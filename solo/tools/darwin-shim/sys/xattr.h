/* Only for `make macos-arm64`, which checks the macOS build from Linux: the headers that come with
 * zig leave this one out. A build on a Mac uses the system's own and never sees this folder. */
#pragma once
#include <sys/types.h>
#define XATTR_NOFOLLOW 0x0001
ssize_t flistxattr(int fd, char *names, size_t size, int options);
ssize_t fgetxattr(int fd, const char *name, void *value, size_t size, u_int32_t position, int options);
