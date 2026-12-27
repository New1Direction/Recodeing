// What a turn has left that was cut off by a crash. The snapshot at its end is missing, and between the crash and
// the next start others can have worked in the project. So the first start that finds it takes the snapshot, that
// of any session, before it does anything itself. And it notes which files were changed, or may have been, after the
// solo of that turn had ended: going back leaves those alone and names them.
#pragma once

#include "snapshot.hpp"

namespace solo {

struct Found {
  std::string after, unsure;  // snapshots; `unsure` holds only those files, and is empty when there are none
};
// Blocks. `last_seen` is the last time at which that solo was known to live (ns).
Result<Found> find_what_is_left(Workspace &ws, const std::string &before, i64 last_seen);

// The same for a session that nobody has open, into its journal. False when that is still to be done.
bool note_found(const std::string &folder, i64 last_seen);

}  // namespace solo
