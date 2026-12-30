// Run with node after cargo build -p recode. Uses an empty temporary project and local fixtures.
"use strict";
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || "playwright");
const { spawn } = require("node:child_process");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");

async function main() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "project-board-"));
  const child = spawn(path.resolve(__dirname,"../../../target/debug/recode"),
    ["dashboard","--project",dir], { env:{ HOME:dir, PATH:process.env.PATH,
      RECODE_HOME:path.join(dir,"state"), RECODE_UI_DIR:path.resolve(__dirname,"../ui"), RECODE_NO_UPDATE_CHECK:"1" } });
  let browser;
  try {
    const url = await new Promise((resolve,reject) => {
      const timeout = setTimeout(()=>reject(Error("dashboard timed out")),10000);
      child.once("error",reject);
      child.stderr.pipe(process.stderr);
      child.stdout.on("data", data => {
        const match = String(data).match(/http:\/\/127\.0\.0\.1:\d+\/#\w{64}/);
        if (match) {clearTimeout(timeout); resolve(match[0]);}
      });
    });
    browser = await chromium.launch({ executablePath:process.env.CHROMIUM_PATH || "/usr/bin/chromium", args:["--no-sandbox"] });
    const page = await browser.newPage({serviceWorkers:"block"});
    page.setDefaultTimeout(7000);
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    const fixtures = {
      "/api/swarms":{swarms:[{id:"a",title:"Plan release",status:"running"}]},
      "/api/orbs":{orbs:[{id:"b",title:"Remote build",status:"RUNNING"}]},
      "/api/walkaway/runs":{runs:[{id:"c",title:"Paused run",state:"FUSE_BLOWN"}]},
      "/api/bots/inbox":{items:[{due:true,bot_name:"Builder",item:{title:"Choose a patch"}}]},
      "/api/changes/pr-status":{pr:{title:"New PR",number:10,checks:[{name:"Linux",conclusion:"FAILURE"}]}}
    };
    await page.route("**/*", route => {
      const target = new URL(route.request().url());
      if (target.origin !== new URL(url).origin) return route.abort();
      const data = fixtures[target.pathname];
      return data ? route.fulfill({json:data}) : route.continue();
    });
    await page.goto(url);
    const home = page.locator("#home-view");
    await home.getByText("In progress",{exact:true}).waitFor();
    assert.equal(await home.locator(".rebot-mode-opt.is-active").innerText(),"Chat");
    for (const label of ["Plan release","Remote build","Paused run","Choose a patch","At its spending limit"])
      assert.ok((await home.innerText()).includes(label),label);
    await home.getByText("Watch this branch's pull request",{exact:true}).click();
    await home.getByText("1 failed",{exact:true}).waitFor();
    const picker = page.waitForEvent("filechooser");
    await home.getByText("Import a command…",{exact:true}).click();
    await (await picker).setFiles({name:"command.json",mimeType:"application/json",
      buffer:Buffer.from(JSON.stringify({version:1,id:"audit",label:"Run review",prompt:"Review changes"}))});
    await home.getByText("Run review").click();
    assert.equal(await home.locator("textarea").inputValue(),"Review changes");
    // Reject the write at the browser boundary. No team or model should start.
    await page.route("**/api/swarms", route => route.request().method() === "POST"
      ? route.fulfill({status:403,json:{error:"fixture stopped launch"}}) : route.fallback());
    const launch = page.waitForRequest(req => req.method() === "POST" && new URL(req.url()).pathname === "/api/swarms");
    await home.getByText("Swarm",{exact:true}).first().click();
    await home.locator(".composer-send-btn").click();
    assert.equal((await launch).postDataJSON().goal, "Review changes");
    await page.locator("#nav-session").click();
    await page.waitForFunction(() => document.querySelector("#prompt").value === "/swarm Review changes");
    const shot = await page.screenshot();
    const choose = page.waitForEvent("filechooser");
    await page.locator("#composer-annotate").click();
    await (await choose).setFiles({name:"test.png",mimeType:"image/png",buffer:shot});
    const canvas = page.locator(".project-annotation canvas");
    await canvas.waitFor();
    const box = await canvas.boundingBox();
    await page.mouse.move(box.x+20,box.y+20);
    await page.mouse.down();
    await page.mouse.move(box.x+150,box.y+150,{steps:10});
    await page.mouse.up();
    await page.getByText("Attach markup",{exact:true}).click();
    await page.locator("#composer-attachments").waitFor();
    assert.deepEqual(errors, []);
    console.log("Project dashboard checks passed");
  } finally {
    await browser?.close();
    child.kill();
    fs.rmSync(dir,{recursive:true,force:true});
  }
}
main().catch(error => {console.error(error);process.exitCode=1;});
