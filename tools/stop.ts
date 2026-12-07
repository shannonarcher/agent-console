// Stops the console: the web server and the engine host (ends every agent process).
//   bun run stop            everything
//   bun run stop --web      only the web server (agents keep running)
const PORT = process.env.PORT ?? "4810";
const webOnly = process.argv.includes("--web");
try {
  const r = await fetch(`http://127.0.0.1:${PORT}/admin/shutdown`, {
    method: "POST",
    headers: webOnly ? { "x-console-admin": "1" } : { "x-console-admin": "1", "x-console-scope": "all" },
  });
  console.log(`shutdown (${webOnly ? "web" : "all"}): ${r.status} ${await r.text()}`);
} catch (e) {
  console.log(`nothing listening on :${PORT} (${(e as Error).message})`);
}
