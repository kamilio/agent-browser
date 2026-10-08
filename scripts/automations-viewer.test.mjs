// Opt in to real local sockets and an independent Chromium viewer:
// TMPDIR=/tmp AUTOMATIONS_VIEWER_TEST=1 bun test scripts/automations-viewer.test.mjs
// Build the native backend first with cargo build --locked --bin agent-browser.
import assert from "node:assert/strict";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { test } from "bun:test";

test.skipIf(process.env.AUTOMATIONS_VIEWER_TEST !== "1")(
  "Automations displays native JPEG frames across navigation and interaction",
  async () => {
    const automations = resolve(process.env.AUTOMATIONS_REPO ?? resolve(import.meta.dir, "../../../automations"));
    const load = (name) => import(pathToFileURL(resolve(automations, "packages/browser/src", name)).href);
    const [{ Cdp }, { ChromiumBackend }, { createBrowserWeb }, { createFetchServer }] = await Promise.all([
      load("cdp.ts"), load("chromium.ts"), load("web.ts"), load("http-server.ts"),
    ]);
    const binary = resolve(process.env.AGENT_BROWSER_TEST_BINARY ?? resolve(import.meta.dir, "../target/debug/agent-browser"));
    const fixtures = [
      { color: [34, 126, 210], body: '<h1>Form</h1><label>Name<input name="name"></label><select><option>One</option><option>Two</option></select>' },
      { color: [126, 34, 210], body: '<h1>Grid</h1><div style="display:grid;grid-template-columns:repeat(3,1fr)"><p>First</p><p>Second</p><p>Third</p></div>' },
      { color: [34, 210, 126], body: '<h1>Graphics</h1><svg width="80" height="40"><rect width="80" height="40" fill="red"/></svg><canvas width="80" height="40" id="canvas"></canvas><script>document.getElementById("canvas").getContext("2d").fillRect(0,0,80,40)</script>' },
    ];
    let server, observer;
    const backend = new ChromiumBackend(binary, { backend: "agent-browser" });
    const app = createBrowserWeb({ token: "", publicOrigin: "", remoteAddress: () => "127.0.0.1", backend });
    try {
      server = await createFetchServer({ hostname: "127.0.0.1", port: 0, fetch: request => {
        const path = new URL(request.url).pathname;
        if (path.startsWith("/browser")) return app.fetch(request);
        const fixture = fixtures[Number(path.slice(1))];
        if (!fixture) return new Response("Not found", { status: 404 });
        return new Response(`<!doctype html><title>Image fixture</title><body style="background:rgb(${fixture.color});color:white">${fixture.body}<button id="change" onclick="document.body.style.background='rgb(210,126,34)'">Change color</button></body>`, { headers: { "content-type": "text/html" } });
      }});
      const remote = await app.service.create({ ephemeral: true });
      await app.service.execute(remote.id, { command: "goto", url: `${server.url}0` });
      // Chromium is only the independent viewer. All fixture pages run in QuickJS.
      observer = await Cdp.launch(undefined, { backend: "chromium" });
      const { targetId } = await observer.send("Target.createTarget", { url: "about:blank" });
      const { sessionId } = await observer.send("Target.attachToTarget", { targetId, flatten: true });
      const send = (method, params = {}) => observer.send(method, params, sessionId);
      const evaluate = async expression => {
        const response = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
        assert(!response.exceptionDetails, JSON.stringify(response.exceptionDetails));
        return response.result.value;
      };
      await send("Page.enable");
      await send("Page.addScriptToEvaluateOnNewDocument", { source: `
        globalThis.frameProbe={decoded:0,failed:0};
        const originalBitmap=globalThis.createImageBitmap;
        globalThis.createImageBitmap=async(...args)=>{
          try {const bitmap=await originalBitmap(...args);frameProbe.decoded++;return bitmap;}
          catch(error){frameProbe.failed++;throw error;}
        };
      ` });
      await send("Page.navigate", { url: `${server.url}browser?session=${remote.id}` });
      const waitForColor = async color => {
        const deadline = performance.now() + 15000;
        let state;
        do {
          state = await evaluate(`(()=>{
            if(typeof displayReady==='undefined'||!displayReady||resizing||expectedViewport)return {ready:false};
            const screen=element('screen'),canvas=document.createElement('canvas');
            canvas.width=screen.width;canvas.height=screen.height;
            const context=canvas.getContext('2d');context.drawImage(screen,0,0);
            return {ready:true,pixel:Array.from(context.getImageData(canvas.width-20,canvas.height-20,1,1).data),probe:frameProbe};
          })()`);
          if (state.ready && color.every((value, index) => Math.abs(state.pixel[index] - value) <= 5)) {
            assert(state.probe.decoded > 0);
            assert.equal(state.probe.failed, 0);
            return;
          }
          await Bun.sleep(100);
        } while (performance.now() < deadline);
        assert.fail(`Viewer did not display ${color}: ${JSON.stringify(state)}`);
      };
      for (const [index, fixture] of fixtures.entries()) {
        if (index) await app.service.execute(remote.id, { command: "goto", url: `${server.url}${index}` });
        await waitForColor(fixture.color);
        await app.service.execute(remote.id, { command: "click", selector: "#change" });
        await waitForColor([210, 126, 34]);
      }
      // A short stability check catches immediate decode/reconnect loops only.
      // It is deliberately not evidence of the requested 24-hour endurance gate.
      await Bun.sleep(3000);
      await waitForColor([210, 126, 34]);
      assert.equal(await evaluate("frameProbe.failed"), 0);
    } finally {
      try { await observer?.close(); }
      finally {
        try { await app.close(); }
        finally { await server?.stop(true); }
      }
    }
  },
  90000,
);

