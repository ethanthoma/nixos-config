import { spawn } from "node:child_process";
import { homedir } from "node:os";
import { resolve } from "node:path";
import {
	createReadTool,
	type ExtensionAPI,
	withFileMutationQueue,
} from "@earendil-works/pi-coding-agent";
import { Text } from "@earendil-works/pi-tui";
import { type Static, Type } from "typebox";

const binary = process.env.PI_FILES_BIN ?? "@piFiles@/bin/pi-files";
const line = Type.Integer({ minimum: 1 });
const failure_schema = Type.Object({
	kind: Type.Literal("error"),
	error: Type.String(),
	message: Type.String(),
	current_revision: Type.Optional(Type.String()),
});
const text_schema = Type.Object({
	kind: Type.Literal("read"),
	path: Type.String(),
	revision: Type.String(),
	content: Type.String(),
	start_line: line,
	end_line: Type.Union([line, Type.Null()]),
	total_lines: Type.Integer({ minimum: 0 }),
	next_line: Type.Union([line, Type.Null()]),
	complete: Type.Boolean(),
});
const image_schema = Type.Object({
	type: Type.Literal("image"),
	data: Type.String(),
	mimeType: Type.String(),
	note: Type.String(),
});
const edited_schema = Type.Object({
	kind: Type.Literal("edited"),
	path: Type.String(),
	revision: Type.String(),
	diff: Type.String(),
	diff_complete: Type.Boolean(),
	changed: Type.Boolean(),
});
const page_fields = {
	root: Type.String(),
	next_cursor: Type.Union([Type.String(), Type.Null()]),
	complete: Type.Boolean(),
};
const found_schema = Type.Object({
	kind: Type.Literal("found"),
	...page_fields,
	matches: Type.Array(
		Type.Object({
			path: Type.String(),
			match_kind: Type.Union([
				Type.Literal("glob"),
				Type.Literal("exact_path"),
				Type.Literal("exact_filename"),
				Type.Literal("path_component"),
				Type.Literal("fuzzy"),
			]),
			score: Type.Integer({ minimum: 0 }),
		}),
	),
});
const searched_schema = Type.Object({
	kind: Type.Literal("searched"),
	...page_fields,
	skipped: Type.Object({
		binary: Type.Integer({ minimum: 0 }),
		oversized: Type.Integer({ minimum: 0 }),
	}),
	matches: Type.Array(
		Type.Object({
			path: Type.String(),
			revision: Type.String(),
			line: Type.Integer({
				minimum: 1,
				description: "Matching line, excluding context",
			}),
			start_line: line,
			end_line: line,
			content: Type.String({
				description:
					"Exact source from start_line through end_line, including context and original line endings",
			}),
		}),
	),
});
const discovery_parameters = {
	query: Type.String({ minLength: 1, maxLength: 1024 }),
	root: Type.Optional(
		Type.String({ description: "Directory, relative to cwd by default" }),
	),
	include: Type.Optional(
		Type.Array(Type.String({ maxLength: 1024 }), { maxItems: 32 }),
	),
	exclude: Type.Optional(
		Type.Array(Type.String({ maxLength: 1024 }), { maxItems: 32 }),
	),
	hidden: Type.Optional(Type.Boolean()),
	limit: Type.Optional(Type.Integer({ minimum: 1, maximum: 100 })),
	cursor: Type.Optional(Type.String({ maxLength: 256 })),
};
const response_schema = Type.Union([
	text_schema,
	edited_schema,
	found_schema,
	searched_schema,
	failure_schema,
]);
type Response = Static<typeof response_schema>;

function absolute_path(cwd: string, path: string): string {
	const unprefixed = path.startsWith("@") ? path.slice(1) : path;
	return resolve(
		cwd,
		unprefixed.startsWith("~/")
			? resolve(homedir(), unprefixed.slice(2))
			: unprefixed,
	);
}

async function request(
	payload: object,
	cwd: string,
	signal?: AbortSignal,
): Promise<Response> {
	const input = JSON.stringify(payload);
	if (Buffer.byteLength(input) > 32 * 1024 * 1024) {
		throw new Error("pi-files request exceeds 32 MiB");
	}
	return new Promise((accept, reject) => {
		const child = spawn(binary, [], {
			cwd,
			stdio: ["pipe", "pipe", "pipe"],
			signal: AbortSignal.any(
				[signal, AbortSignal.timeout(30_000)].filter(
					(value): value is AbortSignal => value !== undefined,
				),
			),
		});
		const output: Buffer[] = [];
		let output_bytes = 0;
		let diagnostic = "";
		child.on("error", reject);
		child.stdin.on("error", reject);
		child.stdout.on("data", (chunk: Buffer) => {
			output_bytes += chunk.length;
			if (output_bytes > 512 * 1024) {
				child.kill();
				reject(new Error("pi-files response exceeds 512 KiB"));
				return;
			}
			output.push(chunk);
		});
		child.stderr.on("data", (chunk: Buffer) => {
			diagnostic = (diagnostic + chunk.toString()).slice(-8192);
		});
		child.on("close", (code) => {
			if (code !== 0) {
				reject(new Error(`pi-files exited ${code}: ${diagnostic}`));
				return;
			}
			try {
				accept(JSON.parse(Buffer.concat(output).toString()) as Response);
			} catch (error) {
				reject(error);
			}
		});
		child.stdin.end(input);
	});
}

