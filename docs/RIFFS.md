# Built-in riffs

A riff is a skill: a `SKILL.md` that tells the model how to do one kind of work well. Recodeing
comes with six, each with tools behind it that do the parts a model gets wrong by hand.

| Type | For | What the program does itself |
| --- | --- | --- |
| `/research` | A question that several documents or web pages answer differently | Checks a finished answer against the files it names: every quote, every sum, every number. Runs readers in parallel when there is much to read |
| `/design` | Pages, dashboards, forms, restyling | Opens the page at desktop and phone size, takes pictures, measures contrast, overflow, names, targets, line length and stock looks |
| `/visualize` | Charts, architecture and sequence diagrams, interactive figures | Draws the marks from the numbers, reads them back, lays out diagrams without overlaps, checks that each `file:line` exists |
| `/cinematic` | Scroll-driven product stories with layered pictures | Rides through the finished page and reports words that are half faded, cut off or on top of each other, and stretches with none. For models that build such a page poorly by hand, compiles it from a list of scenes |
| `/autoresearch` | Improving one number a command can measure | Repeats the measurement, keeps a change only when it beats the noise, puts files back when not, remembers every trial |
| `/investigate-mistakes` | Mistakes you reported more than once | Keeps your notes from the model until you type the name, says which notes each earlier lesson came from, and asks you before this command is changed |

For `/design`, `/visualize` and `/cinematic` you do not have to type the name. "Draw a bar chart
of `results.csv`" is matched to `visualize`, and the model decides whether to load it.

**`/research`, `/autoresearch` and `/investigate-mistakes` run only when you type the name.** The first two cost more and showed no
measured gain on the largest model tried, and `/autoresearch` runs your commands again and again.
When a request fits one, Recodeing tells you so once in a conversation. The model is not told, so
the hint costs nothing.

```bash
recode -p "/visualize the p99 numbers in bench/results.csv, one chart for the README"
```

```bash
recode riffs match "make a landing page for our bakery"
```

What they change, measured on 60 tasks with and without them, is in
[the evaluation](../RESULTS_RIFFS_2026-12-24.md).

## What a request pays for

Nothing a riff says is sent until it is needed.

| Step | When | Size |
| --- | --- | --- |
| Two tool descriptions, `load_riff` and `use_riff_tool` | Always | About 1,000 characters |
| One line: "this fits `design`" | The request fits a riff | About 200 characters |
| The riff's text | You type its name, or the model loads it | 2 to 5 KB |
| A section, such as `design/type` | That part of the work starts | About 1 KB each |
| A tool's description | With the first text that needs it | 0.2 to 2.4 KB each |

The two descriptions are the same in every request, so the provider's prompt cache still holds.
A part that is already in the conversation is not sent again. The program reads which parts are
there from the messages themselves, so this stays right after a resume or a compaction.

With `--builtin-riffs off` the requests are byte for byte what they were before riffs
existed. [`eval/riffs/same_when_off.py`](../eval/riffs/same_when_off.py) compares them.

## How a riff is found

Each riff lists phrases. A request is compared with them in the program, with no model call. A
match adds one line to the request; it never loads the riff by itself. At most two riffs are
suggested. `recode riffs match "..."` shows what would match and why, and `riffs.suggest = false`
turns the suggestions off.

A riff with `disable-model-invocation: true` in its front matter runs only when you type its name.
`/research`, `/autoresearch` and `/investigate-mistakes` have it, and your own riffs can: other tools know the same key. The
model cannot load such a riff, and is not told that a request fits it; you are. Once you have started it, the
model can load its sections, also after a compaction. Another riff can still bring in a part of it.

Riffs from your own folders (`~/.config/recode/riffs`, `~/.agents/skills`, `~/.claude/skills`)
can be loaded by the model too, and one of yours takes the place of a built-in riff with the same
name. **A riff that came with a project is never suggested and never loaded by the model.** It
runs only when you type its name.

## Riffs that use each other

A riff can name others it needs. `/cinematic` loads `design/direction`, so both agree on art
direction and the text exists once. Loading goes at most four levels deep, and a part named twice
loads once.

## Models

The main model and its effort stay as you set them: changing either in the middle of a
conversation throws away the prompt cache. What changes with the model is the size of the work
around it, and a few lines of advice from the riff's `models` section. Only the lines for the
model in use are sent. They can bring in a section too: `/cinematic` gives large Claude models a
guide to building the page by hand and the others the scene tool, because in the evaluation the
large one made plainer pages with the tool than without it.

| Model | Helpers at once | Requests per helper | Helper effort, then if a quote fails | Longest reply |
| --- | --- | --- | --- | --- |
| Claude Opus 5.6 | 4 | 10 | low, medium | 32,000 |
| Other Claude Opus, Claude Fable | 4 | 10 | low, high | 32,000 |
| Claude Sonnet | 4 | 10 | medium, high | 32,000 |
| Claude Haiku | 3 | 8 | medium, high | 24,000 |
| GPT, Gemini | 3 | 10 | medium, high | 32,000 |
| Any other | 2 | 8 | the model's default | 16,000 |

