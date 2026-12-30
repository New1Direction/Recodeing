# Project board

Open a project with `recode dashboard --project .`. A fresh live link opens Home with **Coordinator** selected. Enter a goal and choose **Plan & delegate** to start a Swarm. The existing chat coordinator plans and assigns the work. Choose **Chat** for an ordinary conversation, **Background** to configure Walk Away or **Remote agent** for the remote fleet.

Home lists Swarms and Walk Away runs for this folder and remote agents for its Git origin. Active work comes first. **Needs your decision** links to chat questions, browser requests, thread reviews, bot requests, staged cloud releases and paused spending limits. The owning view handles the decision. Open **Schedules** to select a bot and configure its existing schedule, time zone and catch-up policy. See [Bots](BOTS.md).

**Watch branch** asks GitHub CLI for the current branch's pull request, review decision and checks. A new failure shows a notification in the dashboard. **Stop watching** ends polling.

**Limits** — Coordinator uses the current chat and model. Workers can incur separate costs. Reloads, editor selections, demos and mock sessions keep the chat entry point locally. Worktrees with the same Git origin share remote results. Thread reviews come from the dashboard's last thread snapshot. The board refreshes every five seconds while visible and idle. Monitoring requires authenticated `gh` and an open tab. Browser throttling can delay the one-minute check. Bot schedules require a running controller. A lookup failure may look the same as a branch without a pull request.

## Local execution

Local Swarm and thread workers use the workspace gate, a required command sandbox, denied command network access and push blocking, even when the parent has Full access. Thread verification, Swarm pre-merge checks and approved shell automations require the sandbox too. A missing sandbox fails the check. A failed check leaves the merge pending.

Walk Away defaults to the dashboard's own `recode` executable. The dashboard passes the remaining dollar limit and requires an offline sandbox. The built-in agent blocks pushes and credential reads. A run that starts with Ask keeps that restriction even if the page later grants more access. A standalone launch without a dashboard level uses guarded full-auto mode. Set a model with known prices for budgeted runs. Third-party Walk Away CLIs require starting the server with `RECODE_EXTERNAL_WALKAWAY=1`. The setting applies to the whole server, including resumed runs.

**Limits** — External CLIs have their own permissions and accounting. Codex reports usage after execution. Only enable these drivers if you accept those differences. Remote machines, explicitly trusted scripts, MCP servers, interactive Full access, Git operations and the browser have separate policies. No shared team budget is enforced. See [Safety](SAFETY.md) for platform differences.

## Dashboard commands and markup

Choose **Import command** on Home and select [review.json](../packages/project-sdk/review.json). Click **Review changes** to append the text to your draft. Inspect the draft before sending. Use **Remove** to delete the command from this tab.

Dashboard code can use the [TypeScript interface](../packages/project-sdk/index.d.ts). Registration returns a function that removes just that registration.

```js
const remove = window.RecodeExtensions.register({
  version: 1,
  id: "test-plan",
  label: "Test plan",
  prompt: "Suggest regression tests for the current diff."
});
```

In Chat, choose **Annotate**, select a screenshot, draw with a mouse or touch, and choose **Attach markup**. Undo removes the last stroke. The original file stays unchanged.

**Limits** — Version 1 supports draft commands only. Imported JSON cannot execute code. Use a lowercase letter followed by up to 47 lowercase letters, digits or hyphens for the ID. Labels allow 60 characters and prompts allow 4,000. Import up to 24 files of 32 KiB each. Imports use tab storage across project switches. Keep credentials out of prompts. Annotations accept PNG, JPEG and WebP up to 16 MB, scaled to at most 2,048 pixels on the longer side. Markup becomes part of the attachment.

## Windows

Install a WSL2 distribution, finish Linux user setup, then run `.\install.ps1` in PowerShell from a trusted checkout. Select another distribution with `$env:RECODE_WSL_DISTRO`. Open a new terminal and run `recode dashboard` in the project folder.

**Limits** — This uses the latest Linux release by default. To test unreleased changes, build this branch inside WSL2. The installer checks the kernel version, archive checksum and binary startup. Sandbox support still depends on the kernel. There is no native Windows binary.
