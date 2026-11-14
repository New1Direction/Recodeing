// Build a self-contained review page from the canonical production brief.
// Usage: bun build-review.ts /path/to/creating-artifacts/reference/page-template.html OUTPUT.html
import { readFileSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'

const [templatePath, outputPath] = process.argv.slice(2)
if (!templatePath || !outputPath) throw new Error('Expected template path and output HTML path')
const root = import.meta.dir
const template = readFileSync(templatePath, 'utf8')
const styles = template.match(/<style>[\s\S]*?<\/style>/)?.[0]
const script = template.match(/<script>[\s\S]*?<\/script>/)?.[0]
if (!styles || !script) throw new Error('Expected creating-artifacts template styles and script')
const markdown = readFileSync(join(root, 'README.md'), 'utf8')
let body = Bun.markdown.html(markdown)
body = body.replace(/<img src="(assets\/[^" ]+)" alt="([^"]*)"\s*\/?>/g, (_, path, alt) => {
  const data = readFileSync(join(root, path)).toString('base64')
  const id = path.split('/').pop().replace('.png', '')
  return `<figure id="fig-${id}"><img src="data:image/png;base64,${data}" alt="${alt}"/><figcaption>${alt} · generated reference, not final footage</figcaption></figure>`
})
// Markdown wraps an image in a paragraph; a figure must stand on its own.
body = body.replace(/<p>(<figure[\s\S]*?<\/figure>)<\/p>/g, '$1')
body = body.replace(/<table>/g, '<div class="table-wrap"><table>').replace(/<\/table>/g, '</table></div>')
const sections = body.split(/(?=<h2>)/)
const intro = sections.shift()!
const used = new Set<string>()
function blockID(text: string): string {
  const base = text.replace(/<[^>]*>/g, '').toLowerCase().replace(/[^a-z0-9]+/g, '-').slice(0, 75).replace(/-$/, '') || 'block'
  let id = base
  for (let n = 2; used.has(id); n++) id = `${base}-${n}`
  used.add(id)
  return id
}
body = sections.map(section => {
  const heading = section.match(/<h2>(.*?)<\/h2>/)![1]
  return `<section id="${blockID(heading)}">${section}</section>`
}).join('\n')
body = body.replace(/<(p|li|pre|tr)>([\s\S]*?)<\/\1>/g, (_, tag, text) => `<${tag} id="${blockID(text)}">${text}</${tag}>`)
const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>ImOrb: The Awakening — production pack</title>${styles}</head><body><div class="layout"><nav class="toc" aria-label="Contents"></nav><main><header id="top">${intro}</header>${body}</main></div>${script}</body></html>`
writeFileSync(resolve(outputPath), html)
console.log(`Built ${resolve(outputPath)} from ${join(root, 'README.md')}`)