A model that cannot do one of these gets the nearest it can. Helpers use the same model as you
do, share your request limit and your spend ceiling, and stop with them.

## The tools

The model reaches these through one tool, `use_riff_tool`, so a new riff does not change the list
of tools a request sends. The gate still sees each under its own name: a rule about `make_chart`
or `run_trial` works like a rule about any other tool.

| Tool | Does | Effect |
| --- | --- | --- |
| `make_chart` | Seven kinds of chart from a CSV or values, as SVG or an interactive page | Writes one file |
| `make_diagram` | Flows and sequences from boxes and links | Writes one file |
| `make_scene` | A scroll story from a list of scenes, with pictures that stay behind all of them | Writes one file |
| `make_image` | One picture, generated or drawn | Writes one file; may cost money |
| `check_page` | Opens a page, measures it, rides through a scroll story and returns pictures | Runs a browser |
| `check_sources` | Checks a report, or a list of claims, against its sources | Reads |
| `research_parallel` | Up to five questions read at the same time | Reads; uses your model |
| `read_corrections` | The mistakes you reported and the lessons that came from them, after you typed `/investigate-mistakes` | Reads |
| `run_trial` | One step of a study | Runs your command; edits the listed files |
| `search_web`, `fetch_page` | Search, and read a public page | Network; off by default |

`make_chart` returns an error rather than an altered picture: a bar chart that starts above zero,
a log axis with a zero in it, and series of different lengths are all refused. A scatter chart can
carry a fitted line, with its equation, R² and the number of points printed next to it. Bars that
go both ways from zero get two colours and a sign, and up to three columns of text can stand
beside bars.

`check_sources` reads the report and finds the files and links it names. A quote that is not in its
source, a quote credited to the wrong file and a wrong sum are things to fix. A number that no
source has, a file that is not there and a correction the report does not mention are only notes:
there can be a good reason for each.

## Pictures

`make_image` has one interface and two sources.

- **Gemini**, when `GEMINI_API_KEY` or `GOOGLE_API_KEY` is set. The prompt and the reference
  pictures you name go to Google. A request is sent once: a picture that may have been billed is
  not asked for again.
- **Drawn plates** otherwise. An abstract SVG made on your machine: `bloom`, `ridges`,
  `contours`, `facets` or `orbit`. The same input always gives the same file. A plate does not
  show what the prompt describes, so the model draws subjects itself as SVG.

The result says which one ran. If Gemini fails, that is an error; a drawing is never put in its
place without a word. Set `riffs.images` to `drawn` to keep prompts on your machine, or to
`gemini` to fail when no key is set.

A third source is one implementation of the `ImageProvider` trait in
[`recode-studio/src/image.rs`](../crates/recode-studio/src/image.rs).

## Studies

`run_trial` keeps a study in `.recode/experiments/<name>/study.json`, format `recode-study@v1`: the
goal, the command that measures, the files that may change, and every trial with its hypothesis,
numbers and result. Ask again next week and it goes on from there.

The program decides whether a change stays, not the model that proposed it. A change must beat
the current best by more than the spread between repeats, and by the smallest gain the study set.
Files named in the measuring command are locked. When a study ends, the first and the best
version are measured again side by side, because the best of many tries is partly luck.

## Investigate mistakes

**Report a mistake** under a reply in the dashboard keeps a note of what was wrong. When a few have come together:

```
/investigate-mistakes
```

It groups the notes by what went wrong, looks for the cause of what came up more than once, and proposes the
smallest fix for each. It changes nothing until you say which fixes to make. What it records as a lesson names the
notes it came from, so the next run can say whether the mistake came back.

The command can improve itself too. `/investigate-mistakes refine check the CI logs as well` shows a change to the
command and what it should do better. If you agree, the changed one is written to
`.recode/riffs/investigate-mistakes/SKILL.md` and is used in this project in place of the built-in one. To go back,
use `recode undo` or delete that file.

