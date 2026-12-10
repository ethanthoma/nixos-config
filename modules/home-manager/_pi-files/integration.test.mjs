import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

const root = process.env.PI_PACKAGE;
assert.ok(root, "PI_PACKAGE must point at the pinned Pi package");
const {
	createAgentSession,
	createCodemodeExtension,
	DefaultResourceLoader,
	SessionManager,
	SettingsManager,
} = await import(
	`${root}/lib/pi/node_modules/@earendil-works/pi-coding-agent/dist/index.js`
);

await test("Pi loads overrides and codemode receives raw structured file data", async () => {
	const cwd = await mkdtemp(join(tmpdir(), "pi-files-test-"));
	let session;
	try {
		const settingsManager = SettingsManager.inMemory({
			defaultTools: ["read", "edit", "codemode"],
		});
		const resourceLoader = new DefaultResourceLoader({
			cwd,
			agentDir: join(cwd, "agent"),
			settingsManager,
			additionalExtensionPaths: [
				process.env.PI_FILES_EXTENSION ??
					new URL("index.ts", import.meta.url).pathname,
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
		const tools = new Map(
			session.agent.state.tools.map((tool) => [tool.name, tool]),
		);
		assert.ok(tools.has("codemode"));
		let call_count = 0;
		const call = (name, args) => {
			const tool = tools.get(name);
			assert.ok(tool, `Missing ${name}`);
			const id = `test-${name}-${call_count++}`;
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
			return tool.execute(id, args, new AbortController().signal);
		};
		const source = '{\r\n  "value": "λ"\r\n}';
		await writeFile(join(cwd, "input.json"), source);
		const read = await call("read", { path: "input.json", mode: "complete" });
		assert.equal(read.structuredContent.content, source);
		assert.equal(read.structuredContent.complete, true);
		assert.ok(read.content[0].text.includes("revision:"));
		const script = await call("codemode", {
			code: 'const r = await tools.read({path:"input.json",mode:"complete"}); if(r.kind!=="read" || !r.complete) throw Error("not complete"); text(JSON.parse(r.content));',
		});
		assert.ok(!script.isError, JSON.stringify(script));
		assert.ok(
			script.content.some(
				(item) => item.type === "text" && item.text.includes('"value":"λ"'),
			),
		);

		const change = {
			operation: "edit",
			path: "input.json",
			revision: read.structuredContent.revision,
			changes: [
				{
					operation: "replace",
					start_line: 2,
					end_line: 2,
					content: '  "value": "new"\r\n',
				},
			],
		};
		const edited = await call("edit", change);
		assert.equal(edited.structuredContent.kind, "edited");
		assert.equal(
			await readFile(join(cwd, "input.json"), "utf8"),
			'{\r\n  "value": "new"\r\n}',
		);
		const stale = await call("edit", change);
		assert.equal(stale.isError, true);
		assert.equal(stale.structuredContent.error, "stale_revision");
		const fresh = await call("read", { path: "input.json" });
		const competing = await Promise.all(
			["first", "second"].map((value) =>
				call("edit", {
					...change,
					revision: fresh.structuredContent.revision,
					changes: [
						{
							operation: "replace",
							start_line: 2,
							end_line: 2,
							content: `  "value": "${value}"\r\n`,
						},
					],
				}),
			),
		);
		assert.equal(
			competing.filter((result) => result.structuredContent.kind === "edited")
				.length,
			1,
		);
		assert.equal(
			competing.filter(
				(result) => result.structuredContent.error === "stale_revision",
			).length,
			1,
		);
		const typed_error = await call("codemode", {
			code: 'const r = await tools.read({path:"input.json",mode:"complete",max_bytes:1}); text(r);',
		});
		assert.ok(!typed_error.isError, JSON.stringify(typed_error));
		assert.ok(
			typed_error.content.some(
				(item) => item.type === "text" && item.text.includes("read_too_large"),
			),
		);

		await writeFile(join(cwd, "large.txt"), "line\n".repeat(20_000));
		const window = await call("read", { path: "large.txt", limit: 1000 });
		assert.equal(window.structuredContent.complete, false);
		assert.equal(window.structuredContent.next_line, 1001);
		assert.equal(window.structuredContent.content, "line\n".repeat(1000));
		assert.ok(Buffer.byteLength(window.content[0].text) < 50 * 1024);

		await writeFile(
			join(cwd, "pixel.png"),
			Buffer.from(
				"iVBORw0KGgoAAAANSUhEUgAAAAIAAAACAQMAAABIeJ9nAAAAA1BMVEX/AAAZ4gk3AAAADElEQVQI12NgYGAAAAAEAAEnNCcKAAAAAElFTkSuQmCC",
				"base64",
			),
		);
		const image = await call("read", { path: "pixel.png" });
		assert.equal(image.structuredContent.type, "image");
		assert.ok(image.content.some((item) => item.type === "image"));
	} finally {
		session?.dispose();
		await rm(cwd, { recursive: true, force: true });
	}
});
