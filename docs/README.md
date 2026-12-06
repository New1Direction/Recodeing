# Recodeing documentation

**Start with the idea, try it safely, then go as deep as you need.** Recodeing is an early coding
assistant with a local dashboard, swarm, and durable workspaces. Its swarm coordinates a small
team and leaves the decision to apply a proposal with you.

![A task moves from parallel scouts to a builder, an optional check, a reviewer, and your decision.](assets/orb-workflow.svg)

## Choose your path

| I want to… | Start here |
| --- | --- |
| Try it in five minutes, then say what broke | [Try it](TRY_IT.md) |
| Use Bitter-Lesson memory, RL receipts, or Trace Vault | [Memory, Receipts & Trace Vault](MEMORY_AND_VAULT.md) |
| Read benchmark & ablation numbers | [V2 Benchmarks (`RESULTS_V2.md`)](../RESULTS_V2.md) · [V1 Results](../RESULTS.md) |
| Understand Recodeing in plain English | [Recodeing, explained](EXPLAINED.md) |
| Understand the intended everyday experience | [Product direction](PRODUCT_DIRECTION.md) |
| Explore the original local swarm | [Overview](OVERVIEW.md) |
| Build it and run an offline demo | [Getting started](GETTING_STARTED.md) |
| Follow a task through the swarm | [Swarm guide](SWARM_GUIDE.md) |
| Follow a normal agent live or start it from an editor | [Live dashboard and editor launchers](DASHBOARD.md) |
| Use Recodeing as the agent inside Zed or T3 Code | [ACP agent](ACP.md) |
| Keep a persistent coding bot on one project (behind `RECODE_BOTS=1`) | [Bots](BOTS.md) |
| Publish pages from any agent, keep every version, and browse them in a gallery | [Pressings](PRESSINGS.md) |
| Use a Claude plan instead of an API key | [Use a Claude plan](CLAUDE_AGENT.md) |
| Use a ChatGPT plan instead of an API key | [Use a ChatGPT plan](CHATGPT_PLAN.md) |
| Put a live wallpaper behind the dashboard, or write one | [Live wallpapers](WALLPAPERS.md) |
| Change the dashboard's look: complete looks, materials per area, button styles, hover | [Appearance](MATERIALS.md) |
| Use durable workspaces and goals | [Workspace guide](IMORB.md) |
| Connect tools from another program or service | [MCP guide](MCP_GUIDE.md) |
| Understand permissions and where data goes | [Safety and boundaries](SAFETY.md) |
| Get quick answers | [Frequently asked questions](FAQ.md) |
| Look up flags, commands, and limits | [CLI reference](REFERENCE.md) |
| Explore the workflow visually | [Interactive field guide](explorer.html) |
| Understand the code and contracts | [Architecture](ARCHITECTURE.md), [tools](TOOLS.md), [names and status](NAMES.md), and [the decision kernel](KERNEL.md) |
| Compare the remaining product gaps | [Competitive roadmap](COMPETITIVE_GAPS.md) |
| Change or verify the project | [Contributing](CONTRIBUTING.md) |
| Cut a release, or switch on Apple signing and notarization for the Mac app | [Releasing](RELEASING.md) |
| Score a project with Uphill, set exact targets, and climb them from the dashboard | [Uphill and Climb](UPHILL.md) |
| Review public launch preparation | [Launch checklist](LAUNCH_CHECKLIST.md) |
| Investigate the remote-worker idea | [Remote execution note](REMOTE_EXECUTION.md) |

The interactive guide is a **local simulation**, not a live view of your agent. Open
`docs/explorer.html` in a browser after cloning or downloading the repository. GitHub's file view
shows the HTML source; the guide needs no account, server, or network connection.

If your browser blocks local files, serve the guide on your own computer from the repository root:

```sh
python3 -m http.server 8000 --bind 127.0.0.1 --directory docs
```

Then visit `http://127.0.0.1:8000/explorer.html` and stop the server with Ctrl-C when finished.
This uses only your local loopback connection; the page does not contact a model or provider.

## The short version

1. A task starts two read-only investigators: one studies code, one studies tests and risks.
2. A builder uses their reports to edit a separate work copy.
3. An optional check runs only when you request it; a reviewer examines the proposal.
4. You inspect the result and choose whether to apply it. The Linux plan/apply flow is explicit.

The workers available through `--local-workers` are two filtered snapshots on the **same
machine**. The workspace runtime has an optional remote runner; the `recode imorb` workflow
does not yet dispatch runner jobs. The model provider still receives relevant project information.

## Limits

The project is not a finished product, and the copies are not an operating-system sandbox. Normal
mode defaults to allowing file changes and commands without asking. A model review, redaction rule,
or passing check is not a guarantee. Read [safety and boundaries](SAFETY.md) before working with
sensitive data or valuable projects. See the [CLI reference](REFERENCE.md) for the exact limits.