function tool_result(data: Response, numbered = true) {
	let text: string;
	switch (data.kind) {
		case "error":
			text = `${data.error}: ${data.message}`;
			break;
		case "read": {
			const body =
				numbered && data.content.length > 0
					? data.content
							.split(/(?<=\n)/)
							.map((value, index) => `${data.start_line + index} | ${value}`)
							.join("")
					: data.content;
			const range =
				data.end_line === null ? "EOF" : `${data.start_line}-${data.end_line}`;
			text = `${data.path}\nrevision: ${data.revision}\nlines: ${range} of ${data.total_lines}\ncomplete: ${data.complete}, next_line: ${data.next_line}\n\n${body}`;
			break;
		}
		case "edited":
			text = `${data.path}\nrevision: ${data.revision}\n${data.changed ? "Applied" : "Unchanged"}\n${data.diff}${data.diff_complete ? "" : "\nDiff preview truncated. Read the changed ranges to inspect the result."}`;
			break;
		case "found":
			text = `${data.root}\ncomplete: ${data.complete}, next_cursor: ${data.next_cursor}\n${data.matches.map((match) => `${match.path} [${match.match_kind}, score: ${match.score}]`).join("\n")}`;
			break;
		case "searched":
			text = `${data.root}\ncomplete: ${data.complete}, next_cursor: ${data.next_cursor}\nskipped binary: ${data.skipped.binary}, oversized: ${data.skipped.oversized}\n\n${data.matches.map((match) => `${match.path}:${match.line}\nrevision: ${match.revision}\nlines: ${match.start_line}-${match.end_line}\n${match.content}`).join("\n\n")}`;
			break;
	}
	return {
		content: [{ type: "text" as const, text }],
		details: data,
		structuredContent: data,
		isError: data.kind === "error",
	};
}

