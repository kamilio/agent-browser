// Real Automations viewer coverage and endurance. Chromium observes the viewer;
// every tested website runs in the pinned native executable. This establishes
// broad interaction coverage, not exhaustive application-specific acceptance.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { constants } from "node:fs";
import {
	appendFile,
	copyFile,
	mkdir,
	readFile,
	writeFile,
} from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { isChallengePage } from "./corpus-profile.mjs";

const uniqueSelectorSource = `function uniqueSelector(element) {
  let path='';
  while(element&&element.nodeType===1){
    const tag=element.tagName.toLowerCase();let index=1;
    for(let sibling=element.previousElementSibling;sibling;sibling=sibling.previousElementSibling)if(sibling.tagName===element.tagName)index++;
    path=tag+':nth-of-type('+index+')'+(path?' > '+path:'');
    if(document.querySelectorAll(path).length===1)return path;
    element=element.parentElement;
  }
  throw new Error('Cannot locate a unique element');
}`;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export function coverageGate({
	state = "completed",
	elapsedMs,
	pages,
	passedUrls,
	failures,
	restarts,
}) {
	return (
		state === "completed" &&
		elapsedMs >= 86400000 &&
		pages >= 1000 &&
		passedUrls >= pages &&
		failures === 0 &&
		restarts === 0
	);
}

async function evaluate(connection, session, expression) {
	const result = await connection.send(
		"Runtime.evaluate",
		{ expression, returnByValue: true, awaitPromise: true },
		session,
	);
	if (result.exceptionDetails)
		throw new Error(
			`Evaluation failed: ${JSON.stringify(result.exceptionDetails).slice(0, 800)}`,
		);
	if (!result.result || !Object.hasOwn(result.result, "value"))
		throw new Error(
			`Evaluation returned no value: ${JSON.stringify(result).slice(0, 800)}`,
		);
	return result.result.value;
}

