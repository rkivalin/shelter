import type { Page } from '@playwright/test';
import type { Permission } from '../src/lib/types.js';
import type { Shelter } from './shelter.js';
import { test, expect, pressIn, signIn } from './test.js';

/** The repository of the tests, in the namespace `team/`. */
const PATH = '/repositories/team/app';

/** What the page of {@link PATH} has about its description. */
function partsOf(page: Page) {
	const main = page.getByRole('main');
	return {
		description: main.locator('.description'),
		add: main.getByRole('button', { name: 'Add a description', exact: true }),
		edit: main.getByRole('button', { name: 'Edit description', exact: true }),
		status: page.getByRole('status')
	};
}

/** The dialog that edits the description, once it has one or before. */
function formOf(page: Page) {
	const form = page.getByRole('dialog', { name: /^(Add a|Edit the) description of team\/app$/ });
	return { form, field: form.getByLabel('Description') };
}

/** Signs in as a robot that has `permissions` in a new namespace `team/`, and gives how to change them. */
async function signInWith(page: Page, shelter: Shelter, permissions: Permission[]) {
	const namespace = await shelter.createNamespace('team/');
	const robot = await shelter.createRobot('deploy');
	const grant = (permissions: Permission[]) => shelter.grant(namespace, robot, permissions);
	await grant(permissions);
	const { token } = await shelter.createToken(robot, 'laptop');
	await signIn(page, token);
	return grant;
}

test('a description is added, edited and removed on the page of the repository', async ({
	page,
	shelter
}) => {
	await signInWith(page, shelter, ['push']);
	await shelter.push('team/app', 'v1');
	await page.goto(PATH);
	const { description, add, edit, status } = partsOf(page);
	const { form, field } = formOf(page);
	await expect(add).toBeVisible();
	await expect(description).toBeHidden();
	await expect(edit).toBeHidden();

	await add.click();
	await expect(form).toContainText('The activity keeps earlier texts');
	await expect(form).toHaveAccessibleName('Add a description of team/app');
	await expect(field).toBeFocused();
	await field.fill('\n  The app of the team.  \n');
	await expect(field).toHaveAccessibleDescription(/ 20 of 2000 characters\.$/);
	await pressIn(form, 'Save');
	await expect(form).toBeHidden();
	await expect(status).toHaveText('Saved the description of team/app');
	expect(await description.textContent()).toBe('The app of the team.');
	await expect(edit).toBeFocused();
	await expect(add).toBeHidden();

	await edit.click();
	await expect(form).toHaveAccessibleName('Edit the description of team/app');
	await expect(field).toBeFocused();
	await expect(field).toHaveValue('The app of the team.');
	await field.fill('Another app.');
	await pressIn(form, 'Save');
	await expect(description).toHaveText('Another app.');
	await expect(status).toHaveText('Saved the description of team/app');
	await expect(edit).toBeFocused();
	await page.reload();
	await expect(description).toHaveText('Another app.');

	await edit.click();
	await field.fill('');
	await pressIn(form, 'Save');
	await expect(status).toHaveText('Removed the description of team/app');
	await expect(description).toBeHidden();
	await expect(add).toBeFocused();
});

test('a new description leaves the tags that were loaded, and is there in the next order of them', async ({
	page,
	shelter
}) => {
	await shelter.createNamespace('team/');
	const digest = await shelter.push('team/app', 'oldest');
	const later = Array.from({ length: 100 }, (_, n) => `v${n + 1}`);
	await shelter.tag('team/app', digest, later);
	await signIn(page);
	await page.goto(PATH);
	const main = page.getByRole('main');
	const rows = main.locator('tbody tr');
	await main.getByRole('button', { name: 'Show more' }).click();
	await expect(rows).toHaveCount(101);
	// The page that a link leads to is on its way once the pointer is on it.
	const byName = main.getByRole('link', { name: 'By name' });
	const ahead = page.waitForResponse(/\/-\/tags\?sort=name$/);
	await byName.hover();
	await ahead;

	const { description, add } = partsOf(page);
	const { form, field } = formOf(page);
	await add.focus();
	await page.keyboard.press('Enter');
	await field.fill('The app of the team.');
	await pressIn(form, 'Save');
	await expect(description).toHaveText('The app of the team.');
	await expect(rows).toHaveCount(101);

	await byName.click();
	await expect(rows.first()).toContainText('oldest');
	await expect(description).toHaveText('The app of the team.');
});

