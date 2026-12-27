// A shelter for one test, and what a client does with it.

import { spawn, type ChildProcess } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { closeSync, openSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import type {
	CreatedToken,
	Namespace,
	Permission,
	Principal,
	Rules,
	Visibility
} from '../src/lib/types.js';
import { OBJECT_STORE, databaseUrl, repositoryPath } from './stack.js';

/** The debug build of shelter, which reads the build of the UI from the disk. */
export const BINARY = repositoryPath('target/debug/shelter');

/** The global admin of `dev/principals.toml`. */
export const ADMIN = { name: 'dev-admin', password: 'dev-admin-password' };

/**
 * Runs its arguments, and ends them when the pipe at its standard input
 * closes, as it does when the test process is killed.
 */
const LEASH = 'exec 3<&0; { read -r _ <&3; kill $$; } 2>/dev/null & exec "$@" 3<&- </dev/null';

/** How long shelter may take to start or to stop, in milliseconds. */
const PATIENCE = 20_000;

interface Manifest {
	mediaType: string;
	[member: string]: unknown;
}

export class Shelter {
	/** Its URL, without a slash at the end. */
	readonly url: string;
	readonly #process: ChildProcess;
	/** The manifests that this pushed, by their digests. */
	readonly #pushed = new Map<string, Manifest>();

	private constructor(url: string, process: ChildProcess) {
		this.url = url;
		this.#process = process;
	}

	/**
	 * Starts shelter on `port` of the loopback interface with the database
	 * `database`. Its configuration and its log, `shelter.log`, go to `dir`.
	 */
	static async start(dir: string, port: number, database: string): Promise<Shelter> {
		await free(port);
		const url = `http://127.0.0.1:${port}`;
		const config = join(dir, 'config.toml');
		const log = join(dir, 'shelter.log');
		writeFileSync(join(dir, 'database-url'), databaseUrl(database));
		writeFileSync(config, configuration(url));
		const output = openSync(log, 'w');
		const process = spawn('sh', ['-c', LEASH, 'sh', BINARY, '--config', config], {
			stdio: ['pipe', output, output]
		});
		closeSync(output);
		const shelter = new Shelter(url, process);
		const deadline = Date.now() + PATIENCE;
		while (!(await shelter.#answers())) {
			if (shelter.#over() || Date.now() > deadline) {
				await shelter.stop();
				throw new Error(`shelter didn't start:\n${readFileSync(log, 'utf8')}`);
			}
			await sleep(20);
		}
		return shelter;
	}

	async stop(): Promise<void> {
		if (this.#over()) {
			return;
		}
		const over = once(this.#process, 'exit');
		this.#process.kill();
		const timer = setTimeout(() => this.#process.kill('SIGKILL'), PATIENCE);
		await over;
		clearTimeout(timer);
	}

	#over(): boolean {
		return this.#process.exitCode !== null || this.#process.signalCode !== null;
	}

	async #answers(): Promise<boolean> {
		try {
			return (await fetch(`${this.url}/healthz`)).ok;
		} catch {
			return false;
		}
	}

	createNamespace(prefix: string, visibility: Visibility = 'private'): Promise<Namespace> {
		return this.#api('POST', 'namespaces', { prefix, visibility });
	}

	createRobot(name: string): Promise<Principal> {
		return this.#api('POST', 'principals', { name });
	}

	createToken(owner: Principal, name: string): Promise<CreatedToken> {
		return this.#api('POST', `principals/${owner.id}/tokens`, { name, expires_at: null });
	}

	async grant(namespace: Namespace, to: Principal, permissions: Permission[]): Promise<void> {
		await this.#api('PUT', `namespaces/${namespace.id}/grants/${to.id}`, { permissions });
	}

	/** Gives a namespace its retention rules. */
	async setRules(namespace: Namespace, rules: Rules): Promise<void> {
		await this.#api('PUT', `namespaces/${namespace.id}/retention`, rules);
	}

	/** Pushes an image of one layer to `repository`, and gives the digest of its manifest. */
	async push(repository: string, tag: string): Promise<string> {
		const headers = await this.#authorize(repository);
		const upload = async (mediaType: string, blob: Buffer) => {
			const digest = digestOf(blob);
			await send(`${this.url}/v2/${repository}/blobs/uploads/?digest=${digest}`, {
				method: 'POST',
				headers: { ...headers, 'Content-Type': 'application/octet-stream' },
				body: new Uint8Array(blob)
			});
			return { mediaType, digest, size: blob.length };
		};
		const layer = Buffer.from(`the layer of ${repository}:${tag}`);
		const config = {
			architecture: 'amd64',
			os: 'linux',
			rootfs: { type: 'layers', diff_ids: [digestOf(layer)] },
			history: [{ created_by: 'COPY app /app' }, { created_by: 'CMD ["/app"]', empty_layer: true }]
		};
		const manifest = {
			schemaVersion: 2,
			mediaType: 'application/vnd.oci.image.manifest.v1+json',
			config: await upload(
				'application/vnd.oci.image.config.v1+json',
				Buffer.from(JSON.stringify(config))
			),
			layers: [await upload('application/vnd.oci.image.layer.v1.tar', layer)]
		};
		return this.#put(repository, manifest, tag);
	}

	/** Gives the manifest `digest` of `repository`, which this pushed, the tags `tags`, one after the other. */
	async tag(repository: string, digest: string, tags: string[]): Promise<void> {
		const manifest = this.#pushed.get(digest);
		if (manifest === undefined) {
			throw new Error(`${digest} was never pushed`);
		}
		for (const tag of tags) {
			await this.#put(repository, manifest, tag);
		}
	}

	/** Pushes `manifest` as `tag`, and gives its digest. */
	async #put(repository: string, manifest: Manifest, tag: string): Promise<string> {
		const bytes = Buffer.from(JSON.stringify(manifest));
		const digest = digestOf(bytes);
		await send(`${this.url}/v2/${repository}/manifests/${tag}`, {
			method: 'PUT',
			headers: { ...(await this.#authorize(repository)), 'Content-Type': manifest.mediaType },
			body: new Uint8Array(bytes)
		});
		this.#pushed.set(digest, manifest);
		return digest;
	}

	/** The header of a client that may push to `repository`. */
	async #authorize(repository: string): Promise<{ Authorization: string }> {
		const scope = new URLSearchParams({ scope: `repository:${repository}:pull,push` });
		const { token } = await json<{ token: string }>(
			await send(`${this.url}/token?${scope}`, { headers: { Authorization: basic() } })
		);
		return { Authorization: `Bearer ${token}` };
	}

	/** A request to the JSON API by the global admin. */
	async #api<T>(method: string, path: string, body?: object): Promise<T> {
		const response = await send(`${this.url}/api/v1/${path}`, {
			method,
			headers: { Authorization: basic(), 'Content-Type': 'application/json' },
			body: JSON.stringify(body)
		});
		return json<T>(response);
	}
}

function configuration(url: string): string {
	const text = JSON.stringify;
	return `listen = ${text(new URL(url).host)}
external_url = ${text(url)}

[database]
url_file = "database-url"

[storage]
endpoint = ${text(OBJECT_STORE)}
region = "garage"
bucket = "shelter"
credentials_file = ${text(repositoryPath('dev/s3-credentials'))}

[auth]
secret_file = ${text(repositoryPath('dev/secret'))}
principals_file = ${text(repositoryPath('dev/principals.toml'))}
`;
}

/** Fails where something listens on `port` already, which would answer in place of shelter. */
async function free(port: number): Promise<void> {
	const server = createServer();
	const listening = once(server, 'listening');
	server.listen(port, '127.0.0.1');
	try {
		await listening;
	} catch (cause) {
		throw new Error(`port ${port} is taken: set SHELTER_E2E_PORT to the first of some free ports`, {
			cause
		});
	}
	server.close();
	await once(server, 'close');
}

function basic(): string {
	return `Basic ${Buffer.from(`${ADMIN.name}:${ADMIN.password}`).toString('base64')}`;
}

function digestOf(bytes: Buffer): string {
	return `sha256:${createHash('sha256').update(bytes).digest('hex')}`;
}

async function send(url: string, request: RequestInit): Promise<Response> {
	const response = await fetch(url, request);
	if (!response.ok) {
		const { method = 'GET' } = request;
		throw new Error(`${method} ${url}: ${response.status} ${await response.text()}`);
	}
	return response;
}

async function json<T>(response: Response): Promise<T> {
	return (response.status === 204 ? undefined : await response.json()) as T;
}