export async function createCampaignBrowser(binary, automations) {
	process.env.TMPDIR ??= "/tmp";
	const load = (name) =>
		import(
			pathToFileURL(resolve(automations, "packages/browser/src", name)).href
		);
	const [
		{ Cdp },
		{ ChromiumBackend },
		{ createBrowserWeb },
		{ createFetchServer },
	] = await Promise.all([
		load("cdp.ts"),
		load("chromium.ts"),
		load("web.ts"),
		load("http-server.ts"),
	]);
	let server, observer, native;
	const backend = new ChromiumBackend(binary, {
		backend: "agent-browser",
		decoratePage: (page, context) => {
			native = context.cdp;
			return page;
		},
	});
	const app = createBrowserWeb({
		token: "",
		publicOrigin: "",
		remoteAddress: () => "127.0.0.1",
		backend,
	});
	const close = async () => {
		try {
			await observer?.close();
		} finally {
			// End owned native work first so a timed-out page cannot strand service queues.
			try {
				await native?.close();
			} finally {
				try {
					await app.close().catch(() => {});
				} finally {
					await server?.stop(true);
				}
			}
		}
	};
	try {
		server = await createFetchServer({
			hostname: "127.0.0.1",
			port: 0,
			fetch: (request) => app.fetch(request),
		});
		const remote = await app.service.create({ ephemeral: true });
		// Test-only access to the backend's connection verifies identity and measures
		// its real OS process. Website actions still use the public service commands.
		if (!native && typeof backend.connect === "function" && backend.connect.length === 0) {
			native = await backend.connect();
		}
		assert(native, "Native CDP connection missing");
		const version = await native.send("Browser.getVersion");
		assert.match(version.jsVersion, /QuickJS/);
		assert.match(version.revision, /agent-browser/);
		const { processInfo } = await native.send("SystemInfo.getProcessInfo");
		const pid = processInfo.find((process) => process.type === "browser")?.id;
		assert(
			Number.isSafeInteger(pid) && pid > 0,
			"Native process identity missing",
		);
		observer = await Cdp.launch(undefined, { backend: "chromium" });
		const observerVersion = await observer.send("Browser.getVersion");
		assert(!/QuickJS/.test(observerVersion.jsVersion));
		const { targetId } = await observer.send("Target.createTarget", {
			url: "about:blank",
		});
		const { sessionId } = await observer.send("Target.attachToTarget", {
			targetId,
			flatten: true,
		});
		const send = (method, params = {}) =>
			observer.send(method, params, sessionId);
		const viewer = (expression) => evaluate(observer, sessionId, expression);
		await send("Page.enable");
		await send("Page.addScriptToEvaluateOnNewDocument", {
			source: `
      globalThis.campaignProbe={decoded:0,decodeFailures:0,reconnects:0};
      const originalBitmap=globalThis.createImageBitmap;
      globalThis.createImageBitmap=async(...args)=>{
        const frame=args[0]?.type==='image/jpeg';
        try {const bitmap=await originalBitmap(...args);if(frame)campaignProbe.decoded++;return bitmap;}
        catch(error){if(frame)campaignProbe.decodeFailures++;throw error;}
      };
      addEventListener('DOMContentLoaded',()=>{
        const status=document.getElementById('connection');let previous='';
        new MutationObserver(()=>{const text=status.textContent;if(text!==previous&&text.includes('Reconnecting'))campaignProbe.reconnects++;previous=text;}).observe(status,{childList:true,subtree:true,characterData:true});
      });
    `,
		});
		await send("Page.navigate", {
			url: `${server.url}browser?session=${remote.id}`,
		});
		const command = (value) => app.service.execute(remote.id, value);
		const read = async (expression) => {
			const result = await command({
				command: "playwright",
				action: "eval",
				args: [`() => (${expression})`],
				options: { json: true, raw: true },
				files: [],
			});
			if (!Object.hasOwn(result, "value"))
				throw new Error("Native read returned no value");
			return result.value;
		};
		const ready = async (afterDecoded = 0) => {
			const deadline = performance.now() + 15000;
			let state;
			do {
				state =
					await viewer(`({ready:typeof displayReady!=='undefined'&&displayReady&&!resizing&&!expectedViewport,
          probe:campaignProbe,frame:typeof displayedFrame==='undefined'?null:{width:displayedFrame.width,height:displayedFrame.height,viewport:displayedFrame.viewport},
          message:document.getElementById('connection')?.textContent})`);
				if (state.ready && state.probe.decoded > afterDecoded) return state;
				await sleep(100);
			} while (performance.now() < deadline);
			throw new Error(
				`Viewer did not display live pixels: ${JSON.stringify(state)}`,
			);
		};
		await ready();
		return {
			close,
			command,
			read,
			viewer,
			ready,
			pid,
			version,
			resize: async (width, height, deviceScaleFactor) => {
				await send("Emulation.setDeviceMetricsOverride", {
					width,
					height,
					deviceScaleFactor,
					mobile: false,
				});
				await sleep(500);
				return ready();
			},
		};
	} catch (error) {
		await close();
		throw error;
	}
}

export function assertPageContent(snapshot) {
	assert(
		!isChallengePage(snapshot),
		`Website challenge or error: ${snapshot.title}`,
	);
	assert(snapshot.text?.length >= 100, "Page has insufficient content");
	assert(
		!snapshot.title.startsWith("CDP Target"),
		"Generated placeholder is not a fetched page",
	);
}

export async function verifyLinkDestination(requested, observed) {
	const normalize = (value) => {
		const url = new URL(value);
		url.hash = "";
		return url.href;
	};
	const requestedUrl = normalize(requested),
		observedUrl = normalize(observed);
	const evidence = { requestedUrl, observedUrl };
	if (requestedUrl === observedUrl) return evidence;
	// Verify redirects independently of the native browser. A changed origin or
	// path is valid only when the requested resource actually redirects there.
	const response = await fetch(requestedUrl, {
		signal: AbortSignal.timeout(15000),
	});
	try {
		evidence.redirectUrl = normalize(response.url);
		evidence.httpStatus = response.status;
		assert(response.ok, `Redirect reference returned HTTP ${response.status}`);
		assert.equal(
			observedUrl,
			evidence.redirectUrl,
			"Link did not reach its target or verified redirect",
		);
		return evidence;
	} finally {
		await response.body?.cancel();
	}
}