test('a description that is stored once another repository shows changes nothing there', async ({
	page,
	shelter
}) => {
	await shelter.createNamespace('team/');
	await shelter.push('team/app', 'v1');
	await shelter.push('team/other', 'v1');
	const other = `${shelter.url}/repositories/team/other`;
	await shelter.describe('team/app', `Goes with ${other}`);
	await signIn(page);
	await page.goto(PATH);
	const { description, add, edit, status } = partsOf(page);
	const { form, field } = formOf(page);
	const title = page.getByRole('heading', { level: 1, includeHidden: true });
	await expect(description).toBeVisible();
	// Each request waits until the test lets it go on.
	const held = async (path: string) => {
		const gate = Promise.withResolvers<void>();
		await page.route(path, async (route) => {
			await gate.promise;
			await route.continue();
		});
		return gate.resolve;
	};
	const answerOther = await held('**/api/v1/repositories/team/other');
	const answerSave = await held('**/api/v1/repositories/team/app');

	await description.getByRole('link', { name: other }).click();
	await edit.click();
	await field.fill('Another app.');
	await pressIn(form, 'Save');
	answerOther();
	await expect(title).toHaveText('team/other');
	await expect(form).toBeVisible();
	answerSave();
	await expect(form).toBeHidden();
	await expect(status).toHaveText('Saved the description of team/app');
	await expect(title).toHaveText('team/other');
	await expect(add).toBeVisible();
	await expect(description).toBeHidden();
});

test('a description shows as it was typed, with its URLs as links', async ({ page, shelter }) => {
	await shelter.createNamespace('team/');
	await shelter.push('team/app', 'v1');
	await signIn(page);
	await page.goto(PATH);
	const { description, add } = partsOf(page);
	const { form, field } = formOf(page);
	const typed = [
		'<b>The app</b> &amp; its <img src=x onerror=alert(1)>',
		'',
		'\t- see (https://example.com/docs?a=1&b=2).',
		'\t- not [this](javascript:alert(1)) \u202eback\u202c'
	];

	await add.click();
	await field.fill(typed.join('\n'));
	await pressIn(form, 'Save');
	await expect(description).toBeVisible();
	expect(await description.innerText()).toBe(typed.join('\n'));
	await expect(description.locator(':not(bdi, a, br)')).toHaveCount(0);
	const links = description.getByRole('link');
	await expect(links).toHaveText(['https://example.com/docs?a=1&b=2']);
	await expect(links).toHaveAttribute('href', 'https://example.com/docs?a=1&b=2');
	const line = await links.evaluate((link) => parseFloat(getComputedStyle(link).lineHeight));
	const box = await description.boundingBox();
	expect(box?.height).toBeCloseTo(4 * line, 0);
});

test('characters that turn the direction of writing turn no link and nothing around the text', async ({
	page,
	shelter
}) => {
	await shelter.createNamespace('team/');
	await shelter.push('team/app', 'v1');
	const url = 'https://example.com/moc.elpmaxe.rehto//:sptth';
	await shelter.describe('team/app', `\u202eSee ${url}`);
	await signIn(page);
	await page.goto(PATH);
	const { description } = partsOf(page);
	await expect(description.locator('bdi')).toContainText(url);
	const link = description.getByRole('link', { name: url });
	const [first, last] = await link.evaluate((link) => {
		const text = link.firstChild as globalThis.Text;
		return [0, text.length - 1].map((at) => {
			const range = document.createRange();
			range.setStart(text, at);
			range.setEnd(text, at + 1);
			return range.getBoundingClientRect().left;
		});
	});
	expect(first).toBeLessThan(last);
});

