import { existsSync, statSync } from 'node:fs';
import { cp, mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

// The repository's Markdown is the source of truth. These generated files are
// ignored by Git and recreated before the site is built or started.
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const guides = path.resolve(root, '../docs');
const uiAssets = path.resolve(root, '../crates/recode-server/ui');
const content = path.join(root, 'content/docs');
const publicDir = path.join(root, 'public');
const basePath = process.env.NEXT_PUBLIC_DOCS_BASE_PATH || '';

const pages = [
  ['README.md', 'index', 'Documentation Hub', 'Guides, quickstart, App Studio, remote agents, CLI reference, and safety boundaries.'],
  ['TRY_IT.md', 'try-it', 'Quickstart', 'Install Recodeing, connect your existing AI plan or API key, and run your first task.'],
  ['STUDIO_AND_CLOUD.md', 'studio-and-cloud', 'App Studio, remote agents & Phone', 'Build full-stack web apps with live preview, teleport tasks to remote agents, collaborate in multiplayer rooms, and pair your phone via QR.'],
  ['CLAUDE_AGENT.md', 'claude-agent', 'Use a Claude plan', 'Connect Recodeing through an existing Claude Code subscription.'],
  ['CHATGPT_PLAN.md', 'chatgpt-plan', 'Use a ChatGPT plan', 'Sign in with a ChatGPT account instead of pasting an OpenAI API key.'],
  ['GEMINI_AGENT.md', 'gemini-agent', 'Use a Gemini plan', 'Connect Recodeing through your local Gemini CLI Google sign-in.'],
  ['EXPLAINED.md', 'explained', 'Recodeing, explained', 'A plain-English guide to how Recodeing works and keeps your files safe.'],
  ['FAQ.md', 'faq', 'Frequently asked questions', 'Plain answers to common questions about plans, models, sandboxing, and Studio.'],
  ['DASHBOARD.md', 'dashboard', 'Mac App & Live Dashboard', 'Use Recodeing.app, Browser Studio, live split preview, and editor integrations.'],
  ['DEBUGGER.md', 'debugger', 'Thread Debugger', 'See what an agent did step by step, go back, and try up to 30 other ways from an earlier step.'],
  ['SWARM_GUIDE.md', 'swarm-guide', 'Swarms & orchestration', 'Interactive Multi-Agent Swarms (/swarm) and CLI proposal pipelines (--swarm).'],
  ['BOTS.md', 'bots', 'Background Bots', 'Persistent coding agents that watch a project and queue verified PRs.'],
  ['CLOUD.md', 'cloud', 'Self-Hosted Cloud Server', 'Run Recodeing Bots and ImOrb continuously on a Linux VM behind Tailscale HTTPS.'],
  ['TEAM_AND_PROOF.md', 'team-and-proof', 'Team Governance & PR Proofs', 'Commit Git-native team guardrails and stamp verifiable execution receipts onto PRs.'],
  ['REFERENCE.md', 'reference', 'CLI reference', 'Commands, flags, configuration files, workflows, and limits.'],
  ['ACP.md', 'acp', 'ACP agent (Zed & T3 Code)', 'Run Recodeing as an ACP coding agent inside Zed and compatible editors.'],
  ['MCP_GUIDE.md', 'mcp-guide', 'Connect tools with MCP', 'Inspect, trust, start, and use Model Context Protocol servers.'],
  ['UNPLUGGED.md', 'unplugged', 'Unplugged mode', 'Minimal shell-and-meter mode (--unplugged) with full OS sandbox and spend guarantees.'],
  ['PRESSINGS.md', 'pressings', 'Pressings', 'Pages agents publish locally, with every version kept in an embedded gallery.'],
  ['MATERIALS.md', 'materials', 'Looks and materials', 'Customize presets, glass surfaces, button styles, and hover effects.'],
  ['WALLPAPERS.md', 'wallpapers', 'Live wallpapers', 'Use your own video, image or page as a live dashboard wallpaper.'],
  ['THEMES_AND_MODS.md', 'themes-and-mods', 'Themes and mods', 'Create custom color themes and page style modifications.'],
  ['SAFETY.md', 'safety', 'Safety and boundaries', 'Understand OS sandboxing, permission gates, secret redaction, spend caps, and limits.'],
  ['SANDBOX.md', 'sandbox', 'Instant Sandbox (Wasm Linux)', 'Run isolated Alpine or Debian Linux commands in WebAssembly without Docker or root.'],
  ['BENCHMARKS.md', 'benchmarks', 'Benchmarks & token efficiency', 'Reproducible recode bench harness results, prompt-cache stability, and spend receipts.'],
  ['MEMORY_AND_VAULT.md', 'memory-and-vault', 'Memory, receipts & Trace Vault', 'Local Markdown memory, RL receipts, compaction, and redacted dataset archives.'],
  ['GETTING_STARTED.md', 'getting-started', 'Offline demo & build from source', 'Try a scripted offline session without an AI account or compile Recodeing from source.'],
  ['ARCHITECTURE.md', 'architecture', 'Architecture', 'How the Rust, C, and C++ workspace crates fit together.'],
  ['RIFFS.md', 'riffs', 'Built-in skills', 'Research, design, charts, scroll stories and experiments, with tools that check the result.'],
  ['TOOLS.md', 'tools', 'Tool contracts', 'Built-in tools and their exact runtime contracts.'],
  ['KERNEL.md', 'kernel', 'The decision kernel', 'Kani-verified no_std rules behind Recodeing gates, budgets, and handoffs.'],
  ['OVERVIEW.md', 'overview', 'Recodeing and its swarm', 'How read-only scouts, isolated builders, and reviewers coordinate on a task.'],
  ['MONITOR.md', 'monitor', 'Monitor, Worktrees & Omarchy', 'Track live spend, cache hit rate, Waybar output, and worktree pruning.'],
  ['HARNESS.md', 'harness', 'Harness hygiene & config sync', 'Output truncation caps, log pruning, and Git config synchronization.'],
  ['UPHILL.md', 'uphill', 'Uphill and Climb', 'Benchmark footprint, speed, and correctness targets directly inside Recodeing.'],
  ['AGENT_TUI.md', 'agent-tui', 'QA TUI & mcp serve', 'Split-screen Markdown QA checklist TUI and headless browser/app MCP engine.'],
  ['IMORB.md', 'workspaces', 'Durable workspaces and goals', 'Use Recodeing workspaces for budgeted multi-step swarm goals.'],
  ['CONTRIBUTING.md', 'contributing', 'Contributing', 'Work on the codebase, tests, and documentation.'],
  ['RELEASING.md', 'releasing', 'Releasing Recodeing', 'Tagging releases, building macOS/Linux archives, signing, and Homebrew updates.'],
  // Preserved legacy/internal notes so existing links and bookmarks never 404.
  ['V1_RELEASE.md', 'v1-release', 'Recodeing v1.0 Release Notes', 'Historical release notes for Recodeing v1.0.0.'],
  ['PRODUCT_DIRECTION.md', 'product-direction', 'Product direction', 'Everyday experience goals and usability benchmarks.'],
  ['NAMES.md', 'names', 'Names and status', 'A map of implemented, partial, and planned internal names.'],
  ['COMPETITIVE_GAPS.md', 'competitive-gaps', 'Competitive roadmap', 'Historical competitive gap notes and milestones.'],
  ['REMOTE_EXECUTION.md', 'remote-execution', 'Remote execution notes', 'Early design notes on remote worker execution.'],
  ['MERGE_NOTES.md', 'merge-notes', 'Combined project notes', 'Historical notes on the runtime import and workspace boundaries.'],
  ['LAUNCH_CHECKLIST.md', 'launch-checklist', 'Public launch checklist', 'Distribution, security, and verification checklist for public releases.'],
];

const routes = new Map(pages.map(([file, slug]) => [file, slug === 'index' ? '/docs' : `/docs/${slug}`]));
const repoBase = 'https://github.com/New1Direction/Recodeing';

function targetFor(target, { prefixStaticBasePath = false } = {}) {
  const [filename, fragment] = target.split('#', 2);
  let result;
  if (filename === '../site/index.html') {
    result = 'https://new1direction.github.io/Recodeing/';
  } else if (filename === '../README.md') {
    result = fragment ? '/docs/reference' : '/';
  } else if (filename.startsWith('../')) {
    const rel = filename.slice(3);
    const localTarget = path.resolve(guides, filename);
    const kind = existsSync(localTarget) && statSync(localTarget).isDirectory() ? 'tree' : 'blob';
    result = `${repoBase}/${kind}/main/${rel}`;
  } else if (filename === 'explorer.html') {
    result = '/field-guide.html';
  } else if (filename === 'assets/README.md') {
    result = `${repoBase}/blob/main/docs/assets/README.md`;
  } else if (filename.startsWith('assets/')) {
    result = `/${filename}`;
  } else if (routes.has(filename)) {
    result = routes.get(filename);
  } else {
    return target;
  }

  if (prefixStaticBasePath && basePath && result.startsWith('/')) {
    result = `${basePath}${result === '/' ? '' : result}` || '/';
  }
  return result + (fragment ? `#${fragment}` : '');
}

await mkdir(content, { recursive: true });
await mkdir(publicDir, { recursive: true });
const publicDocsDir = path.join(publicDir, 'docs');
await mkdir(publicDocsDir, { recursive: true });

for (const [file, slug, title, description] of pages) {
  let body = await readFile(path.join(guides, file), 'utf8');
  body = body.replace(/^# [^\n]+\n+/, '');
  body = body.replace(/\]\(([^\s)]+)([^)]*)\)/g, (_, target, suffix) => `](${targetFor(target)}${suffix})`);
  // GitHub renders Mermaid fences itself. Use the matching accessible SVG in
  // the Fumadocs site, where fenced Mermaid otherwise appears as source text.
  if (file === 'OVERVIEW.md') {
    body = body
      .replace(
        /```mermaid\nflowchart LR\n[\s\S]*?```/,
        '![1-click Opus 5.5 + Gemini 4 Neon orchestration, sandbox gate execution, and automatic Second Ear diff audit.](/assets/sota-orchestration.svg)',
      )
      .replace(
        /```mermaid\nflowchart TD\n\s+task\["Your coding task"\][\s\S]*?```/,
        '![A task moves from two read-only investigators to a builder, an optional check, a reviewer, and your decision.](/assets/swarm-flow.svg)',
      );
  }
  const frontmatter = `---\ntitle: ${JSON.stringify(title)}\ndescription: ${JSON.stringify(description)}\n---\n\n`;
  const docContent = frontmatter + body;
  await writeFile(path.join(content, `${slug}.md`), docContent);

  const rawText = `# ${title}\n\n${description}\n\n${body}`;
  if (slug === 'index') {
    await writeFile(path.join(publicDir, 'docs.md'), rawText);
    await writeFile(path.join(publicDir, 'docs.txt'), rawText);
  } else {
    await writeFile(path.join(publicDocsDir, `${slug}.md`), rawText);
    await writeFile(path.join(publicDocsDir, `${slug}.txt`), rawText);
  }
}

await cp(path.join(guides, 'assets'), path.join(publicDir, 'assets'), { recursive: true });
await cp(path.join(uiAssets, 'orb.png'), path.join(publicDir, 'orb.png'));
await cp(path.join(uiAssets, 'space-grotesk.woff2'), path.join(publicDir, 'space-grotesk.woff2'));

let fieldGuide = await readFile(path.join(guides, 'explorer.html'), 'utf8');
fieldGuide = fieldGuide.replace(
  /href="([^"]+)"/g,
  (_, target) => `href="${targetFor(target, { prefixStaticBasePath: true })}"`,
);
await writeFile(path.join(publicDir, 'field-guide.html'), fieldGuide);
console.log(`Synced ${pages.length} guides, the interactive field guide, and their artwork.`);
