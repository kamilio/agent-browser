import { test, expect } from "bun:test";
import { resolve } from "node:path";
import {
	createCampaignBrowser,
	exercisePage,
	coverageGate,
	assertPageContent,
	verifyLinkDestination,
} from "./browser-campaign.mjs";

test.skipIf(process.env.AUTOMATIONS_VIEWER_TEST !== "1")(
	"link validation accepts independently verified redirects and rejects wrong paths",
	async () => {
		const server = Bun.serve({
			hostname: "127.0.0.1",
			port: 0,
			fetch(request) {
				if (new URL(request.url).pathname === "/redirect")
					return Response.redirect(
						`http://localhost:${server.port}/article`,
						302,
					);
				return new Response("Article content");
			},
		});
		try {
			const requested = new URL("/redirect", server.url).href;
			const observed = `http://localhost:${server.port}/article`;
			const evidence = await verifyLinkDestination(requested, observed);
			expect(evidence.redirectUrl).toBe(observed);
			expect(evidence.httpStatus).toBe(200);
			await expect(
				verifyLinkDestination(
					requested,
					`http://localhost:${server.port}/wrong`,
				),
			).rejects.toThrow("Link did not reach");
		} finally {
			await server.stop(true);
		}
	},
);

test("decoded branded bot checks cannot count as application content", () => {
	const snapshot = {
		title: "Bloomberg - Are you a robot?",
		text: "Please verify you are human. ".repeat(20),
	};
	expect(() => assertPageContent(snapshot)).toThrow(
		"Website challenge or error",
	);
	expect(() =>
		assertPageContent({
			title: "reuters.com",
			text: "Please enable JS and disable any ad blocker",
		}),
	).toThrow("Website challenge or error");
	expect(() =>
		assertPageContent({
			title: "Cloudflare developer documentation",
			text: "Useful API documentation. ".repeat(20),
		}),
	).not.toThrow();
});

test("short, incomplete, restarted, and failing runs cannot satisfy the broad coverage gate", () => {
	const complete = {
		elapsedMs: 86400000,
		pages: 1000,
		passedUrls: 1000,
		failures: 0,
		restarts: 0,
	};
	expect(coverageGate(complete)).toBe(true);
	for (const change of [
		{ state: "stopped" },
		{ state: "failed" },
		{ elapsedMs: 86399999 },
		{ pages: 999 },
		{ passedUrls: 999 },
		{ failures: 1 },
		{ restarts: 1 },
	])
		expect(coverageGate({ ...complete, ...change })).toBe(false);
});

test.skipIf(process.env.AUTOMATIONS_VIEWER_TEST !== "1")(
	"campaign exercises the real native viewer and records actual interaction",
	async () => {
		const server = Bun.serve({
			hostname: "127.0.0.1",
			port: 0,
			fetch(request) {
				if (new URL(request.url).pathname === "/challenge")
					return new Response(
						"<!doctype html><title>Bloomberg - Are you a robot?</title><p>" +
							"Please verify you are human. ".repeat(20) +
							"</p>",
						{ headers: { "content-type": "text/html" } },
					);
				const second = new URL(request.url).pathname === "/second";
				const delayedRoute = new URL(request.url).pathname === "/delayed";
				return new Response(
					`<!doctype html><title>${second ? "Second page" : "Campaign fixture"}</title><style>body{background:#def;margin:20px}article{height:1400px}</style><h1>${second ? "Second page" : "Campaign fixture"}</h1><article><p>${"Meaningful fixture content. ".repeat(20)}</p><input type="search" aria-label="Search fixture"><a href="/second">Read the second page</a></article>${delayedRoute ? `<script>document.querySelector('a').onclick = event => { event.preventDefault(); history.pushState(null, '', '/second'); const p = document.querySelector('p'); const content = p.textContent; p.textContent = ''; document.title = 'Loading route'; setTimeout(() => { p.textContent = content; document.title = 'Delayed second page'; document.querySelector('h1').textContent = 'Delayed second page'; }, 1000); }; addEventListener('popstate', () => { document.title = 'Campaign fixture'; document.querySelector('h1').textContent = 'Campaign fixture'; });</script>` : ""}`,
					{ headers: { "content-type": "text/html" } },
				);
			},
		});
		let browser;
		try {
			browser = await createCampaignBrowser(
				resolve(
					process.env.AGENT_BROWSER_TEST_BINARY ??
						"target/release/agent-browser",
				),
				resolve(process.env.AUTOMATIONS_REPO ?? "../../automations"),
			);
			const result = await exercisePage(
				browser,
				{ url: server.url.href },
				{ dwellMs: 0 },
			);
			expect(result.checks).toContain("png-decode");
			expect(result.meanPixelDifference).toBeLessThan(10);
			expect(result.checks).toContain("scroll");
			expect(result.checks).toContain("search-edit");
			expect(result.checks).toContain("link-click");
			expect(result.checks).toContain("history-back");
			expect(result.framesDecoded).toBeGreaterThan(0);
			const delayed = await exercisePage(
				browser,
				{ url: new URL("/delayed", server.url).href },
				{ dwellMs: 0 },
			);
			expect(delayed.linkNavigation.title).toBe("Delayed second page");
			expect(delayed.checks).toContain("history-back");
			let failure;
			try {
				await exercisePage(
					browser,
					{ url: new URL("/challenge", server.url).href },
					{ dwellMs: 0 },
				);
			} catch (error) {
				failure = error;
			}
			expect(failure?.message).toContain("Website challenge or error");
			expect(failure?.observedPage?.title).toBe("Bloomberg - Are you a robot?");
			expect(failure?.completedChecks).toEqual([]);
		} finally {
			try {
				await browser?.close();
			} finally {
				await server.stop(true);
			}
		}
	},
	90000,
);
