// What a run does before its first test and after its last.

import { randomInt } from 'node:crypto';
import { existsSync, readdirSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { connect, dropDatabasesOf, holdRun, repositoryPath } from './stack.js';
import { BINARY } from './shelter.js';

const UI = repositoryPath('ui');

/** What the build of the UI is made from. */
const SOURCES = [
	'src',
	'static',
	'package.json',
	'package-lock.json',
	'tsconfig.json',
	'vite.config.ts'
];

export default async function setup(): Promise<() => Promise<void>> {
	checkBuilds();
	const run = randomInt(2 ** 31);
	process.env.SHELTER_E2E_RUN = String(run);
	const db = await connect();
	await holdRun(db, run);
	return async () => {
		await dropDatabasesOf(db, run);
		await db.end();
	};
}

/** Refuses to test what isn't built, or a build of the UI that is older than its sources. */
function checkBuilds(): void {
	if (!existsSync(BINARY)) {
		throw new Error(`${BINARY} is missing: run \`cargo build\``);
	}
	const page = join(UI, 'build/index.html');
	if (!existsSync(page)) {
		throw new Error('the UI is not built: run `npm run build` in ui/');
	}
	const built = statSync(page).mtimeMs;
	const newer = SOURCES.flatMap((source) => within(join(UI, source))).find(
		(path) => statSync(path).mtimeMs > built
	);
	if (newer !== undefined) {
		throw new Error(
			`${relative(UI, newer)} is newer than the build of the UI: run \`npm run build\` in ui/`
		);
	}
}

/** `path` and all that is in it, without the unit tests, which are in no build. */
function within(path: string): string[] {
	if (!statSync(path).isDirectory()) {
		return path.endsWith('.test.ts') ? [] : [path];
	}
	return [path, ...readdirSync(path).flatMap((name) => within(join(path, name)))];
}
