import { cp, mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

// The repository's Markdown is the source of truth. These generated files are
// ignored by Git and recreated before the site is built or started.
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const guides = path.resolve(root, '../docs');
const content = path.join(root, 'content/docs');
const publicDir = path.join(root, 'public');

const pages = [
  ['README.md', 'index', 'Documentation', 'A map of the guides, visuals, and reference.'],
  ['EXPLAINED.md', 'explained', 'Recodeing, explained', 'A plain-English guide to the coding team and its workspaces.'],
  ['PRODUCT_DIRECTION.md', 'product-direction', 'Product direction', 'The everyday experience for beginners and developers, and how to measure it.'],
  ['OVERVIEW.md', 'overview', 'Recodeing and its swarm', 'The idea, the workflow, and what is built today.'],
  ['GETTING_STARTED.md', 'getting-started', 'Getting started', 'Build Recodeing and try a scripted dashboard or swarm without an AI account.'],
  ['SWARM_GUIDE.md', 'swarm-guide', 'Follow a swarm task', 'From a task to a proposal you can review.'],
  ['DASHBOARD.md', 'dashboard', 'Live dashboard and editors', 'Run a local live session and start it from VS Code or Neovim.'],
  ['IMORB.md', 'workspaces', 'Durable workspaces and goals', 'Use Recodeing workspaces for a budgeted swarm goal.'],
  ['MCP_GUIDE.md', 'mcp-guide', 'Connect tools with MCP', 'Review, start, and use a selected MCP server.'],
  ['SAFETY.md', 'safety', 'Safety and boundaries', 'Understand permissions, copies, model providers, and checks.'],
  ['FAQ.md', 'faq', 'Frequently asked questions', 'Plain answers to common questions.'],
  ['REFERENCE.md', 'reference', 'CLI reference', 'Commands, configuration, workflows, and limits.'],
  ['ARCHITECTURE.md', 'architecture', 'Architecture', 'How the Rust, C, and C++ layers fit together.'],
  ['TOOLS.md', 'tools', 'Tool contracts', 'The tools and their current contracts.'],
  ['NAMES.md', 'names', 'Names and status', 'A map of implemented, partial, and planned features.'],
  ['COMPETITIVE_GAPS.md', 'competitive-gaps', 'Competitive roadmap', 'Evidence-backed gaps and milestones for Recodeing.'],
  ['REMOTE_EXECUTION.md', 'remote-execution', 'Remote execution', 'Research and open questions for future remote workers.'],
  ['MERGE_NOTES.md', 'merge-notes', 'Combined project notes', 'The runtime import, shared workspace, and legacy boundaries.'],
  ['CONTRIBUTING.md', 'contributing', 'Contributing', 'Work on the code and documentation.'],
  ['LAUNCH_CHECKLIST.md', 'launch-checklist', 'Public launch checklist', 'Review distribution, testing, and communication before a public launch.'],
];
const routes = new Map(pages.map(([file, slug]) => [file, slug === 'index' ? '/docs' : `/docs/${slug}`]));
const repository = 'https://github.com/New1Direction/Recodeing/blob/main';

function targetFor(target) {
  const [filename, fragment] = target.split('#', 2);
  let result;
  if (filename === '../README.md') result = fragment ? '/docs/reference' : '/';
  else if (filename === '../AGENTS.md') result = `${repository}/AGENTS.md`;
  else if (filename === '../SECURITY.md') result = `${repository}/SECURITY.md`;
  else if (filename.startsWith('../integrations/')) result = `https://github.com/New1Direction/Recodeing/tree/main/${filename.slice(3)}`;
  else if (filename.startsWith('../orbd/') || filename.startsWith('../examples/')) result = `${repository}/${filename.slice(3)}`;
  else if (filename === 'explorer.html') result = '/field-guide.html';
  else if (filename === 'assets/README.md') result = `${repository}/docs/assets/README.md`;
  else if (filename.startsWith('assets/')) result = `/${filename}`;
  else if (routes.has(filename)) result = routes.get(filename);
  else return target;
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
    body = body.replace(/```mermaid\n[\s\S]*?```/, '![A task moves from two read-only investigators to a builder, an optional check, a reviewer, and your decision.](/assets/swarm-flow.svg)');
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
let fieldGuide = await readFile(path.join(guides, 'explorer.html'), 'utf8');
fieldGuide = fieldGuide.replace(/href="([^"]+)"/g, (_, target) => `href="${targetFor(target)}"`);
await writeFile(path.join(publicDir, 'field-guide.html'), fieldGuide);
console.log(`Synced ${pages.length} guides, the interactive field guide, and their artwork.`);
