// Optional end-to-end test. Requires a local Playwright installation and Chromium.
// No provider or external network is used; each run gets a temporary HOME and project.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || "playwright");

const root = path.resolve(__dirname, "../../..");
const binary =
  process.env.RECODE_BINARY || path.join(root, "target/debug/recode");
const browserPath = process.env.CHROMIUM_PATH || "/usr/bin/chromium";

async function start(project, mock) {
  const env = {
    PATH: process.env.PATH,
    HOME: project,
    RECODE_HOME: path.join(project, "state"),
  };
  const mockPath = path.isAbsolute(mock)
    ? mock
    : path.join(root, "examples", mock);
  const child = spawn(
    binary,
    ["dashboard", "--project", project, "--mock", mockPath],
    { env, stdio: ["ignore", "pipe", "pipe"] },
  );
  let stdout = "",
    stderr = "";
  child.stderr.on("data", (chunk) => {
    stderr += chunk;
  });
  const url = await new Promise((resolve, reject) => {
    const timer = setTimeout(
      () => reject(new Error(`dashboard did not start: ${stderr}`)),
      10000,
    );
    child.on("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`dashboard exited: ${code}; ${stderr}`));
    });
    child.stdout.on("data", (chunk) => {
      stdout += chunk;
      const match = stdout.match(/http:\/\/127\.0\.0\.1:\d+\/#([a-f0-9]{64})/);
      if (match) {
        clearTimeout(timer);
        resolve(match[0]);
      }
    });
  });
  return { child, url };
}

async function stop(server) {
  if (server.child.exitCode !== null) return;
  const done = once(server.child, "exit");
  server.child.kill("SIGINT");
  const timer = setTimeout(() => server.child.kill("SIGKILL"), 3000);
  await done;
  clearTimeout(timer);
}

function handshake(url, origin, host) {
  const parsed = new URL(url);
  return new Promise((resolve, reject) => {
    const request = http.request({
      hostname: "127.0.0.1",
      port: parsed.port,
      path: "/session",
      headers: {
        Host: host || parsed.host,
        Origin: origin,
        Connection: "Upgrade",
        Upgrade: "websocket",
        "Sec-WebSocket-Version": "13",
        "Sec-WebSocket-Key": "MDEyMzQ1Njc4OWFiY2RlZg==",
        "Sec-WebSocket-Protocol": `recode-v1.${parsed.hash.slice(1)}`,
      },
    });
    request.on("response", (response) => {
      response.resume();
      resolve(response.statusCode);
    });
    request.on("upgrade", (response, socket) => {
      socket.destroy();
      resolve(response.statusCode);
    });
    request.on("error", reject);
    request.end();
  });
}

async function startPage(browser, server, width = 1440) {
  const page = await browser.newPage({ viewport: { width, height: 900 } });
  page.on("dialog", (dialog) => dialog.accept());
  await page.goto(server.url);
  await page.getByText("Connected", { exact: true }).waitFor();
  assert.equal(
    new URL(page.url()).hash,
    "",
    "capability should be removed from visible URL",
  );
  assert.equal(
    await page.evaluate(
      () =>
        document.documentElement.scrollWidth <=
        document.documentElement.clientWidth + 1,
    ),
    true,
    "viewport should not overflow horizontally",
  );
  return page;
}

async function task(page, text) {
  await page.locator("#prompt").fill(text);
  await page.getByRole("button", { name: "Send task" }).click();
}

async function finish(page) {
  await page.getByRole("button", { name: "End session" }).click();
  await page.getByText("Session ended", { exact: true }).first().waitFor();
}