test('a link ends at a character that turns the direction of writing', async ({
	page,
	shelter
}) => {
	await shelter.createNamespace('team/');
	await shelter.push('team/app', 'v1');
	// Without that, it reads as https://good.example/login/elpmaxe.live@ and leads to evil.example.
	const text = 'https://good.example\u202e@evil.example/nigol/';
	await shelter.describe('team/app', text);
	await signIn(page);
	await page.goto(PATH);
	const { description } = partsOf(page);
	await expect(description).toHaveText(text);
	const links = description.getByRole('link');
	await expect(links).toHaveText(['https://good.example']);
	await expect(links).toHaveAttribute('href', 'https://good.example/');
});

test('a viewer who may only pull sees the description and no button', async ({ page, shelter }) => {
	await signInWith(page, shelter, ['pull', 'delete']);
	await shelter.push('team/app', 'v1');
	await page.goto(PATH);
	const { description, add, edit } = partsOf(page);
	const deletes = page.getByRole('button', { name: 'Delete repository' });
	await expect(deletes).toBeVisible();
	await expect(description).toBeHidden();
	await expect(add).toBeHidden();

	await shelter.describe('team/app', 'The app of the team.');
	await page.reload();
	await expect(description).toHaveText('The app of the team.');
	await expect(deletes).toBeVisible();
	await expect(edit).toBeHidden();
});

test('a client without credentials sees the description of a public repository', async ({
	page,
	shelter
}) => {
	await shelter.createNamespace('team/', 'public');
	await shelter.push('team/app', 'v1');
	await shelter.describe('team/app', 'The app of the team.');
	await page.goto(PATH);
	const { description, add, edit } = partsOf(page);
	await expect(page.getByRole('link', { name: 'Sign in' })).toBeVisible();
	await expect(description).toHaveText('The app of the team.');
	await expect(add.or(edit)).toBeHidden();
});

test('a description that is too long is refused and stays in the dialog', async ({
	page,
	shelter,
	pageErrors
}) => {
	pageErrors.allow(/status of 400 .*\/api\/v1\/repositories\/team\/app\)$/);
	await shelter.createNamespace('team/');
	await shelter.push('team/app', 'v1');
	await signIn(page);
	await page.goto(PATH);
	const { description, add, status } = partsOf(page);
	const { form, field } = formOf(page);

	await add.click();
	// Two units of a JavaScript string each, and one character for the API.
	const tooLong = '\u{1f6a2}'.repeat(2001);
	await field.fill(tooLong);
	await expect(field).toHaveAccessibleDescription(/ 2001 of 2000 characters\.$/);
	await pressIn(form, 'Save');
	await expect(form.getByRole('alert')).toHaveText(
		'The description has more than 2000 characters.'
	);
	await expect(form.locator('p').first()).toHaveRole('alert');
	await expect(field).toHaveValue(tooLong);
	await expect(description).toBeHidden();

	const longest = '\u{1f6a2}'.repeat(2000);
	await field.fill(` ${longest}\n`);
	await expect(field).toHaveAccessibleDescription(/ 2000 of 2000 characters\.$/);
	await pressIn(form, 'Save');
	await expect(status).toHaveText('Saved the description of team/app');
	await expect(description).toHaveText(longest);
});

test('a description that the viewer may not set any more stays in the dialog', async ({
	page,
	shelter,
	pageErrors
}) => {
	pageErrors.allow(/status of 403 .*\/api\/v1\/repositories\/team\/app\)$/);
	const grant = await signInWith(page, shelter, ['push']);
	await shelter.push('team/app', 'v1');
	await shelter.describe('team/app', 'The app of the team.');
	await page.goto(PATH);
	const { description, edit, status } = partsOf(page);
	const { form, field } = formOf(page);
	await edit.click();
	await field.fill('Another app.');

	await grant(['pull']);
	await pressIn(form, 'Save');
	await expect(form.getByRole('alert')).toHaveText(
		'Only a principal with the permission to push in the namespace may do this.'
	);
	await expect(field).toHaveValue('Another app.');
	await expect(description).toHaveText('The app of the team.');

	await grant(['push']);
	await pressIn(form, 'Save');
	await expect(status).toHaveText('Saved the description of team/app');
	await expect(description).toHaveText('Another app.');
});

