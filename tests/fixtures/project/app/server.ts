// Fixture service: records every process start so tests can count instances.
import { appendFileSync, existsSync, mkdirSync } from "node:fs";
mkdirSync("../.state", { recursive: true });
appendFileSync("../.state/web-starts.log", `${process.pid} epoch=${process.env.ORB_ACTIVATION_EPOCH} ${Date.now()}\n`);
Bun.serve({
  port: Number(process.env.PORT),
  hostname: "127.0.0.1",
  fetch(req) {
    const url = new URL(req.url);
    if (url.pathname === "/healthz") {
      // Tests flip health by creating this file.
      return existsSync("../.state/unhealthy") ? new Response("sick", { status: 503 }) : new Response("ok");
    }
    if (url.pathname === "/pid") return new Response(String(process.pid));
    return new Response(`${process.env.GREETING} (pid ${process.pid})`);
  },
});
console.log(`web listening on ${process.env.PORT}`);
