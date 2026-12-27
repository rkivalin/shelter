// The `test` of the browser tests: each has a shelter of its own, and fails
// when a page logs an error or throws.

import { mkdirSync } from 'node:fs';
import { test as base, expect, type Locator, type Page } from '@playwright/test';
import { connect, databaseName, dropDatabase } from './stack.js';
import { ADMIN, Shelter } from './shelter.js';

/** The port of the first worker. The others have those after it. */
const FIRST_PORT = Number(process.env.SHELTER_E2E_PORT || 24100);

/** The errors that the pages of a test logged or threw. */
export class PageErrors {
	readonly #seen: string[] = [];
	readonly #allowed: RegExp[] = [];

	add(error: string): void {
		this.#seen.push(error);
	}

	/** Lets the pages of this test have the errors that `pattern` matches. */
	allow(pattern: RegExp): void {
		this.#allowed.push(pattern);
	}

	get unexpected(): string[] {
		return this.#seen.filter((error) => !this.#allowed.some((pattern) => pattern.test(error)));
	}
}

interface Fixtures {
	/** The shelter of the test, whose pages the paths of `page.goto` name. */
	shelter: Shelter;
	pageErrors: PageErrors;
}

let started = 0;

export const test = base.extend<Fixtures>({
	shelter: async ({}, use, info) => {
		const run = Number(process.env.SHELTER_E2E_RUN);
		const database = databaseName(run, `${info.workerIndex}_${started++}`);
		const dir = info.outputPath('shelter');
		mkdirSync(dir, { recursive: true });
		const db = await connect();
		try {
			await db.query(`CREATE DATABASE ${db.escapeIdentifier(database)}`);
			const shelter = await Shelter.start(dir, FIRST_PORT + info.parallelIndex, database);
			await use(shelter);
			await shelter.stop();
			await dropDatabase(db, database);
		} finally {
			await db.end();
		}
		if (info.status !== info.expectedStatus) {
			await info.attach('shelter.log', { path: `${dir}/shelter.log`, contentType: 'text/plain' });
		}
	},

	baseURL: async ({ shelter }, use) => use(shelter.url),

	pageErrors: [
		async ({ context }, use) => {
			const errors = new PageErrors();
			context.on('console', (message) => {
				if (message.type() === 'error') {
					errors.add(`${message.text()} (${message.location().url})`);
				}
			});
			context.on('weberror', (error) => {
				const thrown = error.error();
				errors.add(thrown.stack ?? String(thrown));
			});
			await use(errors);
			expect(errors.unexpected, 'the errors that the pages logged or threw').toEqual([]);
		},
		{ auto: true }
	]
});

/** Gives `page` the session of the global admin, or of the principal that has `token`. */
export async function signIn(page: Page, token?: string): Promise<void> {
	const response = await page.request.post('/auth/session', {
		headers: { 'X-Shelter-CSRF': '1' },
		data: token === undefined ? ADMIN : { token }
	});
	await expect(response).toBeOK();
}

/**
 * Presses the button `name` of `dialog`. A dialog takes no press until it has
 * shown for 0.3 s, and where the press that opened it was, none until 0.5 s
 * have passed: the button may be there.
 */
export async function pressIn(dialog: Locator, name: string): Promise<void> {
	await expect(dialog).toBeVisible();
	await dialog.page().waitForTimeout(550);
	await dialog.getByRole('button', { name, exact: true }).click();
}

export { expect };