test('leaving the dialog asks before a new text is lost', async ({ page, shelter }) => {
	await shelter.createNamespace('team/');
	await shelter.push('team/app', 'v1');
	await shelter.describe('team/app', 'The app\nof the team.');
	await signIn(page);
	await page.goto(PATH);
	const { description, edit } = partsOf(page);
	const { form, field } = formOf(page);

	await edit.click();
	await expect(field).toBeFocused();
	await page.keyboard.press('Escape');
	await expect(form).toBeHidden();
	await expect(edit).toBeFocused();

	await edit.click();
	await field.fill('Another app.');
	await page.keyboard.press('Escape');
	const question = page.getByRole('dialog', { name: 'Leave without saving?' });
	await pressIn(question, 'Stay');
	await expect(field).toHaveValue('Another app.');
	await page.keyboard.press('Escape');
	await pressIn(question, 'Discard and leave');
	await expect(question).toBeHidden();
	await expect(edit).toBeFocused();
	expect(await description.innerText()).toBe('The app\nof the team.');
});

test('the Enter that opens the dialog writes nothing in it', async ({ page, shelter }) => {
	await page.clock.install();
	await shelter.createNamespace('team/');
	await shelter.push('team/app', 'v1');
	await signIn(page);
	await page.goto(PATH);
	const { add } = partsOf(page);
	const { field } = formOf(page);
	await add.focus();
	await page.clock.pauseAt(Date.now() + 60_000);

	await page.keyboard.down('Enter');
	await expect(field).toBeFocused();
	await page.clock.runFor(1000);
	// Each is a repeat, as the key isn't up yet.
	await page.keyboard.down('Enter');
	await page.keyboard.down('Enter');
	await page.keyboard.up('Enter');
	await expect(field).toHaveValue('');

	// One that goes down in the text goes on there.
	await page.keyboard.down('Enter');
	await page.keyboard.down('Enter');
	await page.keyboard.up('Enter');
	await expect(field).toHaveValue('\n\n');
	await field.fill('');
	await page.keyboard.press('Escape');
	await expect(field).toBeHidden();

	await add.press('Enter');
	await expect(field).toBeFocused();
	await page.clock.runFor(299);
	await page.keyboard.press('Enter');
	await expect(field).toHaveValue('');
});

test('the lists show the first line of a description, cut off where it is too long', async ({
	page,
	shelter
}) => {
	const namespace = await shelter.createNamespace('team/');
	for (const name of ['team/app', 'team/long', 'team/none', 'team/turned']) {
		await shelter.push(name, 'v1');
	}
	await shelter.describe('team/app', 'The <b>app</b>.\n\nMore of it.');
	const long = `${'The long app of the team. '.repeat(10)}${'x'.repeat(1000)}`;
	await shelter.describe('team/long', long);
	await shelter.describe('team/turned', '\u202eTurned');
	await signIn(page);
	const row = (name: string) => page.getByRole('row').filter({ hasText: name });
	const line = (name: string) => row(name).locator('.description');

	for (const path of ['/', `/namespaces/${namespace.id}`]) {
		for (const width of [390, 641, 1200]) {
			await page.setViewportSize({ width, height: 900 });
			await page.goto(path);
			await expect(line('team/app')).toHaveText('The <b>app</b>.');
			await expect(line('team/turned')).toHaveText('\u202eTurned');
			await expect(line('team/turned')).toHaveCSS('unicode-bidi', 'isolate');
			await expect(line('team/none')).toHaveCount(0);

			const cut = line('team/long');
			await expect(cut).toHaveText(long);
			expect(await cut.evaluate((line) => line.scrollWidth > line.clientWidth)).toBe(true);
			const heights = [await cut.boundingBox(), await line('team/app').boundingBox()];
			expect(heights[0]?.height).toBe(heights[1]?.height);
			const scrolls = await page.evaluate(() =>
				[document.documentElement, ...document.querySelectorAll('.scroll')].map(
					(element) => element.scrollWidth - element.clientWidth
				)
			);
			expect(scrolls, `${path} at ${width}`).toEqual([0, 0]);
		}
	}
});

