import type { Locator, Page } from '@playwright/test';
import type { Shelter } from './shelter.js';
import { test, expect, signIn } from './test.js';

/** A place on the page, for the mouse or a finger. */
interface Spot {
	x: number;
	y: number;
}

/** What gives the changes that a page has asked shelter for so far. */
type Changes = () => Promise<string[]>;

/** A button that opens a question, on a page that shows it. */
interface Asking {
	button: Locator;
	question: Locator;
	/** The button of the question that runs its action. */
	action: Locator;
	changes: Changes;
}

/** Less than the pause that ends a row of presses on one spot, and more than a dialog takes none for. */
const SOON = 400;

/** More than that pause. */
const PAUSE = 600;

/** The change that the action of {@link openAsking} asks for. */
const DELETION = expect.stringMatching(/^DELETE .*\/tokens\//);

/** Watches the changes that `page` asks shelter for from now on. */
function changesOf(page: Page): Changes {
	const changes: string[] = [];
	page.on('request', (request) => {
		if (request.method() !== 'GET') {
			changes.push(`${request.method()} ${new URL(request.url()).pathname}`);
		}
	});
	return async () => {
		// The browser tells of requests in their order: once this one is over, it
		// has told of all that the page sent before.
		await page.evaluate(() => fetch('/healthz').then((response) => response.text()));
		return changes;
	};
}

/** Opens the page of a robot with a token, whose button asks before the token is deleted. */
async function openAsking(page: Page, shelter: Shelter): Promise<Asking> {
	const robot = await shelter.createRobot('deploy');
	await shelter.createToken(robot, 'laptop');
	await signIn(page);
	const changes = changesOf(page);
	await page.goto(`/principals/${robot.id}/tokens`);
	const question = page.getByRole('dialog', { name: 'Delete the token laptop?' });
	return {
		button: page.getByRole('button', { name: 'Delete the token laptop' }),
		question,
		action: question.getByRole('button', { name: 'Delete token' }),
		changes
	};
}

/** Opens the retention rules of a namespace, which has one with each of `patterns`. */
async function openRules(page: Page, shelter: Shelter, patterns: string[]) {
	const namespace = await shelter.createNamespace('team/');
	await shelter.setRules(namespace, { keep: patterns.map((pattern) => ({ pattern })) });
	await signIn(page);
	await page.goto(`/namespaces/${namespace.id}/retention`);
	const fields = page.getByRole('textbox', { name: 'Pattern' });
	await expect(fields).toHaveCount(patterns.length);
	return {
		/** The patterns of the rules that the page shows. */
		patterns: () =>
			fields.evaluateAll((all) => all.map((field) => (field as HTMLInputElement).value)),
		/** The button that takes a rule away, which asks nothing. */
		remove: (rule: number) => page.getByRole('button', { name: `Remove rule ${rule}` })
	};
}

async function centerOf(control: Locator): Promise<Spot> {
	const box = await control.boundingBox();
	if (box === null) {
		throw new Error('the control should show');
	}
	return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
}

/**
 * Moves the button that opens a question to where the question has its
 * action, and gives that spot: a second press there falls on the action.
 */
async function lineUp(page: Page, { button, question, action }: Asking): Promise<Spot> {
	await button.click();
	const spot = await centerOf(action);
	await page.keyboard.press('Escape');
	await expect(question).toBeHidden();
	await button.evaluate(({ style }, { x, y }) => {
		style.position = 'fixed';
		style.left = `${x}px`;
		style.top = `${y}px`;
		style.translate = '-50% -50%';
	}, spot);
	return spot;
}

/** Stops the clock of `page`, whose time then moves only as the test says. */
async function stopClock(page: Page): Promise<void> {
	await page.clock.pauseAt(Date.now() + 60_000);
}

test('a double click opens a question and leaves its action alone', async ({ page, shelter }) => {
	const asking = await openAsking(page, shelter);
	const { button, question, changes } = asking;
	const { x, y } = await lineUp(page, asking);

	await page.mouse.dblclick(x, y);
	await expect(question).toBeVisible();
	await page.keyboard.press('Escape');
	await expect(question).toBeHidden();
	expect(await changes()).toEqual([]);
	await expect(button).toBeVisible();
});

test('a press where a question was opened does nothing in it until a pause', async ({
	page,
	shelter
}) => {
	await page.clock.install();
	const asking = await openAsking(page, shelter);
	const { question, changes } = asking;
	const { x, y } = await lineUp(page, asking);
	await stopClock(page);

	await page.mouse.click(x, y);
	await expect(question).toBeVisible();
	await page.clock.runFor(SOON);
	await page.mouse.click(x, y);
	expect(await changes()).toEqual([]);

	await page.clock.runFor(PAUSE);
	await page.mouse.click(x, y);
	await expect(question).toBeHidden();
	expect(await changes()).toEqual([DELETION]);
});

test('a slow double click is one as well', async ({ page, shelter }) => {
	await page.clock.install();
	const asking = await openAsking(page, shelter);
	const { question, changes } = asking;
	const { x, y } = await lineUp(page, asking);
	await stopClock(page);

	await page.mouse.click(x, y);
	await expect(question).toBeVisible();
	await page.clock.runFor(PAUSE);
	// The system says how fast the second click has to follow, and counts it.
	await page.mouse.down({ clickCount: 2 });
	await page.mouse.up({ clickCount: 2 });
	expect(await changes()).toEqual([]);
	await expect(question).toBeVisible();
});

test('presses that have gone on for a second and a half count again', async ({ page, shelter }) => {
	await page.clock.install();
	const asking = await openAsking(page, shelter);
	const { question, changes } = asking;
	const { x, y } = await lineUp(page, asking);
	await stopClock(page);

	await page.mouse.click(x, y);
	await expect(question).toBeVisible();
	for (let time = SOON; time < 1500; time += SOON) {
		await page.clock.runFor(SOON);
		await page.mouse.click(x, y);
		expect(await changes()).toEqual([]);
	}
	await page.clock.runFor(SOON);
	await page.mouse.click(x, y);
	await expect(question).toBeHidden();
	expect(await changes()).toEqual([DELETION]);
});

test.describe('with a finger', () => {
	test.use({ hasTouch: true });

	test('a double tap opens a question and leaves its action alone', async ({ page, shelter }) => {
		await page.clock.install();
		const asking = await openAsking(page, shelter);
		const { question, changes } = asking;
		const { x, y } = await lineUp(page, asking);
		await stopClock(page);

		await page.touchscreen.tap(x, y);
		await expect(question).toBeVisible();
		await page.clock.runFor(SOON);
		// The second tap is beside the first, as that of a finger is.
		await page.touchscreen.tap(x + 20, y + 5);
		expect(await changes()).toEqual([]);

		// Chrome counts this one as the second of a double tap, as its own time
		// goes on slower than that of the page.
		await page.clock.runFor(PAUSE);
		await page.touchscreen.tap(x + 20, y + 5);
		await expect(question).toBeHidden();
		expect(await changes()).toEqual([DELETION]);
	});
});

test('a double click on a link presses nothing on the page that it leads to', async ({ page }) => {
	// The menu of a narrow screen has a link where the page has a button.
	await page.setViewportSize({ width: 360, height: 700 });
	await page.clock.install();
	await signIn(page);
	await page.goto('/namespaces');
	const { x, y } = await centerOf(page.getByRole('button', { name: 'New namespace' }));
	const title = page.getByRole('heading', { level: 1 });
	const form = page.getByRole('dialog', { name: 'New namespace' });
	await page.goto('/');
	await expect(title).toHaveText('Repositories');
	await page.getByRole('button', { name: 'Menu' }).click();
	await stopClock(page);

	await page.mouse.click(x, y);
	// SvelteKit lets the browser paint before it follows a link.
	await page.clock.runFor(100);
	await expect(title).toHaveText('Namespaces');
	await page.mouse.click(x, y);
	await page.clock.runFor(PAUSE);
	await expect(form).toBeHidden();

	await page.mouse.click(x, y);
	await expect(form).toBeVisible();
});

test('a double click that takes a row out of a list leaves the next one alone', async ({
	page,
	shelter
}) => {
	await page.clock.install();
	const { patterns, remove } = await openRules(page, shelter, ['a', 'b', 'c']);
	const { x, y } = await centerOf(remove(1));
	await stopClock(page);

	await page.mouse.dblclick(x, y);
	expect(await patterns()).toEqual(['b', 'c']);

	await page.clock.runFor(PAUSE);
	await page.mouse.click(x, y);
	expect(await patterns()).toEqual(['c']);
});

test('a press on another spot counts at once', async ({ page, shelter }) => {
	await page.clock.install();
	const { patterns, remove } = await openRules(page, shelter, ['a', 'b', 'c', 'd']);
	const first = await centerOf(remove(1));
	const third = await centerOf(remove(3));
	await stopClock(page);

	await page.mouse.click(first.x, first.y);
	await page.mouse.click(third.x, third.y);
	expect(await patterns()).toEqual(['b', 'c']);
});

test('Enter held down presses one button only', async ({ page, shelter }) => {
	await page.clock.install();
	const { button, question, changes } = await openAsking(page, shelter);

	await button.focus();
	await page.keyboard.down('Enter');
	await expect(question).toBeVisible();
	// Past the time in which the question takes no press at all.
	await page.clock.runFor(1000);
	// Each is a repeat, as the key isn't up yet. An odd number of them: they
	// would close the question and open it again in turn.
	for (let repeats = 0; repeats < 3; repeats++) {
		await page.keyboard.down('Enter');
		await expect(question).toBeVisible();
	}
	await page.keyboard.up('Enter');
	await expect(question).toBeVisible();
	expect(await changes()).toEqual([]);
});

test('a dialog takes no press until it has shown for 0.3 s', async ({ page, shelter }) => {
	await page.clock.install();
	const { button, question, action, changes } = await openAsking(page, shelter);
	await expect(button).toBeVisible();
	await stopClock(page);

	await button.click();
	await page.clock.runFor(299);
	await expect(question.getByRole('button', { name: 'Cancel' })).toBeFocused();
	await page.keyboard.press('Enter');
	await expect(question).toBeVisible();
	await action.click();
	await page.keyboard.press('Escape');
	await expect(question).toBeHidden();
	expect(await changes()).toEqual([]);

	await button.click();
	await page.clock.runFor(300);
	await action.click();
	await expect(question).toBeHidden();
	await expect(button).toBeHidden();
	expect(await changes()).toEqual([DELETION]);
});

test('a second Enter on the button that opened a form submits nothing', async ({ page }) => {
	await page.clock.install();
	await signIn(page);
	const changes = changesOf(page);
	await page.goto('/namespaces');
	await page.getByRole('button', { name: 'New namespace' }).focus();
	const form = page.getByRole('dialog', { name: 'New namespace' });

	await page.keyboard.press('Enter');
	await expect(form.getByLabel('Prefix')).toBeFocused();
	await page.clock.runFor(1000);
	await page.keyboard.press('Enter');
	await expect(form.getByLabel('Prefix')).toBeFocused();
	expect(await changes()).toEqual([]);

	// The button of the form submits it all the same.
	await form.getByRole('button', { name: 'Create namespace' }).click();
	await expect(page.getByRole('heading', { level: 1 })).toHaveText('(root)');
	expect(await changes()).toEqual(['POST /api/v1/namespaces']);
});

test('Enter in a field submits the form once something is entered', async ({ page }) => {
	await page.clock.install();
	await signIn(page);
	const changes = changesOf(page);
	await page.goto('/namespaces');
	await page.getByRole('button', { name: 'New namespace' }).click();
	const field = page.getByRole('dialog', { name: 'New namespace' }).getByLabel('Prefix');
	await field.fill('team/');
	await page.clock.runFor(1000);

	await field.press('Enter');
	await expect(page.getByRole('heading', { level: 1 })).toHaveText('team/');
	expect(await changes()).toEqual(['POST /api/v1/namespaces']);
});
