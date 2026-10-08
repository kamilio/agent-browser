import { createHash } from "node:crypto";
import { appendFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";

// This ranks a declared candidate pool, not every page on the web. Native
// compatibility must never influence selection or hide difficult pages.
export function complexityScore(document) {
  const terms = [
    [document.nodes, 1], [document.scripts, 3], [document.scriptBytes, 2],
    [document.controls, 3], [document.frames, 4], [document.graphics, 3],
    [document.resources, 1], [document.scrollHeight, 0.5],
  ];
  if (terms.some(([value]) => !Number.isFinite(value) || value < 0))
    throw new Error("Invalid complexity measurements");
  return Math.round(terms.reduce((sum, [value, weight]) => sum + weight * Math.log2(1 + value), 0) * 100) / 100;
}

export function isChallengePage({ title = "", text = "", excerpt = "" }) {
  const heading = title.trim();
  if (/\b(just a moment|access denied|attention required|security verification|robot or human|are you (?:a )?robot|verify (?:you are|you're) human|pardon our interruption|403 forbidden|404 not found)\b/i.test(heading)) return true;
  const introduction = (text || excerpt).slice(0, 1500);
  return /please enable (?:js|javascript) and disable (?:any |your )?ad blocker|enable javascript and cookies to continue|we(?:'ve| have) detected unusual activity/i.test(introduction);
}

export function documentStatus(document) {
  if (document.httpStatus >= 400) return "http-error";
  if (isChallengePage(document)) return "challenge-or-error";
  if (document.textLength < 100 && document.controls < 3) return "empty-or-thin";
  if (!/^https?:\/\//.test(document.url)) return "non-web-document";
  return "profiled";
}

export function selectCorpus(records, count) {
  const eligible = new Map();
  for (const record of records) {
    if (record.status !== "profiled" || documentStatus(record.document) !== "profiled") continue;
    const key = new URL(record.document.url);
    key.hash = "";
    const previous = eligible.get(key.href);
    if (!previous || record.score > previous.score) eligible.set(key.href, record);
  }
  const selected = [...eligible.values()].sort((a, b) => b.score - a.score || a.rank - b.rank);
  if (selected.length < count) throw new Error(`Only ${selected.length} eligible distinct pages; ${count} required`);
  return selected.slice(0, count);
}

const measureDocument = `(() => {
  const body=document.body, root=document.documentElement;
  const text=body?.innerText||'';
  const links=[];
  for(const anchor of document.querySelectorAll('main a[href],article a[href],a[href]')) {
    if(links.length>=4)break;
    const label=(anchor.innerText||'').trim().replace(/\\s+/g,' ');
    let target;try{target=new URL(anchor.href,location.href)}catch{continue}
    if(target.origin!==location.origin||target.href===location.href||target.hash||label.length<8||label.length>100)continue;
    if(/logout|sign.?out|delete|remove|unsubscribe|purchase|checkout|add.?to|download|log.?in|sign.?in|register/i.test(label+' '+target.pathname+target.search))continue;
    if(/\\.(zip|pdf|exe|dmg|tar|gz|mp4|mp3)$/i.test(target.pathname))continue;
    if(!links.some(link=>link.url===target.href))links.push({url:target.href,label});
  }
  const entries=performance.getEntriesByType('resource');
  return {
    url:location.href,title:document.title.slice(0,200),textLength:text.length,
    excerpt:text.slice(0,200),nodes:document.querySelectorAll('*').length,
    scripts:document.scripts.length,
    scriptBytes:entries.filter(e=>e.initiatorType==='script').reduce((s,e)=>s+(e.encodedBodySize||0),0),
    controls:document.querySelectorAll('input:not([type=hidden]),button,select,textarea,[role=button]').length,
    frames:document.querySelectorAll('iframe').length,
    graphics:document.querySelectorAll('svg,canvas,video').length,
    resources:entries.length,scrollHeight:root?.scrollHeight||0,
    search:!!document.querySelector('input[type=search],input[name=q]'),links
  };
})()`;

async function profileCandidate(Cdp, candidate, settleMs) {
  const started = performance.now();
  let connection;
  try {
    connection = await Cdp.launch(undefined, { backend: "chromium" });
    const version = await connection.send("Browser.getVersion");
    if (/quickjs|agent-browser/i.test(JSON.stringify(version))) throw new Error("Reference backend is not Chromium");
    const { targetId } = await connection.send("Target.createTarget", { url: "about:blank" });
    const { sessionId } = await connection.send("Target.attachToTarget", { targetId, flatten: true });
    const send = (method, params = {}) => connection.send(method, params, sessionId, { timeoutMs: 20000 });
    const responses = new Map();
    connection.on("Network.responseReceived", (params, sid) => {
      if (sid === sessionId && params.type === "Document") responses.set(params.frameId, params.response.status);
    });
    await send("Page.enable");
    await send("Network.enable");
    await send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 800, deviceScaleFactor: 1, mobile: false });
    const navigation = await send("Page.navigate", { url: candidate.url });
    if (navigation.errorText) throw new Error(navigation.errorText);
    await new Promise(resolve => setTimeout(resolve, settleMs));
    const response = await send("Runtime.evaluate", { expression: measureDocument, returnByValue: true });
    if (response.exceptionDetails) throw new Error(response.exceptionDetails.text || "Reference evaluation failed");
    const document = response.result?.value;
    if (!document || typeof document.title !== "string") throw new Error("Missing reference measurements");
    document.httpStatus = responses.get(navigation.frameId) ?? null;
    return { ...candidate, status: documentStatus(document), score: complexityScore(document), document,
      reference: version.product, elapsedMs: Math.round(performance.now() - started) };
  } catch (error) {
    return { ...candidate, status: "reference-error", error: String(error.message).slice(0,1000), elapsedMs: Math.round(performance.now() - started) };
  } finally {
    // A close failure is fatal: do not accumulate unowned browser processes.
    await connection?.close();
  }
}

function argumentsFor(args) {
  const values = {};
  for (let index = 0; index < args.length; index += 2) {
    if (!args[index].startsWith("--") || args[index+1] === undefined) throw new Error("Arguments require --name value pairs");
    values[args[index].slice(2)] = args[index+1];
  }
  return values;
}

export async function main(args) {
  const options = argumentsFor(args);
  if (options.mode === "select") {
    const records = (await readFile(options.input, "utf8")).trim().split("\n").map(line => JSON.parse(line));
    const profile = JSON.parse(await readFile(options.input + ".status.json", "utf8"));
    if (profile.state !== "completed" || records.length !== profile.limit)
      throw new Error("Candidate profiling must finish before corpus selection");
    const count = Number(options.count ?? 1000);
    if (!Number.isInteger(count) || count < 1) throw new Error("Invalid corpus size");
    const corpus = selectCorpus(records, count);
    await writeFile(options.output, JSON.stringify({ schema: 1, selectedAt: new Date().toISOString(),
      selection: "Weighted log complexity of reference-browser DOM, scripts, controls, frames, graphics and resources",
      candidateSource: profile.source, candidateInputSha256: profile.inputSha256,
      profilerSha256: profile.profilerSha256, settleMs: profile.settleMs,
      selectorSha256: createHash("sha256").update(await readFile(import.meta.path)).digest("hex"),
      candidateResultsSha256: createHash("sha256").update(await readFile(options.input)).digest("hex"),
      candidateCount: records.length, pages: corpus }, null, 2) + "\n", { flag: "wx" });
    console.log(JSON.stringify({ selected: corpus.length, output: options.output }));
    return;
  }
  if (options.mode !== "profile" || options["allow-network"] !== "yes")
    throw new Error("Use --mode profile --allow-network yes, or --mode select");
  const workers = Number(options.workers ?? 2), limit = Number(options.limit ?? 5000), settleMs = Number(options["settle-ms"] ?? 5000);
  if (!Number.isInteger(workers) || workers < 1 || workers > 4 || !Number.isInteger(limit) || limit < 1 ||
      !Number.isInteger(settleMs) || settleMs < 1000 || settleMs > 30000) throw new Error("Invalid profiling bounds");
  const inputBytes = await readFile(options.input);
  const source = JSON.parse(inputBytes);
  const candidates = source.candidates.slice(0, limit);
  if (!candidates.length || candidates.some(candidate => !/^https:\/\/[a-z0-9_.-]+\/$/i.test(candidate.url)))
    throw new Error("Candidate manifest must contain public HTTPS host roots");
  await mkdir(dirname(resolve(options.output)), { recursive: true });
  const output = resolve(options.output);
  // Refuse overwriting or silently resuming an earlier run.
  await writeFile(output, "", { flag: "wx" });
  const statusPath = output + ".status.json";
  const run = { schema: 1, id: crypto.randomUUID(), pid: process.pid, startedAt: new Date().toISOString(),
    inputSha256: createHash("sha256").update(inputBytes).digest("hex"), source: source.source,
    profilerSha256: createHash("sha256").update(await readFile(import.meta.path)).digest("hex"),
    limit: candidates.length, workers, settleMs, completed: 0, eligible: 0, errors: 0, state: "running" };
  await writeFile(statusPath, JSON.stringify(run) + "\n");
  process.env.TMPDIR ??= "/tmp";
  const automations = resolve(options.automations ?? resolve(import.meta.dir, "../../../automations"));
  const { Cdp } = await import(pathToFileURL(resolve(automations, "packages/browser/src/cdp.ts")).href);
  let cursor = 0, stopped = false, fatal;
  process.once("SIGINT", () => { stopped = true; });
  process.once("SIGTERM", () => { stopped = true; });
  const heartbeat = setInterval(() => console.log(JSON.stringify({ ...run, at: new Date().toISOString() })), 60000);
  let writes = Promise.resolve();
  const worker = async () => {
    while (!stopped && cursor < candidates.length) {
      const candidate = candidates[cursor++];
      const record = await profileCandidate(Cdp, candidate, settleMs);
      writes = writes.then(async () => {
        await appendFile(output, JSON.stringify(record) + "\n");
        run.completed++;
        if (record.status === "profiled") run.eligible++;
        else run.errors++;
        await writeFile(statusPath, JSON.stringify({ ...run, updatedAt: new Date().toISOString() }) + "\n");
      });
      await writes;
    }
  };
  try {
    const results = await Promise.allSettled(Array.from({ length: workers }, () => worker().catch(error => { stopped = true; throw error; })));
    fatal = results.find(result => result.status === "rejected")?.reason;
    await writes;
  } finally {
    clearInterval(heartbeat);
    run.state = fatal ? "failed" : stopped ? "stopped" : "completed";
    run.finishedAt = new Date().toISOString();
    await writeFile(statusPath, JSON.stringify(run) + "\n");
    console.log(JSON.stringify(run));
  }
  if (fatal) throw fatal;
}

if (import.meta.main) await main(process.argv.slice(2));
