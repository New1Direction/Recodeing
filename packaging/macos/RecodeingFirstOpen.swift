// First-open writable workspace initializer for Recodeing.app.
// Ensures a brand-new Mac user opening Recodeing lands directly in a real, writable
// ~/RecodeingApps/welcome project instead of a read-only demo or raw folder dialog. Its one page
// says what to do next: ask in the chat, or open their own code.

import Foundation

enum RecodeingFirstOpen {
    static func ensureDefaultWorkspace() -> URL? {
        let fm = FileManager.default
        let dir = recodeHomeDirectory()
            .appendingPathComponent("RecodeingApps", isDirectory: true)
            .appendingPathComponent("welcome", isDirectory: true)
        do {
            try fm.createDirectory(at: dir, withIntermediateDirectories: true)
        } catch {
            return nil
        }
        let indexFile = dir.appendingPathComponent("index.html")
        if !fm.fileExists(atPath: indexFile.path) {
            let html = """
                <!DOCTYPE html>
                <html lang="en">
                <head>
                  <meta charset="UTF-8" />
                  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
                  <title>Welcome to Recodeing</title>
                  <link rel="stylesheet" href="styles.css" />
                </head>
                <body>
                  <main class="shell">
                    <span class="pill">Starter project</span>
                    <h1>This folder is yours to try things in</h1>
                    <p>Say what you want in the chat, for example "turn this page into a site for my bakery". To work on your own code, choose Open folder on the Home screen.</p>
                  </main>
                </body>
                </html>
                """
            let css = """
                :root { color-scheme: dark; }
                body {
                  margin: 0; min-height: 100dvh; display: grid; place-items: center; padding: 28px;
                  background: radial-gradient(circle at 50% 0%, rgba(74,222,128,.12), transparent 58%), #0b0e14;
                  color: #f3f5f8; font-family: -apple-system, BlinkMacSystemFont, system-ui, sans-serif;
                }
                .shell {
                  max-width: 520px; padding: 28px; border-radius: 18px;
                  background: #141923; border: 1px solid rgba(255,255,255,.1);
                }
                .pill {
                  display: inline-block; padding: 4px 10px; border-radius: 999px; font-size: 11.5px;
                  font-weight: 600; color: #4ade80; background: rgba(74,222,128,.12);
                }
                h1 { margin: 12px 0 8px; font-size: 24px; letter-spacing: -0.02em; }
                p { margin: 0; color: #94a3b8; line-height: 1.55; font-size: 14px; }
                """
            try? html.write(to: indexFile, atomically: true, encoding: .utf8)
            try? css.write(to: dir.appendingPathComponent("styles.css"), atomically: true, encoding: .utf8)
        }
        Launch.writeProject(dir)
        return dir
    }
}
