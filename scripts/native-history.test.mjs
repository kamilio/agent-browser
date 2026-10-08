import assert from "node:assert/strict";
import { test } from "bun:test";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

test.skipIf(process.env.AUTOMATIONS_VIEWER_TEST !== "1")(
	"CDP history traverses client routes without losing their document and state",
	async () => {
		const root = resolve(process.env.AUTOMATIONS_REPO ?? "../../automations");
		const { Cdp } = await import(
			pathToFileURL(resolve(root, "packages/browser/src/cdp.ts")).href
		);
		const server = Bun.serve({
			hostname: "127.0.0.1",
			port: 0,
			fetch(request) {
				if (new URL(request.url).pathname === "/policy")
					return new Response(
						"<!doctype html><title>Policy history</title><script>globalThis.blockedScriptRan=true</script>",
						{
							headers: {
								"content-type": "text/html",
								"content-security-policy": "script-src 'none'",
							},
						},
					);
				return new Response(
					`<!doctype html><title>History fixture</title><p>${new URL(request.url).pathname}</p>`,
					{ headers: { "content-type": "text/html" } },
				);
			},
		});
		let c;
		try {
			c = await Cdp.launch(
				resolve(
					process.env.AGENT_BROWSER_TEST_BINARY ?? "target/debug/agent-browser",
				),
				{ backend: "agent-browser" },
			);
			const { targetId } = await c.send("Target.createTarget", {
				url: "about:blank",
			});
			const { sessionId } = await c.send("Target.attachToTarget", {
				targetId,
				flatten: true,
			});
			const send = (method, params = {}) => c.send(method, params, sessionId);
			const read = async (expression) => {
				const r = await send("Runtime.evaluate", {
					expression,
					returnByValue: true,
				});
				assert(!r.exceptionDetails, JSON.stringify(r));
				return r.result.value;
			};
			await send("Page.navigate", { url: `${server.url}previous` });
			await send("Page.navigate", { url: `${server.url}app` });
			await read(
				`globalThis.originalBody=document.body;globalThis.pops=[];addEventListener('popstate',e=>pops.push(e.state));history.replaceState({step:0},'', '/app');history.pushState({step:1},'', '/one');history.pushState({step:2},'', '/two');true`,
			);
			let h = await send("Page.getNavigationHistory");
			assert.deepEqual(
				h.entries.slice(-3).map((e) => new URL(e.url).pathname),
				["/app", "/one", "/two"],
			);
			const appId = h.entries.at(-3).id,
				oneId = h.entries.at(-2).id,
				twoId = h.entries.at(-1).id;
			await send("Page.navigateToHistoryEntry", { entryId: oneId });
			assert.deepEqual(
				JSON.parse(
					await read(
						`JSON.stringify({path:location.pathname,state:history.state,same:document.body===originalBody,pops})`,
					),
				),
				{ path: "/one", state: { step: 1 }, same: true, pops: [{ step: 1 }] },
			);
			await send("Page.navigateToHistoryEntry", { entryId: twoId });
			assert.equal(await read("location.pathname"), "/two");
			await send("Page.navigateToHistoryEntry", { entryId: appId });
			await read(`history.pushState({step:3},'', '/branch');true`);
			h = await send("Page.getNavigationHistory");
			assert.deepEqual(
				h.entries.slice(-2).map((e) => new URL(e.url).pathname),
				["/app", "/branch"],
			);
			await send("Page.navigate", { url: `${server.url}outside` });
			h = await send("Page.getNavigationHistory");
			await send("Page.navigateToHistoryEntry", {
				entryId: h.entries.at(-2).id,
			});
			assert.deepEqual(
				JSON.parse(
					await read(
						"JSON.stringify({path:location.pathname,state:history.state})",
					),
				),
				{ path: "/branch", state: { step: 3 } },
			);
			await read("history.back();true");
			assert.equal(await read("location.pathname"), "/app");
			// A new client route after returning from another document must discard
			// the complete forward branch, including the departed document.
			await read(`history.pushState({step:4},'', '/new-branch');true`);
			h = await send("Page.getNavigationHistory");
			assert.equal(h.currentIndex, h.entries.length - 1);
			assert(!h.entries.some((e) => new URL(e.url).pathname === "/outside"));
			await send("Page.addScriptToEvaluateOnNewDocument", {
				source: "globalThis.trustedInit='installed'",
			});
			await send("Page.navigate", { url: `${server.url}policy` });
			await send("Page.navigate", { url: `${server.url}away` });
			h = await send("Page.getNavigationHistory");
			await send("Page.navigateToHistoryEntry", {
				entryId: h.entries.at(-2).id,
			});
			assert.equal(await read("typeof blockedScriptRan"), "undefined");
			assert.equal(await read("trustedInit"), "installed");
		} finally {
			try {
				await c?.close();
			} finally {
				await server.stop(true);
			}
		}
	},
	60000,
);