export async function exercisePage(
	browser,
	page,
	{ dwellMs = 30000, onStage = async () => {} } = {},
) {
	const started = performance.now(),
		checks = [];
	let observedPage, linkNavigation;
	try {
		await onStage("navigation");
		const before = await browser.viewer("({...campaignProbe})");
		await browser.command({ command: "goto", url: page.url });
		await browser.ready(before.decoded);
		await onStage("content");
		const snapshot = await browser.command({ command: "snapshot" });
		observedPage = {
			url: snapshot.url,
			title: snapshot.title,
			textLength: snapshot.text?.length ?? 0,
			excerpt: snapshot.text?.slice(0, 500),
		};
		assertPageContent(snapshot);
		checks.push("navigation", "content", "viewer-decode");
		await onStage("png");
		const png = await browser.command({ command: "screenshot" });
		assert.equal(png.mimeType, "image/png");
		const dimensions = await browser.viewer(`(async()=>{
    const bytes=Uint8Array.from(atob(${JSON.stringify(png.data)}),character=>character.charCodeAt(0));
    const bitmap=await createImageBitmap(new Blob([bytes],{type:'image/png'}));
    const source=document.createElement('canvas'),shown=document.createElement('canvas');
    source.width=shown.width=64;source.height=shown.height=64;
    const first=source.getContext('2d'),second=shown.getContext('2d');
    first.drawImage(bitmap,0,0,64,64);second.drawImage(element('screen'),0,0,64,64);
    const a=first.getImageData(0,0,64,64).data,b=second.getImageData(0,0,64,64).data;
    let error=0;for(let i=0;i<a.length;i++)if(i%4!==3)error+=Math.abs(a[i]-b[i]);
    const result={width:bitmap.width,height:bitmap.height,meanPixelDifference:error/(64*64*3)};
    bitmap.close();return result;
  })()`);
		assert.equal(dimensions.width, png.width);
		assert.equal(dimensions.height, png.height);
		checks.push("png-decode");
		await onStage("scroll");
		const metrics = await browser.read(
			"({y:scrollY,height:innerHeight,total:document.documentElement.scrollHeight})",
		);
		if (metrics.total > metrics.height + 10) {
			await browser.command({ command: "scroll", deltaY: 400 });
			assert(
				(await browser.read("scrollY")) > metrics.y,
				"Wheel input did not scroll the document",
			);
			await browser.ready();
			await browser.command({ command: "scroll", deltaY: -400 });
			checks.push("scroll");
		}
		await onStage("resize");
		await browser.resize(800, 700, 2);
		await browser.resize(1280, 900, 1);
		checks.push("resize-dpr");
		await onStage("search");
		const searchSelector = await browser.read(`(()=>{
    ${uniqueSelectorSource}
    for(const selector of ['input[type="search"]','input[name="q"]']){
      const input=document.querySelector(selector),rect=input?.getBoundingClientRect();
      if(input&&!input.disabled&&!input.readOnly&&rect?.width>0&&rect?.height>0&&getComputedStyle(input).visibility!=='hidden')return uniqueSelector(input);
    }return null;
  })()`);
		if (searchSelector) {
			const original = await browser.read(
				`document.querySelector(${JSON.stringify(searchSelector)}).value`,
			);
			await browser.command({
				command: "fill",
				selector: searchSelector,
				text: "browser coverage",
			});
			assert.equal(
				await browser.read(
					`document.querySelector(${JSON.stringify(searchSelector)}).value`,
				),
				"browser coverage",
			);
			await browser.command({
				command: "fill",
				selector: searchSelector,
				text: original,
			});
			checks.push("search-edit");
		}
		await onStage("link-discovery");
		const link = await browser.read(`(()=>{
    ${uniqueSelectorSource}
    for(const anchor of [...document.querySelectorAll('main a[href],article a[href]'),...document.querySelectorAll('a[href]')]){
      const label=(anchor.innerText||'').trim(),rect=anchor.getBoundingClientRect();
      let url;try{url=new URL(anchor.href,location.href)}catch{continue}
      if(url.origin!==location.origin||url.href===location.href||url.hash||anchor.target==='_blank'||rect.width<=0||rect.height<=0||label.length<8||label.length>100)continue;
      if(/logout|sign.?out|delete|remove|unsubscribe|purchase|checkout|add.?to|download|log.?in|sign.?in|register/i.test(label+' '+url.pathname+url.search))continue;
      if(/\\.(zip|pdf|exe|dmg|tar|gz|mp4|mp3)$/i.test(url.pathname))continue;
      return {url:url.href,selector:uniqueSelector(anchor)};
    }return null;
  })()`);
		if (link) {
			const original = await browser.read("location.href");
			const previousContent = await browser.command({ command: "snapshot" });
			await onStage("link-click", { link });
			await browser.command({ command: "click", selector: link.selector });
			const deadline = performance.now() + 10000;
			let href;
			do {
				href = await browser.read("location.href");
				if (href !== original) break;
				await sleep(200);
			} while (performance.now() < deadline);
			assert.notEqual(href, original, "Link click did not navigate");
			await onStage("link-destination", {
				requested: link.url,
				observed: href,
			});
			linkNavigation = await verifyLinkDestination(link.url, href);
			await browser.ready();
			await onStage("link-content", linkNavigation);
			// A client route can update its URL before its content arrives. Do not
			// count the previous document as linked content or navigate Back early.
			const contentDeadline = performance.now() + 10000;
			let linkedPage;
			do {
				linkedPage = await browser.command({ command: "snapshot" });
				if (
					isChallengePage(linkedPage) ||
					(linkedPage.text?.length >= 100 &&
						(linkedPage.title !== previousContent.title ||
							linkedPage.text !== previousContent.text))
				)
					break;
				await sleep(200);
			} while (performance.now() < contentDeadline);
			observedPage = {
				url: linkedPage.url,
				title: linkedPage.title,
				textLength: linkedPage.text?.length ?? 0,
				excerpt: linkedPage.text?.slice(0, 500),
			};
			assertPageContent(linkedPage);
			assert(
				linkedPage.title !== previousContent.title ||
					linkedPage.text !== previousContent.text,
				"Linked page retained the previous page's content",
			);
			linkNavigation.title = linkedPage.title;
			await onStage("history-back");
			await browser.command({ command: "back" });
			assert.equal(
				await browser.read("location.href"),
				original,
				"Back did not restore the original page",
			);
			checks.push("link-click", "history-back");
		}
		await onStage("stable-viewer");
		const remaining = dwellMs - (performance.now() - started);
		if (remaining > 0) await sleep(remaining);
		const after = await browser.ready();
		assert.equal(
			after.probe.decodeFailures,
			before.decodeFailures,
			"Viewer image decoding failed",
		);
		assert.equal(
			after.probe.reconnects,
			before.reconnects,
			"Viewer reconnected during page exercise",
		);
		checks.push("stable-viewer");
		return {
			title: snapshot.title,
			checks,
			linkNavigation,
			elapsedMs: Math.round(performance.now() - started),
			framesDecoded: after.probe.decoded - before.decoded,
			meanPixelDifference: dimensions.meanPixelDifference,
		};
	} catch (error) {
		error.completedChecks = checks;
		error.observedPage = observedPage;
		throw error;
	}
}