async function main() {
  const temp = fs.mkdtempSync(
    path.join(os.tmpdir(), "recode-dashboard-browser-"),
  );
  const browser = await chromium.launch({
    headless: true,
    executablePath: browserPath,
    args: ["--no-sandbox"],
  });
  const servers = [];
  try {
    const project1 = path.join(temp, "choice");
    fs.mkdirSync(project1);
    const choice = await start(project1, "mock-ask-choice.json");
    servers.push(choice);
    const origin = new URL(choice.url).origin;
    assert.equal(
      await handshake(choice.url, "https://attacker.example"),
      403,
      "cross-origin request rejected",
    );
    assert.equal(
      await handshake(choice.url, origin, "attacker.example"),
      403,
      "foreign host rejected",
    );
    assert.equal(
      await handshake(
        choice.url.replace(/#[a-f0-9]{64}$/, `#${"0".repeat(64)}`),
        origin,
      ),
      403,
      "wrong capability rejected",
    );
    const page1 = await startPage(browser, choice);
    if (process.env.DASHBOARD_INITIAL_SCREENSHOT)
      await page1.screenshot({
        path: process.env.DASHBOARD_INITIAL_SCREENSHOT,
        fullPage: true,
      });
    assert.equal(
      await handshake(choice.url, origin),
      409,
      "a second session cannot start",
    );
    await task(page1, "Help me choose a database");
    await page1
      .getByText("Which database should we use?", { exact: true })
      .waitFor();
    await page1.getByRole("button", { name: "SQLite", exact: true }).click();
    await page1
      .getByText("Thanks — I have your answer.", { exact: true })
      .waitFor();
    await finish(page1);
    await page1.close();

    const stopProject = path.join(temp, "stop");
    fs.mkdirSync(stopProject);
    const stopping = await start(stopProject, "mock-ask-choice.json");
    servers.push(stopping);
    const stopPage = await startPage(browser, stopping);
    await task(stopPage, "Help me choose a database");
    await stopPage
      .getByText("Which database should we use?", { exact: true })
      .waitFor();
    await stopPage
      .getByRole("button", { name: "Stop turn", exact: true })
      .click();
    await stopPage.locator("#question").waitFor({ state: "hidden" });
    await stopPage
      .getByText("Session ended", { exact: true })
      .first()
      .waitFor();
    await stopPage.close();

    for (const decision of ["Deny", "Allow once"]) {
      const project = path.join(temp, decision.replaceAll(" ", "-"));
      fs.mkdirSync(project);
      fs.writeFileSync(path.join(project, "a.txt"), "first and third\n");
      fs.writeFileSync(path.join(project, "b.txt"), "second\n");
      const server = await start(project, "mock-multifile-edit.json");
      servers.push(server);
      const page = await startPage(
        browser,
        server,
        decision === "Deny" ? 1440 : 390,
      );
      await task(page, "Update the two files");
      await page.getByText("PERMISSION REQUEST", { exact: true }).waitFor();
      assert.equal(
        await page.evaluate(
          () =>
            document.documentElement.scrollWidth <=
            document.documentElement.clientWidth + 1,
        ),
        true,
        "permission panel should fit the viewport",
      );
      assert.match(
        await page.locator("#question-detail").textContent(),
        /a\.txt/,
      );
      if (process.env.DASHBOARD_SCREENSHOT && decision === "Deny")
        await page.screenshot({
          path: process.env.DASHBOARD_SCREENSHOT,
          fullPage: true,
        });
      await page.getByRole("button", { name: decision, exact: true }).click();
      await page
        .getByText("The scripted multi-file edit finished.", { exact: true })
        .waitFor();
      assert.equal(
        fs.readFileSync(path.join(project, "a.txt"), "utf8"),
        decision === "Deny" ? "first and third\n" : "one and 3\n",
      );
      assert.equal(
        fs.readFileSync(path.join(project, "b.txt"), "utf8"),
        decision === "Deny" ? "second\n" : "two\n",
      );
      await finish(page);
      await page.close();
    }
    const hostileProject = path.join(temp, "untrusted");
    fs.mkdirSync(hostileProject);
    const hostileMock = path.join(temp, "untrusted.json");
    fs.writeFileSync(
      hostileMock,
      JSON.stringify({
        format: "recode-mock@v1",
        steps: [
          {
            text: 'Literal <img src=x onerror="window.recodeXss=1"> \u202ehidden \u061cmore',
            usage: { input: 5, output: 8, cache_read: 10, cache_write: 0 },
          },
        ],
      }),
    );
    const hostile = await start(hostileProject, hostileMock);
    servers.push(hostile);
    const page = await startPage(browser, hostile);
    await task(page, "Show the supplied text");
    await page.getByText(/Literal <img/).waitFor();
    assert.equal(
      await page.locator("img").count(),
      0,
      "untrusted output must remain text",
    );
    assert.equal(await page.evaluate(() => window.recodeXss), undefined);
    assert.match(
      await page.locator("#timeline").textContent(),
      /\\u\{202e\}/,
      "direction control made visible",
    );
    assert.match(
      await page.locator("#timeline").textContent(),
      /\\u\{061c\}/,
      "Arabic direction control made visible",
    );
    await page.waitForFunction(
      () => document.getElementById("input-tokens").textContent === "5",
    );
    assert.equal(await page.locator("#cache-read").textContent(), "10");
    assert.equal(await page.locator("#cache-write").textContent(), "0");
    assert.equal(await page.locator("#output-tokens").textContent(), "8");
    assert.equal(await page.locator("#cost").textContent(), "Unknown");
    await finish(page);
    await page.close();
    console.log(
      "Dashboard browser checks passed: host/origin/token, single use, choice and stop, deny, allow, untrusted text, desktop and mobile.",
    );
  } finally {
    await browser.close();
    for (const server of servers) await stop(server);
    fs.rmSync(temp, { recursive: true, force: true });
  }
}
main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
