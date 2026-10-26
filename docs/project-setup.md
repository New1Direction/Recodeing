# Connect a project to ImOrb

**Keep preparation, verification and working instructions in the repository, reviewed like code.**
ImOrb runs committed source. New hooks or skills must be committed before a newly created
orb can inherit them. Host project policy is registered separately and captured for each run.

## Repository layout

```text
your-project/
├── AGENTS.md                         # shared working instructions
├── .agents/
│   ├── setup                         # executable, prepare the environment
│   ├── resume                        # executable, short activation/wake hook
│   ├── orbd.toml                     # optional hook/service configuration
│   └── skills/<name>/SKILL.md         # optional project Agent Skills
├── scripts/check.sh                  # canonical checks, if your project uses this path
└── docs/                             # reviewed behavior and failure documentation
```

Missing hooks are allowed. Present required hooks must be executable and succeed; failures
stop provisioning/activation. Setup has no application secrets and no external network by
default. Make scripts idempotent because interrupted preparation may need to run again.

For a Bun project that has dependencies, a possible `.agents/setup` is:

```bash
#!/usr/bin/env bash
set -euo pipefail
bun install --frozen-lockfile
```

Commit the executable bit (`chmod +x .agents/setup`) and lockfile. Start the egress proxy on
the host and allow the required public HTTPS registry during creation:

```bash
# Separate host shell, with the same ORBD_HOME:
orbd host egress serve
# Original shell:
orbd host create work --repo /absolute/path/to/repo --allow-egress registry.npmjs.org
```

That grant is for setup only. Agent runs require their own grants. Tools that ignore proxy
settings fail rather than obtain direct access. Some package managers/download paths are
not compatible with HTTPS CONNECT; discover and declare actual needs instead of enabling
unrestricted networking. See [network limits](security-limitations.md).

## Register a reviewed project policy

A registry spec defines identity, approved checks, protected paths and restrictions. Save
this **example** as `projects/range-tool.toml`, replace the repository identity/URL with yours,
and review all fields. This sample assumes a Bun repository whose checks need no network:

```toml
id = "range-tool"
url = "https://github.com/example/range-tool.git"
identity = "github.com/example/range-tool"
default_branch = "main"

[[tests]]
name = "unit"
command = "bun test"
timeout_secs = 900

[verification]
test = "unit"
protect = ["math.test.ts"]

[restrictions]
network = "restricted"
allow_egress = []
forbidden_commands = ['\bgit\s+push\b']
effects = []
push = false
```

```bash
orbd host project add --file projects/range-tool.toml
orbd host project show range-tool
orbd host project resolve range-tool
orbd host create work --project range-tool --size small
orbd host contract --orb-name work
```

Registering does not clone or run the repository; creation does. With `--project`, use the
spec's `allow_egress` for setup rather than a simultaneous create-time override. A run
started with `--project range-tool` inherits restrictions it cannot loosen and uses the
approved verification command unless an approved alternative is selected. Command regexes
are defense in depth, not a shell sandbox. `network = "full"` is refused by this profile.

Do not copy this project's full Docker acceptance suite into another orb's default checks:
orbs do not get the host Docker socket or firewall authority. Use checks runnable inside the
project's prepared environment.

## Agent Skills and feature maps

Skills use Agent Skills frontmatter: the name matches the directory, and a description
tells the agent when to load the body. Project skills live under `.agents/skills/`.
User roots are `~/.config/agents/skills/` and `~/.agents/skills/`, on the operator host and
inside the orb. Project skills win collisions. The tool uses scoped names such as
`project:verifying-range-tool`; user skills cannot declare project verification checks.

For a generated verify skill, ask the contractor to use **create-verification-skill** to
inspect your source and tools, author the skill and a feature map, and execute a real mapped
journey. This is an agent procedure, not a generator that guesses your application's checks.
Use **maintain-verification-skill** when features or workflows change.

The resulting skill can declare checks with `metadata.imorb.verify-command`. Its feature
map should link each user-visible capability to setup, inputs, expected outputs, evidence
and cleanup. The command must really exercise those checks; metadata alone runs no journey.
See the working [ImOrb verify skill](../.agents/skills/verifying-imorb/SKILL.md) and its
[feature map](../.agents/skills/verifying-imorb/features/README.md).

Declarations are captured when a run is created and combined with its operator checks.
They run both in the orb and in independent verification. A newly generated declaration
affects the **next** run, so execute new checks manually during generation. Protect the
verification scripts themselves if the writer must not change them. Skill discovery reads
instructions and bounded resources; it does not autoexecute scripts or MCP configuration.
For the full format, precedence, confinement and audit limits, read [contractor skills](contractor-skills.md).

## Services and secrets

Use `.agents/orbd.toml` for declared services, not detached processes started in a setup or
resume hook. For example, given an `app/server.ts` that binds `0.0.0.0:$PORT`:

```toml
[hooks.setup]
timeout_secs = 1200
[hooks.resume]
timeout_secs = 60

[services.web]
command = "exec bun server.ts"
cwd = "app"
port = 4000
health = "/healthz"
restart = "on-failure"
required = true
```

A required service gates activation until healthy. The framework supplies `PORT` and orb
metadata. Application secrets belong in the **host secret store**, delivered as
`ORB_SECRET_*` to resume hooks; provider API keys belong in the separate **host credential
store** and must never reach the orb. Inspect snapshot exclusions and credential-audit
limits before handling sensitive data. See [platform](platform.md) and [operations](operations.md).

[Documentation index](README.md) · [Coding workflow](coding-workflow.md)
