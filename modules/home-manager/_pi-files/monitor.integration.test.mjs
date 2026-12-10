import assert from "node:assert/strict";
import { access, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";

const root = process.env.PI_PACKAGE;
assert.ok(root);
const {
	createAgentSession,
	createCodemodeExtension,
	DefaultResourceLoader,
	SessionManager,
	SettingsManager,
} = await import(
	`${root}/lib/pi/node_modules/@earendil-works/pi-coding-agent/dist/index.js`
);

await test("monitor hands off once, wakes with bounded evidence, and owns process/log lifetimes", {
	timeout: 20000,
}, async () => {
	const cwd = await mkdtemp(join(tmpdir(), "pi-monitor-sdk-"));
	let session;
	const notices = [];
	const waiting = new Map();
	try {
		const settingsManager = SettingsManager.inMemory({
			defaultTools: ["codemode"],
		});
		const resourceLoader = new DefaultResourceLoader({
			cwd,
			agentDir: join(cwd, "agent"),
			settingsManager,
			additionalExtensionPaths: [
				process.env.PI_MONITOR_EXTENSION ??
					new URL("monitor.ts", import.meta.url).pathname,
			],
			extensionFactories: [createCodemodeExtension({ mode: "on" })],
			noSkills: true,
			noPromptTemplates: true,
			noThemes: true,
		});
		await resourceLoader.reload();
		assert.deepEqual(resourceLoader.getExtensions().errors, []);
		({ session } = await createAgentSession({
			cwd,
			agentDir: join(cwd, "agent"),
			settingsManager,
			resourceLoader,
			sessionManager: SessionManager.inMemory(),
		}));
		await session.bindExtensions({});
		// Capture the real extension's delivery request without making a model call.
		resourceLoader.getExtensions().runtime.sendMessage = (message, options) => {
			assert.equal(message.customType, "monitor-completion");
			assert.deepEqual(options, { deliverAs: "followUp", triggerTurn: true });
			assert.ok(Buffer.byteLength(message.content) <= 24 * 1024);
			const events = JSON.parse(message.content).events;
			notices.push(...events);
			for (const event of events) {
				const waiter = waiting.get(event.id);
				if (waiter) {
					clearTimeout(waiter.timer);
					waiting.delete(event.id);
					waiter.resolve(event);
				}
			}
		};
		const await_notice = (id) => {
			const existing = notices.find((event) => event.id === id);
			if (existing) return Promise.resolve(existing);
			return new Promise((resolve, reject) => {
				const timer = setTimeout(() => {
					waiting.delete(id);
					reject(Error(`Missing wakeup for ${id}`));
				}, 5000);
				waiting.set(id, { resolve, timer });
			});
		};
		const tools = new Map(
			session.agent.state.tools.map((tool) => [tool.name, tool]),
		);
		assert.equal(tools.get("monitor").parameters.type, "object");
		let count = 0;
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
			return tool.execute(id, args, new AbortController().signal);
		};
		const monitor = async (args) =>
			(await call("monitor", args)).structuredContent;
		const fast = await monitor({
			operation: "run",
			command: "printf 'α\\r\\n'; exit 7",
		});
		assert.equal(fast.state, "exited");
		assert.equal(fast.exit_code, 7);
		assert.equal(fast.preview, "α\r\n");
		assert.equal(fast.log_complete, true);
		const isolated = await monitor({
			operation: "run",
			command:
				'read -r pid comm state ppid pgrp sid rest < /proc/self/stat; printf "%s %s" "$ppid" "$sid"',
		});
		const [supervisor_pid, session_id] = isolated.preview.split(" ");
		assert.equal(
			supervisor_pid,
			session_id,
			"Supervisor must be isolated from Pi terminal signals",
		);
		const slow = await monitor({
			operation: "run",
			command: "printf x >> once; printf first; sleep 0.2; printf '\\nlast\\n'",
			yield_ms: 0,
		});
		assert.equal(slow.state, "running");
		const event = await await_notice(slow.id);
		assert.equal(event.state, "exited");
		assert.equal(event.exit_code, 0);
		assert.ok(event.preview.includes("last"));
		assert.equal(await readFile(join(cwd, "once"), "utf8"), "x");
		const finished = await monitor({ operation: "status", id: slow.id });
		assert.equal(finished.state, "exited");
		let offset = 0;
		let output = "";
		for (let page = 0; page < 10; page++) {
			const window = await monitor({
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
		const binary = await monitor({
			operation: "run",
			command: "printf '\\377\\000z'",
		});
		assert.equal(binary.preview_lossy, true);
		const window = await monitor({ operation: "read", id: binary.id });
		assert.equal(window.lossy, true);
		assert.equal(window.next_offset, 3);
		const script = await call("codemode", {
			code: 'const r = await tools.monitor({operation:"run",command:"printf codemode"}); if(r.state!=="exited" || r.preview!=="codemode") throw Error("wrong structured monitor result"); text(r.state);',
		});
		assert.ok(!script.isError, JSON.stringify(script));
		const cancelled = await monitor({
			operation: "run",
			command: "trap '' TERM; sleep 30 & wait",
			yield_ms: 0,
		});
		const stopped = await monitor({ operation: "cancel", id: cancelled.id });
		assert.equal(stopped.state, "cancelled");
		assert.equal((await await_notice(cancelled.id)).state, "cancelled");
		const unknown = await monitor({ operation: "status", id: "not-owned" });
		assert.equal(unknown.error, "unknown_monitor");
		const forgotten = await monitor({ operation: "forget", id: fast.id });
		assert.equal(forgotten.kind, "forgotten");
		await assert.rejects(access(fast.log_path), { code: "ENOENT" });
		assert.equal(notices.filter((notice) => notice.id === slow.id).length, 1);
		assert.equal(
			notices.filter((notice) => notice.id === cancelled.id).length,
			1,
		);
		assert.equal(notices.filter((notice) => notice.id === fast.id).length, 0);
		assert.equal(
			(await monitor({ operation: "run" })).error,
			"invalid_request",
		);
		assert.equal(
			(
				await monitor({
					operation: "run",
					command: "printf should-not-run",
					timeout: 1,
				})
			).error,
			"invalid_request",
		);
		const shutdown_jobs = await Promise.all(
			Array.from({ length: 8 }, () =>
				monitor({ operation: "run", command: "sleep 30", yield_ms: 0 }),
			),
		);
		assert.ok(shutdown_jobs.every((job) => job.state === "running"));
		assert.equal(
			(
				await monitor({
					operation: "run",
					command: "printf should-not-run",
					yield_ms: 0,
				})
			).error,
			"monitor_limit",
		);
		assert.equal(
			(await monitor({ operation: "forget", id: shutdown_jobs[0].id })).error,
			"monitor_running",
		);
		const initial_log = await monitor({
			operation: "read",
			id: shutdown_jobs[0].id,
		});
		assert.equal(initial_log.content, "");
		assert.equal(initial_log.running, true);
		const before_shutdown = notices.length;
		await session.extensionRunner.emit({
			type: "session_shutdown",
			reason: "reload",
		});
		await assert.rejects(access(dirname(shutdown_jobs[0].log_path)), {
			code: "ENOENT",
		});
		await new Promise((resolve) => setTimeout(resolve, 150));
		assert.equal(notices.length, before_shutdown);
	} finally {
		for (const waiter of waiting.values()) clearTimeout(waiter.timer);
		if (session) {
			await session.extensionRunner.emit({
				type: "session_shutdown",
				reason: "quit",
			});
			session.dispose();
		}
		await rm(cwd, { recursive: true, force: true });
	}
});
