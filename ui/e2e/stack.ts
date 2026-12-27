// The dev stack of `compose.yaml`, as `dev/` has its addresses and its
// credentials. `SHELTER_DEV_HOST` replaces the address that it is reached at,
// as it does for Docker Compose.

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { Client } from 'pg';

/** The path of a file of the repository. */
export function repositoryPath(path: string): string {
	return fileURLToPath(new URL(`../../${path}`, import.meta.url));
}

const HOST = process.env.SHELTER_DEV_HOST || '127.0.0.1';

/** Where the object store answers. */
export const OBJECT_STORE = `http://${HOST}:13900`;

/** The URL of the database `name`, or of the stack's own. */
export function databaseUrl(name?: string): string {
	const url = new URL(readFileSync(repositoryPath('dev/database-url'), 'utf8').trim());
	url.hostname = HOST;
	if (name !== undefined) {
		url.pathname = name;
	}
	return url.href;
}

/** What the names of the databases of all runs begin with. */
const PREFIX = 'shelter_e2e_';

/** The first key of the advisory locks that the runs hold, the bytes of `e2e`. */
const LOCKS = 0x653265;

/** The name of the database `name` of the run `run`. */
export function databaseName(run: number, name: string): string {
	return `${PREFIX}${run}_${name}`;
}

/** Connects to the database of the dev stack, which the others are made and dropped from. */
export async function connect(): Promise<Client> {
	const db = new Client({ connectionString: databaseUrl() });
	try {
		await db.connect();
	} catch (cause) {
		throw new Error(
			`the dev stack doesn't answer at ${HOST}: start it with \`docker compose up -d --wait\`, ` +
				'or set SHELTER_DEV_HOST to the address that it has',
			{ cause }
		);
	}
	return db;
}

/** Drops the database `name`, with whatever is connected to it. */
export async function dropDatabase(db: Client, name: string): Promise<void> {
	await db.query(`DROP DATABASE IF EXISTS ${db.escapeIdentifier(name)} WITH (FORCE)`);
}

/** Drops the databases of the run `run`. */
export async function dropDatabasesOf(db: Client, run: number): Promise<void> {
	for (const [name, of] of await databases(db)) {
		if (of === run) {
			await dropDatabase(db, name);
		}
	}
}

/**
 * Marks the run `run` as under way for as long as `db` is connected, and
 * drops the databases of the runs that no longer are, which were killed.
 */
export async function holdRun(db: Client, run: number): Promise<void> {
	await db.query('SELECT pg_advisory_lock($1, $2)', [LOCKS, run]);
	const others = new Set((await databases(db)).map(([, of]) => of).filter((of) => of !== run));
	for (const other of others) {
		const { rows } = await db.query<{ over: boolean }>(
			'SELECT pg_try_advisory_lock($1, $2) AS over',
			[LOCKS, other]
		);
		if (rows[0].over) {
			await dropDatabasesOf(db, other);
			await db.query('SELECT pg_advisory_unlock($1, $2)', [LOCKS, other]);
		}
	}
}

/** The databases of all runs, each with the run that made it. */
async function databases(db: Client): Promise<[name: string, run: number][]> {
	const { rows } = await db.query<{ datname: string }>('SELECT datname FROM pg_database');
	return rows.flatMap(({ datname }) => {
		const run = new RegExp(`^${PREFIX}([0-9]+)_`).exec(datname);
		return run === null ? [] : [[datname, Number(run[1])]];
	});
}
