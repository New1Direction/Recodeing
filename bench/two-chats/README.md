# Two chats at once

Plays one person's work on a real `recode dashboard`, in a real browser, and says whether it was fast and whether
anything was lost. A script on this machine plays the model, so nothing here leaves the machine or costs money.

The story: a long answer streams. The person scrolls back, opens the change, marks a line in it and types half of a
correction. They open a second chat, ask something there, and go back and forth while both agents write. Then they
finish the correction, stop the first agent and send it. In every second round the first agent finishes on its own
while they are in the second chat, and the second one is stopped.

```bash
cargo build --release -p recode --bin recode && node bench/two-chats/run.mjs
```

| File | What it does |
| --- | --- |
| `run.mjs` | Plays the story and then the nine cases around it: two tabs on one chat, two tabs with a chat each, a reload, a line that drops in the middle of a tool or of a message, an approval that waits, two chats that change one file, a stop while a command runs, and the end of the program. Exits with 1 when a check fails or a time misses its target |
| `play.mjs` | The rounds of the story on one dashboard. `run.mjs` uses it |
| `requests.mjs` | Does the same work on the page of two builds and compares what the model was sent, byte for byte |
| `film.mjs` | Films the story in real time. Needs `ffmpeg` |

```bash
node bench/two-chats/run.mjs --recode /path/to/recode --only story --minutes 20
```

```bash
node bench/two-chats/requests.mjs --before /path/to/old/recode --after /path/to/new/recode
```

```bash
node bench/two-chats/film.mjs --recode /path/to/recode --to story.mp4
```

`--plain-folder` plays all of it in a folder without a Git repository. `--debugger` plays it with the Thread Debugger open above the chat. One check fails with it: the chat is at its end, but has so little room that the notice of a file that another chat changed hides the newest text, which is right above it. `run.mjs --help` lists the rest. The results are in a folder that it names at the end: `report.md`, and every sample in
`result.json`.

## How the times are taken

- The person is a program that sends real key presses, clicks and turns of the wheel to Chrome.
- A time ends when the right thing can be seen: the letter is in the box, the newest sentence is inside of the frame,
  nothing covers it and it is drawn in full. An empty chat, a placeholder or an old text does not count. The one
  exception is "stopping", which is what the page says until the agent has stopped.
- An action that fails counts as slower than every other one. It is never left out.
- 95 of 100 have to meet the target: 33.3 ms (two frames) for a letter and for "stopping", 50 ms for a chat that comes
  back, for new text, and for the output of a command.
- Text is timed from the moment it leaves the model, a command's output from the moment the command prints it, Stop from
  the yes to its question, and everything else from the key press or the click.
- Memory is judged in a run of 20 minutes. A page keeps eight chats open, and the story has opened as many after 20
  rounds. From then on the highest value of the last five rounds may be a tenth above that of the first five. A shorter
  run says "too few rounds".

## Limits

- These are times of the browser: they end after the first frame that shows the thing was laid out and painted. What the
  screen adds is not in them. The report also gives the browser's own clock for the same keys, which includes the
  drawing on the screen, in steps of 8 ms.
- It is headless Chrome on the machine that runs it. The Mac app's own window, Safari and Firefox are not timed.
- The scripted model writes 640 letters a second in each chat and never thinks, fails or gets slower.
- Anything else that runs on the machine is in the times. Compare builds on a machine that does nothing else.
- `requests.mjs` needs two builds in which a finished chat can be opened again. A stopped turn is not in it.
- It needs Node 22 or newer, `perl` and `git`. It was run on macOS only.