test.skipIf(process.env.AUTOMATIONS_VIEWER_TEST !== "1")(
  "link and form navigation preserve response policy and trusted initialization on every HTTP host",
  async () => {
    const automations = resolve(process.env.AUTOMATIONS_REPO ?? resolve(import.meta.dir, "../../../automations"));
    const { Cdp } = await import(pathToFileURL(resolve(automations, "packages/browser/src/cdp.ts")).href);
    const binary = resolve(process.env.AGENT_BROWSER_TEST_BINARY ?? resolve(import.meta.dir, "../target/debug/agent-browser"));
    const requests = [];
    const server = Bun.serve({ hostname: "127.0.0.1", port: 0, async fetch(request) {
      const path = new URL(request.url).pathname;
      requests.push({ path, method: request.method, body: await request.text() });
      if (path === "/start") return new Response('<a id="next" href="/landing">Next document</a><form id="form" method="post" action="/policy"><input name="answer" value="42"></form>');
      if (path === "/policy") {
        await Bun.sleep(100); // Exercise completion after the initial request poll.
        return new Response('<title>Protected response</title><script>globalThis.untrustedScript=true</script>', { headers: { "content-security-policy": "script-src \'none\'" } });
      }
      if (path === "/slow") { await Bun.sleep(200); return new Response('<title>Superseded response</title>'); }
      return new Response('<title>Linked response</title><script>document.body.setAttribute("data-init",globalThis.trustedInit)</script>');
    }});
    let connection;
    try {
      connection = await Cdp.launch(binary, { backend: "agent-browser" });
      const { targetId } = await connection.send("Target.createTarget", { url: "about:blank" });
      const { sessionId } = await connection.send("Target.attachToTarget", { targetId, flatten: true });
      const send = (method, params = {}) => connection.send(method, params, sessionId);
      const read = async expression => {
        const result = await send("Runtime.evaluate", { expression, returnByValue: true });
        assert(!result.exceptionDetails, JSON.stringify(result.exceptionDetails));
        return result.result.value;
      };
      const waitFor = async title => {
        const deadline = performance.now() + 5000;
        while (await read("document.title") !== title) {
          assert(performance.now() < deadline, `Navigation to ${title} timed out`);
          await Bun.sleep(20);
        }
      };
      await send("Page.addScriptToEvaluateOnNewDocument", { source: "globalThis.trustedInit='installed'" });
      for (const host of ["127.0.0.1", "localhost."]) {
        const start = `http://${host}:${server.port}/start`;
        await send("Page.navigate", { url: start });
        await read("document.getElementById('next').click(); true");
        await waitFor("Linked response");
        assert.equal(await read("document.body.getAttribute('data-init')"), "installed");
        await send("Page.navigate", { url: start });
        await read("document.getElementById('form').requestSubmit(); true");
        await waitFor("Protected response");
        assert.equal(await read("typeof untrustedScript"), "undefined");
        assert.equal(await read("trustedInit"), "installed");
        await read("location.href='/slow'; true");
        await send("Page.navigate", { url: `http://${host}:${server.port}/landing` });
        await Bun.sleep(250);
        assert.equal(await read("document.title"), "Linked response");
      }
      assert.deepEqual(requests.filter(r => r.path === "/policy").map(({ method, body }) => ({ method, body })), [
        { method: "POST", body: "answer=42" }, { method: "POST", body: "answer=42" },
      ]);
    } finally {
      try { await connection?.close(); }
      finally { await server.stop(true); }
    }
  },
  30000,
);

