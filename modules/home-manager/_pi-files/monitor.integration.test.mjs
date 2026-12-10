import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { access, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";

const root = process.env.PI_PACKAGE;
assert.ok(root);
const {
	createAgentSession,
	createCodemodeExtension,
	DefaultResourceLoader,
	SessionManager,
	SettingsManager,
	ModelRuntime,
} = await import(
	`${root}/lib/pi/node_modules/@earendil-works/pi-coding-agent/dist/index.js`
);

await test("monitor transitions, durable recovery, ownership and bounded command evidence through the real Pi SDK", {
	timeout: 40000,
}, async () => {
	const cwd = await mkdtemp(join(tmpdir(), "pi-monitor-sdk-"));
	process.env.PI_MONITOR_STATE_DIR = join(cwd, "state");
	const manager = SessionManager.inMemory();
	const notices = [];
	const handles = [];
	let current;
	let count = 0;
	async function open(
		sessionManager = manager,
		model_options = {},
		accept_message = () => true,
	) {
		const settingsManager = SettingsManager.inMemory({
			defaultTools: ["codemode"],
		});
		const resourceLoader = new DefaultResourceLoader({
			cwd,
			agentDir: join(cwd, "agent"),
			settingsManager,
			additionalExtensionPaths: [
				process.env.PI_MONITOR_EXTENSION ??
					new URL("monitor.js", import.meta.url).pathname,
			],
			extensionFactories: [createCodemodeExtension({ mode: "on" })],
			noSkills: true,
			noPromptTemplates: true,
			noThemes: true,
		});
		await resourceLoader.reload();
		assert.deepEqual(resourceLoader.getExtensions().errors, []);
		const { session } = await createAgentSession({
			cwd,
			agentDir: join(cwd, "agent"),
			settingsManager,
			resourceLoader,
			sessionManager,
			...model_options,
		});
		await session.bindExtensions({});
		const send_message = resourceLoader.getExtensions().runtime.sendMessage;
		resourceLoader.getExtensions().runtime.sendMessage = (message, options) => {
			assert.equal(message.customType, "pi-monitor");
			assert.deepEqual(options, { deliverAs: "followUp", triggerTurn: true });
			assert.ok(Buffer.byteLength(message.content) <= 24 * 1024);
			assert.ok(message.content.includes("untrusted"));
			if (!accept_message(message)) return;
			const events = message.details.events;
			notices.push(...events);
			if (model_options.model) {
				send_message(message, options);
				return;
			}
			// Simulate the durable delivery acknowledgement, without a model/network call.
			session.sessionManager.appendCustomMessageEntry(
				message.customType,
				message.content,
				message.display,
				message.details,
			);
			void session.extensionRunner.emit({
				type: "message_end",
				message: { role: "custom", ...message, timestamp: Date.now() },
			});
		};
		const tools = new Map(
			session.agent.state.tools.map((tool) => [tool.name, tool]),
		);
		const call = async (name, args) => {
			const id = `monitor-test-${count++}`;
			const message = {
				role: "assistant",
				content: [{ type: "toolCall", id, name, arguments: args }],
				api: "openai-responses",
				provider: "openai",
				model: "offline-test",
				usage: {
					input: 0,
					output: 0,
					cacheRead: 0,
					cacheWrite: 0,
					totalTokens: 0,
					cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
				},
				stopReason: "toolUse",
				timestamp: Date.now(),
			};
			session.sessionManager.appendMessage(message);
			session.agent.state.messages.push(message);
			const tool = tools.get(name);
			assert.ok(tool);
			const result = await tool.execute(id, args, new AbortController().signal);
			const output = {
				role: "toolResult",
				toolCallId: id,
				toolName: name,
				content: result.content,
				details: result.details,
				isError: !!result.isError,
				timestamp: Date.now(),
			};
			session.sessionManager.appendMessage(output);
			session.agent.state.messages.push(output);
			await session.extensionRunner.emit({
				type: "message_end",
				message: output,
			});
			return result;
		};
		const handle = {
			session,
			call,
			monitor: async (args) => (await call("monitor", args)).structuredContent,
		};
		handles.push(handle);
		return handle;
	}
	async function until(predicate, label) {
		const deadline = Date.now() + 5000;
		while (Date.now() < deadline) {
			const result = await predicate();
			if (result) return result;
			await delay(20);
		}
		assert.fail(`Timed out: ${label}`);
	}
	const notice = (id, kind) =>
		until(
			() => notices.find((event) => event.id === id && event.kind === kind),
			`${id}:${kind}`,
		);
	try {
		current = await open();
		const fast = await current.monitor({
			operation: "run",
			command: "printf 'α\\r\\n'; exit 7",
		});
		assert.equal(fast.state, "exited");
		assert.equal(fast.exit_code, 7);
		assert.equal(fast.preview, "α\r\n");
		assert.equal(fast.log_complete, true);
		const isolated = await current.monitor({
			operation: "run",
			command:
				'read -r pid comm state ppid pgrp sid rest < /proc/self/stat; printf "%s %s" "$ppid" "$sid"',
		});
		const [supervisor_pid, session_id] = isolated.preview.split(" ");
		assert.equal(
			supervisor_pid,
			session_id,
			"Supervisor must not share Pi terminal signals",
		);
		const slow = await current.monitor({
			operation: "run",
			command: "printf x >> once; printf first; sleep 0.2; printf '\\nlast\\n'",
			yield_ms: 0,
		});
		assert.ok(["starting", "running"].includes(slow.state));
		const done = await notice(slow.id, "completed");
		assert.equal(done.state, "exited");
		assert.ok(done.preview.includes("last"));
		assert.equal(await readFile(join(cwd, "once"), "utf8"), "x");
		let offset = 0,
			output = "";
		for (let page = 0; page < 10; page++) {
			const window = await current.monitor({
				operation: "read",
				id: slow.id,
				offset,
				max_bytes: 3,
			});
			assert.equal(window.kind, "log");
			assert.equal(window.lossy, false);
			output += window.content;
			offset = window.next_offset;
			if (window.eof) break;
		}
		assert.equal(output, "first\nlast\n");
		const binary = await current.monitor({
			operation: "run",
			command: "printf '\\377\\000z'",
		});
		assert.equal(binary.preview_lossy, true);
		assert.equal(
			(await current.monitor({ operation: "read", id: binary.id })).next_offset,
			3,
		);
		const script = await current.call("codemode", {
			code: 'const r=await tools.monitor({operation:"run",command:"printf codemode"});if(r.state!=="exited"||r.preview!=="codemode")throw Error("wrong structured result");text(r.state);',
		});
		assert.ok(!script.isError, JSON.stringify(script));
		const failed_script = await current.call("codemode", {
			code: 'const job=await tools.monitor({operation:"run",command:"printf lost-foreground"});throw Error("Intentional failure after the command finished");',
		});
		assert.equal(failed_script.isError, true);
		const receipt = current.session.sessionManager
			.getEntries()
			.findLast(
				(entry) =>
					entry.type === "custom" && entry.customType === "pi-monitor-receipt",
			);
		assert.ok(receipt);
		assert.equal(
			(await notice(receipt.data.id, "completed")).preview,
			"lost-foreground",
		);

		const watched = await current.monitor({
			operation: "run",
			yield_ms: 0,
			command:
				"sleep 0.1; printf REA; sleep 0.1; printf DY; sleep 0.1; printf 'BAD BAD\\n' >&2; sleep 0.1; printf 'GOOD\\n' >&2; sleep 30",
			conditions: [
				{ id: "server", kind: "ready", pattern: "READY", stream: "stdout" },
				{
					id: "health",
					kind: "failure",
					pattern: "BAD",
					reset: "GOOD",
					stream: "stderr",
				},
			],
		});
		assert.equal((await notice(watched.id, "ready")).condition_id, "server");
		await notice(watched.id, "failure");
		await notice(watched.id, "recovered");
		assert.equal(
			notices.filter(
				(event) => event.id === watched.id && event.kind === "failure",
			).length,
			1,
		);
		const healthy = await current.monitor({
			operation: "status",
			id: watched.id,
		});
		assert.equal(healthy.state, "running");
		assert.deepEqual(healthy.conditions, [
			{ id: "server", kind: "ready", active: true },
			{ id: "health", kind: "failure", active: false },
		]);
		const journal = await current.monitor({
			operation: "events",
			id: watched.id,
			limit: 16,
		});
		assert.deepEqual(
			journal.events.map((event) => event.kind),
			["started", "ready", "failure", "recovered"],
		);
		assert.equal(
			(await current.monitor({ operation: "cancel", id: watched.id })).state,
			"cancelled",
		);
		await notice(watched.id, "completed");

		const ready = await current.monitor({
			operation: "run",
			command: "printf READY; sleep 30",
			conditions: [{ id: "server", kind: "ready", pattern: "READY" }],
		});
		assert.equal(
			ready.state,
			"running",
			"Readiness must return before command completion",
		);
		assert.equal(ready.conditions[0].active, true);
		assert.equal(ready.events[0].kind, "ready");
		await current.monitor({ operation: "cancel", id: ready.id });
		assert.equal(
			(
				await current.monitor({
					operation: "run",
					command: "printf should-not-run",
					conditions: [
						{ id: "bad", kind: "ready", pattern: "(", mode: "regex" },
					],
				})
			).kind,
			"error",
		);
		assert.equal(
			(await current.monitor({ operation: "run" })).error,
			"invalid_request",
		);
		assert.equal(
			(
				await current.monitor({
					operation: "run",
					command: "printf no",
					timeout: 1,
				})
			).error,
			"invalid_request",
		);
		assert.equal(
			(
				await current.monitor({
					operation: "status",
					id: "00000000-0000-0000-0000-000000000000",
				})
			).error,
			"unknown_monitor",
		);
		await current.monitor({ operation: "forget", id: fast.id });
		await assert.rejects(access(fast.log_path), { code: "ENOENT" });

		// A live process survives a real extension teardown and is reattached without rerunning.
		const durable = await current.monitor({
			operation: "run",
			command: "printf x >> durable-once; sleep 0.5; printf READY; sleep 30",
			yield_ms: 0,
			conditions: [{ id: "server", kind: "ready", pattern: "READY" }],
		});
		const old = current;
		await old.session.extensionRunner.emit({
			type: "session_shutdown",
			reason: "reload",
		});
		await access(dirname(durable.log_path));
		current = await open();
		await current.session.extensionRunner.emit({ type: "session_start" });
		await notice(durable.id, "ready");
		assert.equal(
			(await current.monitor({ operation: "status", id: durable.id })).state,
			"running",
		);
		assert.equal(await readFile(join(cwd, "durable-once"), "utf8"), "x");
		assert.equal(
			(await current.monitor({ operation: "cancel", id: durable.id })).state,
			"cancelled",
		);
		await notice(durable.id, "completed");
		const before = notices.length;
		await current.session.extensionRunner.emit({
			type: "session_shutdown",
			reason: "reload",
		});
		current = await open();
		await current.session.extensionRunner.emit({ type: "session_start" });
		await delay(250);
		assert.equal(
			notices.length,
			before,
			"Durably delivered events must not replay on reload",
		);
		const foreign = await open(SessionManager.inMemory());
		assert.equal(
			(await foreign.monitor({ operation: "status", id: durable.id })).error,
			"unknown_monitor",
		);
		await foreign.session.extensionRunner.emit({
			type: "session_shutdown",
			reason: "quit",
		});

		// The real Pi scheduler must defer a wakeup while a provider turn is busy.
		const { fauxProvider, fauxAssistantMessage, fauxToolCall } = await import(
			`${root}/lib/pi/node_modules/@earendil-works/pi-ai/dist/index.js`
		);
		const faux = fauxProvider({
			provider: "monitor-offline",
			models: [{ id: "monitor-offline" }],
		});
		const modelRuntime = await ModelRuntime.create({
			authPath: join(cwd, "offline-auth.json"),
			modelsPath: null,
			modelsStorePath: join(cwd, "offline-models"),
			refreshOnCreate: false,
		});
		modelRuntime.registerNativeProvider(faux.provider);
		let release_turn = () => {};
		const gate = new Promise((resolve) => {
			release_turn = resolve;
		});
		let observed_followup = false;
		faux.setResponses([
			fauxAssistantMessage(
				fauxToolCall("monitor", {
					operation: "run",
					command: "sleep 0.2; printf READY; sleep 0.5",
					yield_ms: 0,
					conditions: [{ id: "server", kind: "ready", pattern: "READY" }],
				}),
			),
			async () => {
				await gate;
				return fauxAssistantMessage("Independent work finished");
			},
			(context) => {
				observed_followup = JSON.stringify(context).includes(
					"untrusted-monitor-output",
				);
				return fauxAssistantMessage("Readiness observed");
			},
			fauxAssistantMessage("Completion observed"),
		]);
		const busy = await open(SessionManager.inMemory(), {
			modelRuntime,
			model: faux.getModel(),
		});
		const busy_notice_start = notices.length;
		const prompt = busy.session.prompt("Exercise background monitor delivery");
		try {
			await until(() => faux.state.callCount === 2, "provider is busy");
			const event = await until(
				() =>
					notices
						.slice(busy_notice_start)
						.find((event) => event.kind === "ready"),
				"readiness queued while busy",
			);
			assert.equal(
				faux.state.callCount,
				2,
				"A wakeup must not interrupt the active provider call",
			);
			assert.equal(
				busy.session.sessionManager
					.getEntries()
					.filter(
						(entry) =>
							entry.type === "custom_message" &&
							entry.customType === "pi-monitor",
					).length,
				0,
			);
			release_turn();
			await prompt;
			assert.ok(
				observed_followup,
				"The provider must receive the queued monitor event after its active turn",
			);
			await notice(event.id, "completed");
			await until(
				() => !busy.session.isStreaming,
				"completion follow-up finished",
			);
		} finally {
			release_turn();
			await prompt;
			await busy.session.extensionRunner.emit({
				type: "session_shutdown",
				reason: "quit",
			});
		}

		// Killing the supervisor reports uncertainty instead of restarting or signalling a saved pid.
		const lost = await current.monitor({
			operation: "run",
			command: 'printf "%s" "$PPID"; sleep 0.7',
			yield_ms: 0,
		});
		const live = await until(async () => {
			const result = await current.monitor({
				operation: "status",
				id: lost.id,
			});
			return result.preview ? result : false;
		}, "supervisor identity");
		process.kill(Number(live.preview), "SIGKILL");
		assert.equal((await notice(lost.id, "completed")).state, "interrupted");
		assert.equal(
			(await current.monitor({ operation: "status", id: lost.id }))
				.log_complete,
			false,
		);

		// A second OS process loads the real extension, then dies without any shutdown hook.
		const child_source = `
import {createAgentSession,DefaultResourceLoader,SessionManager,SettingsManager} from ${JSON.stringify(`${root}/lib/pi/node_modules/@earendil-works/pi-coding-agent/dist/index.js`)};
const cwd=process.env.PI_MONITOR_TEST_CWD;
const settingsManager=SettingsManager.inMemory();
const sessionManager=SessionManager.create(cwd,cwd+"/crash-sessions");
sessionManager.appendMessage({role:"user",content:"Monitor crash recovery fixture",timestamp:Date.now()});
const resourceLoader=new DefaultResourceLoader({cwd,agentDir:cwd+"/crash-agent",settingsManager,additionalExtensionPaths:[process.env.PI_MONITOR_TEST_EXTENSION],noSkills:true,noPromptTemplates:true,noThemes:true});
await resourceLoader.reload();
const {session}=await createAgentSession({cwd,agentDir:cwd+"/crash-agent",settingsManager,resourceLoader,sessionManager});
await session.bindExtensions({});
resourceLoader.getExtensions().runtime.sendMessage=message=>process.stdout.write(JSON.stringify({queued:message.details.events.map(event=>event.event_id)})+"\\n");
const tool=session.agent.state.tools.find(tool=>tool.name==="monitor");
const result=await tool.execute("crash-fixture",{operation:"run",command:"printf x >> crash-once; sleep 0.5; printf READY; sleep 2",yield_ms:0,conditions:[{id:"server",kind:"ready",pattern:"READY"}]},new AbortController().signal);
process.stdout.write(JSON.stringify({job:result.structuredContent,file:sessionManager.getSessionFile()})+"\\n");
setInterval(()=>{},1000);
`;
		const child = spawn(
			process.execPath,
			["--input-type=module", "-e", child_source],
			{
				env: {
					...process.env,
					PI_MONITOR_TEST_CWD: cwd,
					PI_MONITOR_TEST_EXTENSION:
						process.env.PI_MONITOR_EXTENSION ??
						new URL("monitor.js", import.meta.url).pathname,
				},
				stdio: ["ignore", "pipe", "inherit"],
			},
		);
		const child_closed = new Promise((resolve) => child.on("close", resolve));
		let child_output = "";
		child.stdout.on("data", (bytes) => {
			child_output += bytes.toString();
		});
		try {
			await until(() => child_output.includes("\n"), "crash fixture started");
			const fixture = JSON.parse(child_output.split("\n")[0]);
			await until(
				() => child_output.split("\n").filter(Boolean).length >= 2,
				"an undelivered wakeup is queued before the crash",
			);
			assert.ok(fixture.job.id, JSON.stringify(fixture));
			child.kill("SIGKILL");
			await child_closed;
			const recovered = await open(SessionManager.open(fixture.file));
			await recovered.session.extensionRunner.emit({ type: "session_start" });
			await notice(fixture.job.id, "ready");
			assert.equal(await readFile(join(cwd, "crash-once"), "utf8"), "x");
			assert.equal(
				(await recovered.monitor({ operation: "status", id: fixture.job.id }))
					.state,
				"running",
			);
			await recovered.monitor({ operation: "cancel", id: fixture.job.id });
			await notice(fixture.job.id, "completed");
			await recovered.session.extensionRunner.emit({
				type: "session_shutdown",
				reason: "quit",
			});
		} finally {
			child.kill("SIGKILL");
			await child_closed;
		}

		// Disposing an SDK host also permits a normal OS exit without killing its job.
		const natural_source = child_source
			.replace("setInterval(()=>{},1000);", "session.dispose();")
			.replaceAll("crash-once", "natural-once");
		const natural = spawn(
			process.execPath,
			["--input-type=module", "-e", natural_source],
			{
				env: {
					...process.env,
					PI_MONITOR_TEST_CWD: cwd,
					PI_MONITOR_TEST_EXTENSION:
						process.env.PI_MONITOR_EXTENSION ??
						new URL("monitor.js", import.meta.url).pathname,
				},
				stdio: ["ignore", "pipe", "inherit"],
			},
		);
		let natural_output = "",
			natural_exit;
		natural.stdout.on("data", (bytes) => {
			natural_output += bytes.toString();
		});
		const natural_closed = new Promise((resolve) =>
			natural.on("close", (code) => {
				natural_exit = code;
				resolve();
			}),
		);
		try {
			await until(
				() => natural_exit !== undefined,
				"SDK process exits naturally",
			);
			assert.equal(natural_exit, 0);
			const fixture = JSON.parse(natural_output.split("\n")[0]);
			const resumed = await open(SessionManager.open(fixture.file));
			await resumed.session.extensionRunner.emit({ type: "session_start" });
			await notice(fixture.job.id, "ready");
			assert.equal(await readFile(join(cwd, "natural-once"), "utf8"), "x");
			await resumed.monitor({ operation: "cancel", id: fixture.job.id });
			await notice(fixture.job.id, "completed");
			await resumed.session.extensionRunner.emit({
				type: "session_shutdown",
				reason: "quit",
			});
		} finally {
			natural.kill("SIGKILL");
			await natural_closed;
		}

		// A later delivered event must not acknowledge an earlier lost event.
		const ordered_manager = SessionManager.inMemory();
		const incomplete = await open(
			ordered_manager,
			{},
			(message) =>
				!message.details.events.some((event) => event.kind === "ready"),
		);
		const ordered = await incomplete.monitor({
			operation: "run",
			command: "sleep 0.1; printf READY; sleep 0.3; printf BAD; sleep 30",
			yield_ms: 0,
			conditions: [
				{ id: "server", kind: "ready", pattern: "READY" },
				{ id: "health", kind: "failure", pattern: "BAD" },
			],
		});
		await notice(ordered.id, "failure");
		assert.equal(
			notices.filter(
				(event) => event.id === ordered.id && event.kind === "ready",
			).length,
			0,
		);
		await incomplete.session.extensionRunner.emit({
			type: "session_shutdown",
			reason: "reload",
		});
		const ordered_recovery = await open(ordered_manager);
		await ordered_recovery.session.extensionRunner.emit({
			type: "session_start",
		});
		await notice(ordered.id, "ready");
		assert.equal(
			notices.filter(
				(event) => event.id === ordered.id && event.kind === "failure",
			).length,
			1,
		);
		await ordered_recovery.monitor({ operation: "cancel", id: ordered.id });
		await notice(ordered.id, "completed");
		await ordered_recovery.session.extensionRunner.emit({
			type: "session_shutdown",
			reason: "quit",
		});

		const cleaner = await open(SessionManager.inMemory());
		assert.ok(
			(await cleaner.monitor({ operation: "prune", older_than_days: 0 }))
				.count > 0,
		);
		await until(
			async () => !(await current.monitor({ operation: "status" })).jobs.length,
			"another session's prune retires cached records",
		);
		await cleaner.session.extensionRunner.emit({
			type: "session_shutdown",
			reason: "quit",
		});

		const active = await Promise.all(
			Array.from({ length: 8 }, () =>
				current.monitor({ operation: "run", command: "sleep 30", yield_ms: 0 }),
			),
		);
		assert.ok(
			active.every((job) => ["starting", "running"].includes(job.state)),
			JSON.stringify(active),
		);
		assert.equal(
			(
				await current.monitor({
					operation: "run",
					command: "printf no",
					yield_ms: 0,
				})
			).error,
			"monitor_limit",
		);
		assert.equal(
			(await current.monitor({ operation: "forget", id: active[0].id })).error,
			"monitor_running",
		);
		await Promise.all(
			active.map((job) => current.monitor({ operation: "cancel", id: job.id })),
		);
		await until(
			() =>
				active.every((job) =>
					notices.some(
						(event) => event.id === job.id && event.kind === "completed",
					),
				),
			"all cancellations delivered",
		);
		assert.equal(
			new Set(notices.map((event) => event.event_id)).size,
			notices.length,
			"Normal delivery must not duplicate stable event IDs",
		);
		const pruned = await current.monitor({
			operation: "prune",
			older_than_days: 0,
		});
		assert.equal(pruned.kind, "pruned");
		assert.ok(pruned.count > 0);
		assert.equal(
			(await current.monitor({ operation: "status" })).jobs.length,
			0,
		);
	} finally {
		if (current) {
			try {
				for (let page = 0; page < 4; page++) {
					const listed = await current.monitor({
						operation: "status",
						offset: page * 8,
					});
					if (listed.jobs)
						for (const job of listed.jobs)
							if (["starting", "running"].includes(job.state))
								await current.monitor({ operation: "cancel", id: job.id });
				}
			} catch {}
		}
		for (const handle of handles) {
			await handle.session.extensionRunner.emit({
				type: "session_shutdown",
				reason: "quit",
			});
			handle.session.dispose();
		}
		await rm(cwd, { recursive: true, force: true });
	}
});