test.skipIf(process.env.AUTOMATIONS_VIEWER_TEST !== "1")(
	"location.replace retains one destination entry after client-side routing",
	async () => {
		const root = resolve(process.env.AUTOMATIONS_REPO ?? "../../automations");
		const { Cdp } = await import(
			pathToFileURL(resolve(root, "packages/browser/src/cdp.ts")).href
		);
		const server = Bun.serve({
			hostname: "127.0.0.1",
			port: 0,
			async fetch(request) {
				const path = new URL(request.url).pathname;
				// Ensure replacement intent survives the asynchronous response path.
				if (path === "/destination") await Bun.sleep(100);
				return new Response(
					`<!doctype html><title>${path}</title><body>${path}</body>`,
					{
						headers: { "content-type": "text/html" },
					},
				);
			},
		});
		let c;
		try {
			c = await Cdp.launch(
				resolve(
					process.env.AGENT_BROWSER_TEST_BINARY ?? "target/debug/agent-browser",
				),
				{ backend: "agent-browser" },
			);
			const { targetId } = await c.send("Target.createTarget", {
				url: "about:blank",
			});
			const { sessionId } = await c.send("Target.attachToTarget", {
				targetId,
				flatten: true,
			});
			const send = (method, params = {}) => c.send(method, params, sessionId);
			const read = async (expression) => {
				const r = await send("Runtime.evaluate", {
					expression,
					returnByValue: true,
				});
				assert(!r.exceptionDetails, JSON.stringify(r));
				return r.result.value;
			};
			const waitTitle = async (title) => {
				const deadline = performance.now() + 5000;
				let actual;
				do {
					actual = await read("document.title").catch(String);
					if (actual === title) return;
					await Bun.sleep(20);
				} while (performance.now() < deadline);
				assert.equal(actual, title);
			};
			for (const clientRoute of [false, true]) {
				await send("Page.navigate", { url: `${server.url}original` });
				await waitTitle("/original");
				await send("Page.navigate", { url: `${server.url}intermediate` });
				await waitTitle("/intermediate");
				// PJAX clients may push a route before falling back to a full load.
				if (clientRoute)
					await read("history.pushState(null, '', '/route');true");
				const before = await send("Page.getNavigationHistory");
				await read(`location.replace('${server.url}destination');true`);
				await waitTitle("/destination");
				const after = await send("Page.getNavigationHistory");
				assert.equal(after.entries.length, before.entries.length);
				assert.equal(after.currentIndex, before.currentIndex);
				assert.equal(
					new URL(after.entries[after.currentIndex].url).pathname,
					"/destination",
				);
				await send("Page.navigateToHistoryEntry", {
					entryId: after.entries[after.currentIndex - 1].id,
				});
				await waitTitle(clientRoute ? "/intermediate" : "/original");
				assert.equal(
					await read("location.pathname"),
					clientRoute ? "/intermediate" : "/original",
				);
			}
		} finally {
			try {
				await c?.close();
			} finally {
				await server.stop(true);
			}
		}
	},
	30000,
);
