// Fixture service: records every process start so tests can count instances.
import { appendFileSync, existsSync, mkdirSync } from "node:fs";
mkdirSync("../.state", { recursive: true });
appendFileSync("../.state/web-starts.log", `${process.pid} epoch=${process.env.ORB_ACTIVATION_EPOCH} ${Date.now()}\n`);
Bun.serve({
  port: Number(process.env.PORT),
  hostname: "0.0.0.0", // reachable by the portal proxy from outside the sandbox
  fetch(req) {
    const url = new URL(req.url);
    if (url.pathname === "/healthz") {
      // Tests flip health by creating this file.
      return existsSync("../.state/unhealthy") ? new Response("sick", { status: 503 }) : new Response("ok");
    }
    if (url.pathname === "/pid") return new Response(String(process.pid));
    if (url.pathname === "/headers") {
      return Response.json({ cookie: req.headers.get("cookie"), authorization: req.headers.get("authorization"), path: url.pathname + url.search });
    }
    return new Response(`${process.env.GREETING} (pid ${process.pid})`);
  },
});
console.log(`web listening on ${process.env.PORT}`);