Whenever an agent changes one of the project's commands, this one or any other, Recodeing asks you first. See
[what the gate asks about](SAFETY.md#changes-to-a-projects-commands).

**Limits:** the notes are those of the open project, and reach the model only in a conversation in which you typed
the command. Grouping them, and finding the cause, is the model's judgement. No later note does not prove that a fix
worked: perhaps nobody did that work since. It runs when you type it, and not by itself.

## See what happened

```bash
recode riffs trace
```

Each take with riffs in it writes `riff-traces/<take>.jsonl` in Recodeing's data folder, format
`recode-riff-trace@v1`: which riff matched and on what phrase, what was loaded and how large it
was, each tool with its time and result, each helper with its model, effort, requests, tokens and
how many of its quotes were found. It holds names, sizes, times and counts, never prompts, file
contents, commands or keys. `--json` prints the lines as they are.

## Settings

| Setting | Default | Meaning |
| --- | --- | --- |
| `riffs.builtin` | `true` | Offer the built-in riffs and their tools. Also `--builtin-riffs on` or `off` |
| `riffs.suggest` | `true` | Tell the model, or you, when a request fits a riff |
| `riffs.web` | `false` | Offer `search_web` and `fetch_page`. Also `--riff-web on` or `off` |
| `riffs.images` | `auto` | `auto`, `gemini` or `drawn` |
| `riffs.image_key_env` | unset | Another variable that holds the image key |
| `riffs.image_model`, `riffs.image_url` | unset | Another image model, or a gateway with the same format |

`web.search` chooses the search service (`brave`, `tavily`, `exa` or `searxng`), with
`web.search_key_env` and `web.search_url`. A project can turn these off or narrow them; it cannot
turn them on until you trust its settings file.

## Write your own

Any skill folder works as it is. To let Recodeing find it and load it in pieces, add to its front
matter:

```yaml
metadata:
  recode-triggers: "release notes; changelog + write; !relnotes; -parse the changelog"
  recode-sections: "tone: wording; style | breaking: breaking change; migration"
  recode-uses: "research/conflicts"
```

- `recode-triggers`: a phrase; `a + b` for both anywhere in the request; `!word` for a word that
  is enough alone; `-phrase` to rule the riff out.
- `recode-sections`: files in the riff's `sections/` or `references/` folder, and the words that
  call for them.
- `recode-uses`: riffs or sections that load with this one.
- `sections/models.md` holds one heading per model family. Only the matching part is sent. A line
  `{{section:name}}` in it loads that section for those models.
- `{{tool:make_chart}}` in the text puts that tool's description there, once per conversation.

These are plain text values, so the file stays an ordinary `SKILL.md` for other tools. A built-in
riff is the same folder under
[`crates/recode-ext/riffs/`](../crates/recode-ext/riffs), listed in `builtin_riffs.rs`.

## Safety

- Riff text gives no permission. Commands go through the gate and the booth as they always do,
  and `allowed-tools` and `model` in a riff are ignored.
- Files are written as `write_file` writes them: inside the project, not through links, not over a
  file the model has not read.
- A research helper has reading tools only, and only for the files, folders and addresses its
  question names.
- `fetch_page` connects only to public addresses, checks every redirect, and connects to the exact
  address it checked. What a page says is marked as data.
- `check_page` runs your browser outside the command sandbox, as `verify_ui` does. A page it opens
  can load files only from the project, and none whose name says it holds a secret. It saves no
  file. It can still load from the network, as any page can.
- `run_trial` puts files back itself, also outside the sandbox. It follows no link, so a command
  cannot use a study to carry a file into or out of the project.

## Where the ideas come from

The research procedure, many of the design rules and the scroll-scene model were studied in
[google-gemini/demolab](https://github.com/google-gemini/demolab), Copyright 2026 Google LLC,
under the Apache License 2.0. The riffs and the code are written for Recodeing: where DemoLab asks
the model to check itself, Recodeing checks. DemoLab has no counterpart to `/autoresearch`. The
[notice](../THIRD_PARTY_NOTICES.md) lists what came from where.

## Limits

- Matching looks for words, not meaning. A request that says the same thing in other words gets no
  suggestion, although the model can still list the riffs and load one.
- The hint for `/research` and `/autoresearch` goes to the person. In a script nobody may read it, so
  type the name there.
- A page without findings can still look poor, and `check_page` cannot tell whether an `alt` text
  is true.
- A quote that is really in its source can be out of context, and a source can be wrong. Text in
  pictures and PDFs is not read.
- `check_sources` finds quotes of four words or more in quotation marks, and sums written with
  digits and an equals sign. It cannot tell whether a sentence follows from its source, and a
  number it traced can still be the wrong number to use.
- `make_scene` moves flat pictures with CSS, not a 3D scene.
- The ride through a scroll story reads HTML words on a pinned stage. Words drawn on a canvas or in
  a picture are not seen, and it cannot tell whether the pictures fit the words.
- `make_chart` draws one x and one y axis, at most 8 series, 60 categories and 2,000 points a
  series. `make_diagram` holds at most 60 boxes and 120 links.
- The Gemini path is tested against a stand-in server, not against the real service.
- A number can improve for the wrong reason. Guards and a separate final check are how a study
  protects itself.
- Helpers, whether a riff or a `delegate_` tool started them, do not load riffs. Neither do the
  Codex and Pi programs that the dashboard can start.
- Nothing removes old trace files.
- A build of `recode` without the part `riff-tools` has the riffs but not their tools, and says so where a riff names one
  ([smaller builds](REFERENCE.md#smaller-builds)).