test('the lists cut a right-to-left line off at its end, and keep it under the name', async ({
	page,
	shelter
}) => {
	await shelter.createNamespace('team/');
	await shelter.push('team/long', 'v1');
	await shelter.push('team/short', 'v1');
	await shelter.describe('team/long', 'שלום עולם '.repeat(100).trim());
	await shelter.describe('team/short', 'שלום עולם');
	await signIn(page);
	/** Where the box of the line of `name` is, and the first and the last letter of its text. */
	const places = (name: string) =>
		page
			.getByRole('row')
			.filter({ hasText: name })
			.locator('.description')
			.evaluate((line) => {
				const text = document.createTreeWalker(line, NodeFilter.SHOW_TEXT).nextNode()!;
				const letter = (at: number) => {
					const range = document.createRange();
					range.setStart(text, at);
					range.setEnd(text, at + 1);
					const { left, right } = range.getBoundingClientRect();
					return { left, right };
				};
				const { left, right } = line.getBoundingClientRect();
				const end = text.textContent!.length - 1;
				return { box: { left, right }, first: letter(0), last: letter(end) };
			});

	for (const width of [390, 700, 1200]) {
		await page.setViewportSize({ width, height: 900 });
		await page.goto('/');
		await expect(page.getByRole('link', { name: 'team/long' })).toBeVisible();
		const long = await places('team/long');
		expect(long.first.right, `the beginning at ${width}`).toBeCloseTo(long.box.right, 0);
		expect(long.last.right, `the end at ${width}`).toBeLessThan(long.box.left);
		const short = await places('team/short');
		expect(short.last.left, `the end of the short one at ${width}`).toBeCloseTo(short.box.left, 0);
		expect(short.first.right).toBeLessThan(short.box.right);
	}
});

test('the activity shows the changes of a description, and a search among the changes finds them', async ({
	page,
	shelter
}) => {
	await signInWith(page, shelter, ['pull']);
	await shelter.push('team/app', 'v1');
	const text = '\u202eThe <b>app</b>.\n\n\tSee https://example.com';
	await shelter.describe('team/app', text);
	await shelter.describe('team/app', '');
	const main = page.getByRole('main');
	const entries = main.getByRole('listitem');

	await page.goto('/activity');
	const own = main.getByText('created the robot deploy');
	await expect(own).toBeVisible();
	await expect(entries.nth(0)).toHaveText(/^dev-admin removed the description of team\/app /);
	await expect(entries.nth(1)).toHaveText(/^dev-admin changed the description of team\/app /);
	await expect(entries.nth(2)).toHaveText(/^dev-admin pushed team\/app:v1 /);
	await expect(entries.first().locator('details')).toHaveCount(0);
	const changed = entries.nth(1);
	const shown = changed.locator('bdi');
	await expect(shown).toBeHidden();
	await changed.getByText('The description', { exact: true }).click();
	await expect(shown).toBeVisible();
	expect(await shown.innerText()).toBe(text);
	await expect(shown.locator('*')).toHaveCount(0);

	await main.getByRole('link', { name: 'Changes' }).click();
	await expect(main.getByText('pushed team/app')).toBeHidden();
	await expect(own).toBeVisible();
	const search = main.getByRole('searchbox', { name: 'Search by repository' });
	await search.fill('APP');
	await expect(entries).toHaveText([/removed the description/, /changed the description/]);
	await search.fill('web');
	await expect(main).toContainText(
		'No change that you may see concerns a repository with “web” in its name. Of the changes, only those of descriptions concern one.'
	);
	await search.fill('team/app');
	await expect(entries).toHaveCount(2);
	await changed.getByRole('link', { name: 'team/app' }).click();
	await expect(page).toHaveURL(PATH);
});
