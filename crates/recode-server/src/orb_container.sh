# What runs where a remote agent works, after the look at the image (orb_container.rs). Nothing from a
# request is written into this text: the branch, the prompt and the paths come in variables.
#
# It ends with 125 when the agent never began, as Docker does when it cannot start a container, and
# otherwise with what the agent ended with.
trap 'exit 125' TERM
cannot() {
  echo "$1, so nothing was done." >&2
  exit 125
}
work="${RECODE_ORB_WORK:-$HOME/orb-work}"
saved="$work-saved"

# The bundle has the last commit as HEAD and, when there were uncommitted edits, those on top of it under
# refs/recode-orb-snap. The agent starts from the newer of the two.
git init -q "$work" && cd "$work" &&
  git fetch -q "$RECODE_ORB_BUNDLE_IN" HEAD '+refs/recode-orb-snap/*:refs/recode-orb-snap/*' ||
  cannot "The project could not be unpacked"
start=$(git for-each-ref --count=1 --format='%(objectname)' refs/recode-orb-snap)
git checkout -q -B "$RECODE_ORB_BRANCH" "${start:-FETCH_HEAD}" || cannot "The project could not be unpacked"
start=$(git rev-parse HEAD)
# Whoever started this container learns from the file that the agent began, and may have spent something.
if [ -n "$RECODE_ORB_BEGAN" ]; then
  : > "$RECODE_ORB_BEGAN" || cannot "That the agent begins could not be noted"
fi

# Beside this shell: it would hear of `docker stop` only after an agent in the foreground, too late to save
# anything. One that does not end when asked is ended, for the same reason.
recode --full-auto --no-push --max-cost "$RECODE_ORB_MAX_COST" -p "$RECODE_ORB_PROMPT" &
agent=$!
killer=
stop() {
  kill "$agent" 2>/dev/null
  [ -z "$killer" ] || return 0
  { sleep "${RECODE_ORB_PATIENCE:-20}"; kill -KILL "$agent"; } >/dev/null 2>&1 &
  killer=$!
}
trap stop TERM
ended=0
wait "$agent" || ended=$?
while kill -0 "$agent" 2>/dev/null; do
  wait "$agent"
  ended=$?
done
trap '' TERM
[ -z "$killer" ] || kill "$killer" 2>/dev/null

# What the agent left running could change files while they are saved. In a container this shell is process 1,
# and this ends everything else.
[ $$ != 1 ] || kill -KILL -1 2>/dev/null

# Only commits come back, so what the agent left is committed. That happens in a repository of its own, which
# reads the agent's: a git that was cut off may have left a lock there, and its hooks can refuse a commit.
save() (
  rm -rf "$saved"
  git -c core.hooksPath=/dev/null init -q --bare "$saved" || exit 1
  [ ! -d "$work/.git/objects" ] || echo "$work/.git/objects" > "$saved/objects/info/alternates" || exit 1
  export GIT_DIR="$saved" GIT_WORK_TREE="$work" start
  # These win over what the agent may have set for every repository here.
  git config core.bare false && git config core.hooksPath /dev/null && git config core.quotePath false &&
    git config user.name Recodeing && git config user.email agent@recodeing.invalid || exit 1

  head=$(git --git-dir="$work/.git" rev-parse -q --verify 'HEAD^{commit}') || {
    # The agent removed the repository, or began another one: its files go on top of the project.
    git fetch -q "$RECODE_ORB_BUNDLE_IN" HEAD '+refs/recode-orb-snap/*:refs/recode-orb-snap/*' || exit 1
    head=$start
  }
  # Every branch comes back: it may have ended on another one than it began on.
  git fetch -q --update-head-ok "$work/.git" '+refs/heads/*:refs/heads/*' ||
    echo "Not every branch of the agent comes back, only the one it was on." >&2

  # Its index, with its time, by which git knows a file that was changed in the same moment. It can be in two
  # parts.
  cp -p "$work/.git/info/exclude" "$saved/info/exclude" 2>/dev/null
  cp -p "$work"/.git/sharedindex.* "$saved/" 2>/dev/null
  { cp -p "$work/.git/index" "$saved/index" && git ls-files >/dev/null; } 2>/dev/null || {
    rm -f "$saved/index"
    git read-tree "$head" || exit 1
  }
  open_up
  # 128 is git giving up on all files because of one: it went away in that moment, or is not in the encoding
  # that the attributes of the project name.
  for try in 1 2 3 4 5; do
    [ "$try" -lt 4 ] || echo '* !working-tree-encoding !filter' > "$saved/info/attributes"
    git add -A --ignore-errors
    added=$?
    [ "$added" -ge 128 ] || break
  done
  [ "$added" -lt 128 ] || exit 1
  [ "$added" = 0 ] || echo "Not every file of the agent comes back: see the errors above." >&2

  tree=$(git write-tree) || exit 1
  if [ "$tree" != "$(git rev-parse "$head^{tree}")" ]; then
    head=$(git commit-tree "$tree" -p "$head" -m 'What the remote agent changed') || exit 1
  fi
  git update-ref --no-deref HEAD "$head" && bundle "$saved"
)
# A repository that the agent made in a subfolder would come back as a name without files, also when the
# agent has committed it like that. A name can have a line break in it, so none goes through a pipe.
open_up() {
  find . -mindepth 2 -name .git -prune -exec sh -c '
    for inside; do
      folder=${inside#./}
      folder=${folder%/.git}
      rm -rf "$inside"
      case $(git ls-tree "$start" -- "$folder") in 160000*) continue ;; esac
      case $(git --literal-pathspecs ls-files -s -- "$folder") in
        160000*) git update-index --force-remove -- "$folder" ;;
      esac
      echo "$folder was a repository of its own: its files come back, its history does not."
    done' sh {} +
  git ls-files -s | grep '^160000' | while read -r _ _ _ folder; do
    [ -z "$(ls -A "$folder" 2>/dev/null)" ] ||
      echo "$folder is a submodule: what the agent changed in it does not come back."
  done
}
# Under its name only once it is whole: it may be asked for at any moment.
bundle() {
  git --git-dir="$1" bundle create -q "$RECODE_ORB_BUNDLE_OUT.part" HEAD --branches &&
    chmod a+r "$RECODE_ORB_BUNDLE_OUT.part" &&
    mv -f "$RECODE_ORB_BUNDLE_OUT.part" "$RECODE_ORB_BUNDLE_OUT"
}
if save; then
  rm -f "$RECODE_ORB_BUNDLE_IN"
elif bundle "$work/.git"; then
  echo "What the agent had not committed is lost: it could not be saved." >&2
else
  echo "What the agent did is lost: it could not be saved." >&2
fi
exit "$ended"
