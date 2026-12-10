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
					new URL("index.js", import.meta.url).pathname,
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
		assert.ok(tools.has("find"));
		assert.ok(tools.has("search"));
		const find_definition = resourceLoader
			.getExtensions()
			.extensions.map((extension) => extension.tools.get("find")?.definition)
			.find(Boolean);
		assert.ok(find_definition?.renderCall);
		const theme = { fg: (_color, value) => value, bold: (value) => value };
		for (const width of [30, 100]) {
			const rendered = find_definition
				.renderCall({ query: "-special.txt", root: cwd }, theme, {})
				.render(width)
				.join("\n");
			assert.ok(rendered.includes("-special.txt"));
		}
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

		await writeFile(join(cwd, ".gitignore"), "ignored.txt\n");
		await writeFile(join(cwd, "ignored.txt"), "hit λ\n");
		const search_source = "#Thing: {\r\nhit λ\r\nhit λ\r\n";
		await writeFile(join(cwd, "-special.txt"), search_source);
		const found = await call("find", { query: "-special.txt" });
		assert.equal(found.structuredContent.kind, "found");
		assert.equal(
			found.structuredContent.matches[0].path,
			join(cwd, "-special.txt"),
		);
		const globbed = await call("find", { query: "*.txt", mode: "glob" });
		assert.equal(globbed.structuredContent.matches.length, 1);
		const literal = await call("search", {
			query: "#Thing: {",
			include: ["*.txt"],
			context: 1,
		});
		assert.equal(literal.structuredContent.kind, "searched");
		assert.equal(
			literal.structuredContent.matches[0].content,
			"#Thing: {\r\nhit λ\r\n",
		);
		assert.equal(literal.structuredContent.complete, true);
		const searched = await call("codemode", {
			code: 'const f = await tools.find({query:"-special.txt"}); const s = await tools.search({query:"#Thing: {",include:["*.txt"]}); if(f.kind!=="found" || s.kind!=="searched" || s.matches[0].content!=="#Thing: {\\r\\n") throw Error("discovery shape"); text({line:s.matches[0].line,revision:s.matches[0].revision});',
		});
		assert.ok(!searched.isError, JSON.stringify(searched));
		assert.ok(
			searched.content.some(
				(item) => item.type === "text" && item.text.includes('"line":1'),
			),
		);
		const first = await call("search", {
			query: "hit λ",
			include: ["*.txt"],
			limit: 1,
		});
		assert.equal(first.structuredContent.complete, false);
		assert.equal(first.structuredContent.matches[0].line, 2);
		const second = await call("search", {
			query: "hit λ",
			include: ["*.txt"],
			limit: 1,
			cursor: first.structuredContent.next_cursor,
		});
		assert.equal(second.structuredContent.matches[0].line, 3);
		assert.equal(second.structuredContent.complete, true);
		const match = first.structuredContent.matches[0];
		const search_edit = {
			operation: "edit",
			path: match.path,
			revision: match.revision,
			changes: [
				{
					operation: "replace",
					start_line: match.line,
					end_line: match.line,
					content: "changed λ\r\n",
				},
			],
		};
		assert.equal(
			(await call("edit", search_edit)).structuredContent.kind,
			"edited",
		);
		assert.equal(
			await readFile(match.path, "utf8"),
			"#Thing: {\r\nchanged λ\r\nhit λ\r\n",
		);
		const stale_search = await call("search", {
			query: "hit λ",
			include: ["*.txt"],
			cursor: first.structuredContent.next_cursor,
		});
		assert.equal(stale_search.isError, true);
		assert.equal(stale_search.structuredContent.error, "stale_cursor");
		assert.equal(
			(await call("edit", search_edit)).structuredContent.error,
			"stale_revision",
		);
		const empty = await call("search", {
			query: "no-such-content",
			include: ["*.txt"],
		});
		assert.equal(empty.isError, false);
		assert.deepEqual(empty.structuredContent.matches, []);
		assert.equal(empty.structuredContent.complete, true);
		const invalid_regex = await call("search", { query: "{", mode: "regex" });
		assert.equal(invalid_regex.structuredContent.error, "invalid_regex");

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
