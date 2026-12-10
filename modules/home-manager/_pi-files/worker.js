import { spawn } from "node:child_process";
import { Socket } from "node:net";

/**
 * Persistent NDJSON-over-stdio worker client.
 * Eliminates per-call fork/exec while allowing Node to exit naturally.
 */
export class Worker {
	/** @type {string} */
	#binary;
	/** @type {string[]} */
	#args;
	/** @type {number} */
	#max_request_bytes;
	/** @type {import("node:child_process").ChildProcessWithoutNullStreams | null} */
	#child = null;
	/** @type {number} */
	#next_id = 1;
	/** @type {Map<number, { accept: (value: any) => void, reject: (error: Error) => void, timer: ReturnType<typeof setTimeout> }>} */
	#pending = new Map();
	/** @type {string} */
	#buffer = "";
	/** @type {string} */
	#diagnostic = "";

	/** @type {(() => void) | undefined} */
	#on_close;

	/**
	 * @param {string} binary
	 * @param {{ args?: string[], max_request_bytes?: number, on_close?: () => void }} [options]
	 */
	constructor(binary, options = {}) {
		this.#binary = binary;
		this.#args = options.args ?? ["--serve"];
		this.#max_request_bytes = options.max_request_bytes ?? 32 * 1024 * 1024;
		this.#on_close = options.on_close;
	}

	/** @param {boolean} active */
	#set_active(active) {
		const child = this.#child;
		if (!child) return;
		if (active) {
			child.ref();
			for (const stream of [child.stdin, child.stdout, child.stderr]) {
				if (stream instanceof Socket) stream.ref();
			}
		} else {
			child.unref();
			for (const stream of [child.stdin, child.stdout, child.stderr]) {
				if (stream instanceof Socket) stream.unref();
			}
		}
	}

	/** @returns {import("node:child_process").ChildProcessWithoutNullStreams} */
	#ensure() {
		if (this.#child && !this.#child.killed && this.#child.exitCode === null) {
			return this.#child;
		}
		const child = spawn(this.#binary, this.#args, {
			stdio: ["pipe", "pipe", "pipe"],
		});
		this.#child = child;
		this.#buffer = "";
		this.#diagnostic = "";
		this.#set_active(false);
		const fail_all = (/** @type {Error} */ error) => {
			if (this.#child === child) this.#child = null;
			for (const entry of this.#pending.values()) {
				clearTimeout(entry.timer);
				entry.reject(error);
			}
			this.#pending.clear();
		};
		child.on("error", fail_all);
		child.stdin.on("error", fail_all);
		child.stderr.on("data", (/** @type {Buffer} */ chunk) => {
			this.#diagnostic = (this.#diagnostic + chunk.toString()).slice(-8192);
		});
		child.stdout.on("data", (/** @type {Buffer} */ chunk) => {
			this.#buffer += chunk.toString("utf8");
			let newline = this.#buffer.indexOf("\n");
			while (newline !== -1) {
				const line = this.#buffer.slice(0, newline);
				this.#buffer = this.#buffer.slice(newline + 1);
				newline = this.#buffer.indexOf("\n");
				if (!line) continue;
				let parsed;
				try {
					parsed = JSON.parse(line);
				} catch (error) {
					fail_all(error instanceof Error ? error : new Error(String(error)));
					return;
				}
				const entry = this.#pending.get(parsed.id);
				if (entry) {
					this.#pending.delete(parsed.id);
					clearTimeout(entry.timer);
					if (this.#pending.size === 0) this.#set_active(false);
					entry.accept(parsed);
				}
			}
		});
		child.on("close", (code) => {
			fail_all(
				new Error(
					`${this.#binary} exited ${code}: ${this.#diagnostic || "closed"}`,
				),
			);
			this.#on_close?.();
		});
		return child;
	}

	/**
	 * @param {object} request
	 * @param {{ signal?: AbortSignal, timeout_ms?: number }} [options]
	 * @returns {Promise<any>}
	 */
	call(request, options = {}) {
		const id = this.#next_id++;
		const line = `${JSON.stringify({ id, request })}\n`;
		if (Buffer.byteLength(line) > this.#max_request_bytes) {
			return Promise.reject(new Error(`${this.#binary} request exceeds limit`));
		}
		if (options.signal?.aborted) {
			return Promise.reject(options.signal.reason ?? new Error("Aborted"));
		}
		const child = this.#ensure();
		return new Promise((accept, reject) => {
			const timeout_ms = options.timeout_ms ?? 30_000;
			const cleanup = () => {
				options.signal?.removeEventListener("abort", on_abort);
			};
			const on_abort = () => {
				this.#pending.delete(id);
				clearTimeout(timer);
				if (this.#pending.size === 0) this.#set_active(false);
				reject(options.signal?.reason ?? new Error("Aborted"));
			};
			const timer = setTimeout(() => {
				this.#pending.delete(id);
				cleanup();
				if (this.#pending.size === 0) this.#set_active(false);
				reject(new Error(`${this.#binary} request timed out`));
			}, timeout_ms);
			timer.unref();
			options.signal?.addEventListener("abort", on_abort, { once: true });
			this.#pending.set(id, {
				accept: (value) => {
					cleanup();
					accept(value);
				},
				reject: (error) => {
					cleanup();
					reject(error);
				},
				timer,
			});
			this.#set_active(true);
			child.stdin.write(line);
		});
	}

	/** @returns {Promise<void>} */
	close() {
		if (!this.#child) return Promise.resolve();
		const child = this.#child;
		this.#child = null;
		return new Promise((resolve) => {
			if (child.exitCode !== null || child.signalCode !== null) {
				resolve();
				return;
			}
			child.once("close", () => resolve());
			child.stdin.end();
			child.kill();
		});
	}
}