export default function register(pi: ExtensionAPI): void {
	pi.registerTool({
		name: "find",
		label: "Find",
		description:
			"Find regular workspace files using fuzzy filenames (default, case-insensitive subsequences) or explicit glob mode. Exact paths and filenames outrank fuzzy matches. Honors .gitignore and .ignore, excludes hidden files by default, never follows symlinks or enters .git. root defaults to cwd. include/exclude are root-relative glob lists. Returns paths, not content revisions. Default page: 20, maximum 100, within 32 KiB.",
		promptSnippet: "Discover filenames with structured fuzzy or glob results",
		promptGuidelines: [
			"Use find for filenames and search for file contents instead of shell find/rg pipelines. Narrow root and use include/exclude globs when possible.",
			"Follow next_cursor with the same query, scope, and mode until null. Restart without cursor after stale_cursor. Find returns paths only. Read relevant content before editing.",
		],
		parameters: Type.Object({
			...discovery_parameters,
			mode: Type.Optional(
				Type.Union([Type.Literal("fuzzy"), Type.Literal("glob")]),
			),
		}),
		outputSchema: Type.Union([found_schema, failure_schema]),
		renderCall(args, theme) {
			return new Text(
				`${theme.fg("toolTitle", theme.bold("find"))} ${theme.fg("accent", args.query ?? "")} ${theme.fg("toolOutput", `in ${args.root ?? "."} (${args.mode ?? "fuzzy"})`)}`,
				0,
				0,
			);
		},
		async execute(_id, params, signal, _on_update, context) {
			const { root, include, exclude, hidden, ...options } = params;
			return tool_result(
				await request(
					{
						...options,
						operation: "find",
						scope: {
							root: absolute_path(context.cwd, root ?? "."),
							include,
							exclude,
							hidden,
						},
					},
					context.cwd,
					signal,
				),
			);
		},
	});

	pi.registerTool({
		name: "search",
		label: "Search",
		description:
			"Search NUL-free UTF-8 workspace files, one line at a time. Literal and case-sensitive by default, with explicit regex mode and case_sensitive=false. Same root/include/exclude/hidden rules as find. Returns exact whole-line content, 1-based line ranges, and freshly validated revisions usable by edit. context is 0..5 lines on each side. Empty matches succeed. Follow next_cursor for continuation. Oversized files are counted and make complete=false even when next_cursor=null. Unreadable files fail explicitly. Default page: 20, maximum 100, within 32 KiB.",
		promptSnippet:
			"Search literal text or regex with exact line context and edit revisions",
		promptGuidelines: [
			"Prefer literal search. Regex syntax only applies with mode=regex. No shell quoting or escaping is needed for literal queries, including leading dashes or braces.",
			"Search content contains only source bytes. A match's revision can be used for edits to the returned lines. Read surrounding code when needed and read again after stale_revision.",
			"Follow next_cursor with unchanged query, scope, mode, case sensitivity, and context. A page may be empty but still have a continuation. Check complete and skipped. Restart after stale_cursor.",
		],
		parameters: Type.Object({
			...discovery_parameters,
			mode: Type.Optional(
				Type.Union([Type.Literal("literal"), Type.Literal("regex")]),
			),
			case_sensitive: Type.Optional(Type.Boolean()),
			context: Type.Optional(Type.Integer({ minimum: 0, maximum: 5 })),
		}),
		outputSchema: Type.Union([searched_schema, failure_schema]),
		async execute(_id, params, signal, _on_update, context) {
			const { root, include, exclude, hidden, ...options } = params;
			return tool_result(
				await request(
					{
						...options,
						operation: "search",
						scope: {
							root: absolute_path(context.cwd, root ?? "."),
							include,
							exclude,
							hidden,
						},
					},
					context.cwd,
					signal,
				),
			);
		},
	});

	pi.registerTool({
		name: "read",
		label: "Read",
		description:
			"Read UTF-8 text with a revision and exact, unannotated structured content. Window mode returns whole lines within 32 KiB and at most 1000 lines, with next_line for continuation. Complete mode returns the entire file or a size error, never partial content. Text snapshots are limited to 16 MiB. Images use Pi's built-in reader.",
		promptSnippet: "Read text with revisions, explicit completeness, or images",
		promptGuidelines: [
			"Read relevant content before editing and copy its revision. Search revisions also cover the lines returned in a match. In codemode, read returns an object: use result.content, not the whole result, as file text. Check kind and complete before parsing a whole document.",
			"Use read mode=complete for JSON parsing. A complete read errors rather than truncates. Window reads return next_line without adding annotations to content.",
		],
		parameters: Type.Object({
			path: Type.String(),
			mode: Type.Optional(
				Type.Union([Type.Literal("window"), Type.Literal("complete")]),
			),
			offset: Type.Optional(line),
			limit: Type.Optional(Type.Integer({ minimum: 1, maximum: 1000 })),
			max_bytes: Type.Optional(Type.Integer({ minimum: 1, maximum: 32768 })),
		}),
		outputSchema: Type.Union([text_schema, failure_schema, image_schema]),
		async execute(id, params, signal, on_update, context) {
			const path = absolute_path(context.cwd, params.path);
			if (/\.(png|jpe?g|gif|webp|bmp)$/i.test(path)) {
				const result = await createReadTool(context.cwd).execute(
					id,
					{ path },
					signal,
					on_update,
				);
				const image = result.content.find((block) => block.type === "image");
				if (!image) {
					throw new Error(
						result.content
							.filter((block) => block.type === "text")
							.map((block) => block.text)
							.join("\n") || "Image reader did not return an image",
					);
				}
				return {
					...result,
					details: undefined,
					structuredContent: {
						...image,
						note: result.content
							.filter((block) => block.type === "text")
							.map((block) => block.text)
							.join("\n"),
					},
				};
			}
			return tool_result(
				await request(
					{ ...params, operation: "read", path },
					context.cwd,
					signal,
				),
				params.mode !== "complete",
			);
		},
	});

	pi.registerTool({
		name: "edit",
		label: "Edit",
		description:
			"Edit one UTF-8 file by original 1-based line ranges against the exact revision returned by read or search. Provide replacement content only. Rejects stale revisions and overlapping changes before writing. Preserves untouched bytes and permission bits. Content is literal: include the desired line endings and final newline. Insert at total_lines+1 to append. Create never overwrites an existing file and requires an existing parent directory.",
		promptSnippet:
			"Apply revision-checked line edits or create a new text file",
		promptGuidelines: [
			"Use edit for existing text files instead of write or shell replacements. Read again after stale_revision. All changes address the original revision, not earlier changes in the call.",
			"In edit replacement content, include newlines exactly as desired. Empty replacement content deletes the range. Use create only for missing files.",
		],
		parameters: Type.Object({
			operation: Type.Union([Type.Literal("edit"), Type.Literal("create")]),
			path: Type.String(),
			revision: Type.Optional(Type.String()),
			changes: Type.Optional(
				Type.Array(
					Type.Union([
						Type.Object({
							operation: Type.Literal("replace"),
							start_line: line,
							end_line: line,
							content: Type.String(),
						}),
						Type.Object({
							operation: Type.Literal("insert_before"),
							line,
							content: Type.String({ minLength: 1 }),
						}),
					]),
					{ minItems: 1 },
				),
			),
			content: Type.Optional(Type.String()),
		}),
		outputSchema: Type.Union([edited_schema, failure_schema]),
		async execute(_id, params, signal, _on_update, context) {
			const path = absolute_path(context.cwd, params.path);
			return withFileMutationQueue(path, async () => {
				signal?.throwIfAborted();
				return tool_result(
					await request({ ...params, path }, context.cwd, signal),
				);
			});
		},
	});
}