test.skipIf(process.env.AUTOMATIONS_VIEWER_TEST !== "1")(
  "CDP fetches ordinary HTTP hosts and redirects instead of generating a placeholder",
  async () => {
    const automations = resolve(process.env.AUTOMATIONS_REPO ?? resolve(import.meta.dir, "../../../automations"));
    const { Cdp } = await import(pathToFileURL(resolve(automations, "packages/browser/src/cdp.ts")).href);
    const binary = resolve(process.env.AGENT_BROWSER_TEST_BINARY ?? resolve(import.meta.dir, "../target/debug/agent-browser"));
    const requests = [];
    const server = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch(request) {
      const url = new URL(request.url);
      requests.push(url.pathname);
      if (url.pathname === "/redirect") return new Response(null, { status: 302, headers: { location: "/landing" } });
      if (url.pathname === "/policy") return new Response('<!doctype html><title>CSP response</title><p>Protected page</p><script>globalThis.pageScriptRan=true</script>', { headers: { "content-type": "text/html", "content-security-policy": "script-src 'none'" } });
      return new Response('<!doctype html><title>Fetched navigation</title><h1>Actual server response</h1><script>document.body.setAttribute("data-initialized",globalThis.beforeNavigation)</script>', { headers: { "content-type": "text/html" } });
    }});
    let connection;
    try {
      connection = await Cdp.launch(binary, { backend: "agent-browser" });
      const { targetId } = await connection.send("Target.createTarget", { url: "about:blank" });
      const { sessionId } = await connection.send("Target.attachToTarget", { targetId, flatten: true });
      const send = (method, params = {}) => connection.send(method, params, sessionId);
      await send("Page.addScriptToEvaluateOnNewDocument", { source: "globalThis.beforeNavigation='installed'" });
      // The trailing-dot localhost spelling is valid DNS and bypasses the old
      // hard-coded loopback prefixes without requiring an external test site.
      const result = await send("Page.navigate", { url: `http://localhost.:${server.port}/redirect` });
      assert(!result.errorText, JSON.stringify(result));
      const read = await send("Runtime.evaluate", {
        expression: "JSON.stringify({title:document.title,text:document.body.innerText,initialized:document.body.getAttribute('data-initialized'),url:location.href})",
        returnByValue: true,
      });
      assert(!read.exceptionDetails, JSON.stringify(read.exceptionDetails));
      const page = JSON.parse(read.result.value);
      assert.equal(page.title, "Fetched navigation");
      assert(page.text.includes("Actual server response"));
      assert.equal(page.initialized, "installed");
      assert(page.url.endsWith("/landing"));
      assert.deepEqual(requests, ["/redirect", "/landing"]);
      await send("Page.navigate", { url: `http://localhost.:${server.port}/policy` });
      const policy = await send("Runtime.evaluate", { expression: "JSON.stringify({title:document.title,blocked:typeof pageScriptRan==='undefined',initialized:beforeNavigation})", returnByValue: true });
      assert.deepEqual(JSON.parse(policy.result.value), { title: "CSP response", blocked: true, initialized: "installed" });
      await send("Page.navigate", { url: `http://localhost.:${server.port}/zoom.us/` });
      assert.equal(requests.at(-1), "/zoom.us/");
      await send("Page.navigate", { url: "about:blank" });
      const blank = await send("Runtime.evaluate", { expression: "document.body.innerText", returnByValue: true });
      assert.equal(blank.result.value, "");
    } finally {
      try { await connection?.close(); }
      finally { await server.stop(true); }
    }
  },
  30000,
);
