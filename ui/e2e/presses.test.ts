import type { Locator, Page } from '@playwright/test';
import type { Shelter } from './shelter.js';
import { test, expect, signIn } from './test.js';

/** A button that opens a question, on a page that shows it. */
interface Asking {
	button: Locator;
	question: Locator;
	/** The button of the question that runs its action. */
	action: Locator;
	/** The changes that the page has asked shelter for. */
	changes: string[];
}

/** The changes that `page` asks shelter for from now on. */
function changesOf(page: Page): string[] {
	const changes: string[] = [];
	page.on('request', (request) => {
		if (request.method() !== 'GET') {
			changes.push(`${request.method()} ${new URL(request.url()).pathname}`);
		}
	});
	return changes;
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

async function centerOf(control: Locator): Promise<{ x: number; y: number }> {
	const box = await control.boundingBox();
	if (box === null) {
		throw new Error('the control should show');
	}
	return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
}

test('a double click opens a question and leaves its action alone', async ({ page, shelter }) => {
	const { button, question, action, changes } = await openAsking(page, shelter);

	// The second click has to fall on the action to run it, so the button moves
	// to where the question has the action.
	await button.click();
	const { x, y } = await centerOf(action);
	await page.keyboard.press('Escape');
	await expect(question).toBeHidden();
	await button.evaluate(
		({ style }, { x, y }) => {
			style.position = 'fixed';
			style.left = `${x}px`;
			style.top = `${y}px`;
			style.translate = '-50% -50%';
		},
		{ x, y }
	);

	await page.mouse.dblclick(x, y);
	await expect(question).toBeVisible();
	await page.keyboard.press('Escape');
	await expect(question).toBeHidden();
	expect(changes).toEqual([]);
	await expect(button).toBeVisible();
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
	expect(changes).toEqual([]);
});

test('a dialog takes no press until it has shown for 0.3 s', async ({ page, shelter }) => {
	await page.clock.install();
	const { button, question, action, changes } = await openAsking(page, shelter);
	await expect(button).toBeVisible();
	// From here on the time of the page moves only as the test says.
	await page.clock.pauseAt(Date.now() + 60_000);

	await button.click();
	await page.clock.runFor(299);
	await expect(question.getByRole('button', { name: 'Cancel' })).toBeFocused();
	await page.keyboard.press('Enter');
	await expect(question).toBeVisible();
	await action.click();
	await page.keyboard.press('Escape');
	await expect(question).toBeHidden();
	expect(changes).toEqual([]);

	await button.click();
	await page.clock.runFor(300);
	await action.click();
	await expect(question).toBeHidden();
	await expect(button).toBeHidden();
	expect(changes).toEqual([expect.stringMatching(/^DELETE .*\/tokens\//)]);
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
	expect(changes).toEqual([]);

	// The button of the form submits it all the same.
	await form.getByRole('button', { name: 'Create namespace' }).click();
	await expect(page.getByRole('heading', { level: 1 })).toHaveText('(root)');
	expect(changes).toEqual(['POST /api/v1/namespaces']);
});
