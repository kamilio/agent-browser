import { test, expect } from "bun:test";
import { resolve } from "node:path";
import {
	createCampaignBrowser,
	exercisePage,
	coverageGate,
} from "./browser-campaign.mjs";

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
				const second = new URL(request.url).pathname === "/second";
				return new Response(
					`<!doctype html><title>${second ? "Second page" : "Campaign fixture"}</title><style>body{background:#def;margin:20px}article{height:1400px}</style><h1>${second ? "Second page" : "Campaign fixture"}</h1><article><p>${"Meaningful fixture content. ".repeat(20)}</p><input type="search" aria-label="Search fixture"><a href="/second">Read the second page</a></article>`,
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
