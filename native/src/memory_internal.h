/* What the source files behind rcn_memory share. Not part of the public ABI. */
#ifndef RCN_MEMORY_INTERNAL_H
#define RCN_MEMORY_INTERNAL_H

#include "rcn_internal.h"

#include <stdbool.h>

/* Fill in *out, which is all zero, from the files that Linux keeps under `root` ("" on a real system). False, with
 * *out untouched, if they do not even say how much memory there is. */
bool mem_read_linux(const char *root, rcn_memory_info *out);

#endif /* RCN_MEMORY_INTERNAL_H */