async function rss(pid) {
	const status = await readFile(`/proc/${pid}/status`, "utf8");
	return Number(status.match(/^VmRSS:\s+(\d+)/m)?.[1]) * 1024;
}

export async function main(args) {
	const options = {};
	for (let i = 0; i < args.length; i += 2) {
		if (!args[i].startsWith("--") || args[i + 1] === undefined)
			throw new Error("Use --name value pairs");
		options[args[i].slice(2)] = args[i + 1];
	}
	if (options["allow-network"] !== "yes")
		throw new Error("Live campaign requires --allow-network yes");
	const durationMs = Number(options["duration-seconds"] ?? 86400) * 1000;
	const dwellMs = Number(options["dwell-ms"] ?? 30000),
		maxVisits = Number(options["max-visits"] ?? Infinity);
	if (
		!Number.isFinite(durationMs) ||
		durationMs < 1000 ||
		durationMs > 172800000 ||
		!Number.isFinite(dwellMs) ||
		dwellMs < 0 ||
		dwellMs > 120000 ||
		!(maxVisits > 0)
	)
		throw new Error("Invalid campaign bounds");
	const input = await readFile(options.corpus),
		manifest = JSON.parse(input);
	const pages = manifest.pages.map((page) => ({
		...page,
		url: page.document?.url ?? page.url,
	}));
	if (
		!pages.length ||
		new Set(pages.map((page) => page.url)).size !== pages.length
	)
		throw new Error("Corpus requires distinct pages");
	const output = resolve(options.output);
	await mkdir(output, { recursive: false });
	const binary = resolve(output, "agent-browser");
	await copyFile(
		resolve(
			options.binary ??
				resolve(import.meta.dir, "../target/release/agent-browser"),
		),
		binary,
		constants.COPYFILE_EXCL,
	);
	const started = performance.now(),
		passed = new Set();
	const run = {
		schema: 1,
		id: crypto.randomUUID(),
		pid: process.pid,
		startedAt: new Date().toISOString(),
		state: "running",
		corpusSha256: createHash("sha256").update(input).digest("hex"),
		binarySha256: createHash("sha256")
			.update(await readFile(binary))
			.digest("hex"),
		runnerSha256: createHash("sha256")
			.update(await readFile(import.meta.path))
			.digest("hex"),
		classifierSha256: createHash("sha256")
			.update(await readFile(resolve(import.meta.dir, "corpus-profile.mjs")))
			.digest("hex"),
		pages: pages.length,
		durationMs,
		dwellMs,
		visits: 0,
		failures: 0,
		restarts: 0,
		passedUrls: 0,
		peakNativeRss: 0,
	};
	const status = async () => {
		run.elapsedMs = Math.round(performance.now() - started);
		await writeFile(resolve(output, "status.json"), JSON.stringify(run) + "\n");
	};
	await status();
	let stopped = false,
		browser;
	process.once("SIGINT", () => {
		stopped = true;
	});
	process.once("SIGTERM", () => {
		stopped = true;
	});
	const heartbeat = setInterval(
		() => console.log(JSON.stringify({ ...run, at: new Date().toISOString() })),
		60000,
	);
	try {
		while (
			!stopped &&
			performance.now() - started < durationMs &&
			run.visits < maxVisits
		) {
			const page = pages[run.visits % pages.length],
				visitStarted = performance.now();
			run.currentUrl = page.url;
			await status();
			let result, timer, cleanupError;
			run.stage = "startup";
			run.stageDetails = null;
			try {
				browser ??= await createCampaignBrowser(
					binary,
					resolve(
						options.automations ??
							resolve(import.meta.dir, "../../../automations"),
					),
				);
				run.nativePid = browser.pid;
				result = await Promise.race([
					exercisePage(browser, page, {
						dwellMs,
						onStage: async (stage, details) => {
							run.stage = stage;
							run.stageDetails = details ?? null;
							const memory = await rss(browser.pid).catch(() => null);
							if (Number.isFinite(memory))
								run.peakNativeRss = Math.max(run.peakNativeRss, memory);
							await status();
						},
					}),
					new Promise((_, reject) => {
						timer = setTimeout(
							() => reject(new Error("Page exercise exceeded 120 seconds")),
							120000,
						);
					}),
				]);
				const nativeRss = await rss(browser.pid);
				assert(Number.isFinite(nativeRss), "Missing native memory sample");
				run.peakNativeRss = Math.max(run.peakNativeRss, nativeRss);
				result = { status: "passed", ...result, nativeRss };
				passed.add(page.url);
			} catch (error) {
				run.failures++;
				result = {
					status: "failed",
					stage: run.stage,
					details: run.stageDetails,
					checks: error.completedChecks ?? [],
					observedPage: error.observedPage,
					error: String(error.message).slice(0, 2000),
					elapsedMs: Math.round(performance.now() - visitStarted),
				};
				if (browser) {
					try {
						await browser.close();
						browser = undefined;
						run.restarts++;
					} catch (error) {
						cleanupError = error;
						result.cleanupError = String(error.message).slice(0, 1000);
					}
				}
			} finally {
				clearTimeout(timer);
			}
			await appendFile(
				resolve(output, "results.jsonl"),
				JSON.stringify({ index: run.visits, url: page.url, ...result }) + "\n",
			);
			run.visits++;
			run.passedUrls = passed.size;
			await status();
			if (cleanupError) throw cleanupError;
			// Bound failed-page retry traffic as well as successful-page traffic.
			await sleep(
				Math.max(
					0,
					Math.min(
						dwellMs - (performance.now() - visitStarted),
						durationMs - (performance.now() - started),
					),
				),
			);
		}
		run.state = stopped ? "stopped" : "completed";
	} catch (error) {
		run.state = "failed";
		run.error = String(error.message).slice(0, 2000);
		throw error;
	} finally {
		clearInterval(heartbeat);
		try {
			await browser?.close();
		} catch (error) {
			run.state = "failed";
			run.failures++;
			run.error = `Cleanup failed: ${String(error.message).slice(0, 1000)}`;
			throw error;
		} finally {
			run.finishedAt = new Date().toISOString();
			run.broadCoverageGate = coverageGate({
				...run,
				elapsedMs: performance.now() - started,
			});
			run.applicationSpecificAcceptance = "unverified";
			await status();
			console.log(JSON.stringify(run));
		}
	}
}

if (import.meta.main) await main(process.argv.slice(2));
