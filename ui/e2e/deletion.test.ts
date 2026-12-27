import { shortDigest } from '../src/lib/format.js';
import type { RegistryEvents } from '../src/lib/types.js';
import { test, expect, pressIn, signIn } from './test.js';

test('deleting a tag takes its row alone out of the list', async ({ page, shelter }) => {
	await shelter.createNamespace('team/');
	const digest = await shelter.push('team/app', 'oldest');
	const later = Array.from({ length: 100 }, (_, n) => `v${n + 1}`);
	await shelter.tag('team/app', digest, later);
	await signIn(page);
	await page.goto('/repositories/team/app');
	const main = page.getByRole('main');
	const tagged = (name: string) => main.getByRole('link', { name, exact: true });
	const rows = main.locator('tbody tr');
	await expect(main.getByText('101 tags')).toBeVisible();
	await expect(rows).toHaveCount(100);
	await main.getByRole('button', { name: 'Show more' }).click();
	await expect(rows).toHaveCount(101);

	// The page that a link leads to is on its way once the pointer is on it.
	const byName = main.getByRole('link', { name: 'By name' });
	const ahead = page.waitForResponse(/\/-\/tags\?sort=name$/);
	await byName.hover();
	await ahead;

	await main.getByRole('button', { name: 'Delete the tag v50', exact: true }).click();
	const question = page.getByRole('dialog', { name: 'Delete the tag team/app:v50?' });
	await expect(question).toContainText('The tag goes and its manifest stays.');
	await pressIn(question, 'Delete tag');
	await expect(question).toBeHidden();
	await expect(page.getByRole('status')).toHaveText('Deleted the tag team/app:v50');
	await expect(tagged('v50')).toBeHidden();
	await expect(rows).toHaveCount(100);
	await expect(tagged('oldest')).toBeVisible();
	await expect(main.getByText('100 tags')).toBeVisible();
	await expect(main.getByRole('heading', { name: 'Tags' })).toBeFocused();

	await byName.click();
	await expect(rows.first()).toContainText('oldest');
	await expect(rows).toHaveCount(100);
	await expect(tagged('v50')).toBeHidden();
});

test('a repository that lost its last tag shows that it has none', async ({ page, shelter }) => {
	await shelter.createNamespace('team/');
	const digest = await shelter.push('team/app', 'v1');
	await signIn(page);
	await page.goto('/repositories/team/app');
	const main = page.getByRole('main');

	await main.getByRole('button', { name: 'Delete the tag v1' }).click();
	const question = page.getByRole('dialog', { name: 'Delete the tag team/app:v1?' });
	await pressIn(question, 'Delete tag');
	await expect(main.getByText('This repository has no tags.')).toBeVisible();
	await expect(main.getByText('0 tags')).toBeVisible();
	await expect(main.getByRole('table')).toBeHidden();
	await expect(page.getByRole('status')).toHaveText('Deleted the tag team/app:v1');

	await page.goto(`/repositories/team/app/-/manifests/${digest}`);
	await expect(main.getByText(digest, { exact: true })).toBeVisible();
});

test('deleting a manifest takes what it alone kept along, as one entry of the activity', async ({
	page,
	shelter
}) => {
	await shelter.createNamespace('team/');
	const listed = await shelter.push('team/app');
	const digest = await shelter.pushIndex('team/app', 'v1', [listed]);
	await shelter.tag('team/app', digest, ['latest']);
	await shelter.pushReferrer('team/app', digest);
	await signIn(page);
	await page.goto('/repositories/team/app/-/manifests/v1');
	const main = page.getByRole('main');

	await main.getByRole('button', { name: 'Delete manifest' }).click();
	const which = `${shortDigest(digest)} from team/app`;
	const question = page.getByRole('dialog', { name: `Delete the manifest ${which}?` });
	await expect(question.getByRole('paragraph')).toHaveText([
		'Its tags latest and v1 go with it.',
		/^The manifests that it lists and those that refer to it go too, unless /
	]);
	await pressIn(question, 'Delete manifest');
	await expect(page).toHaveURL('/repositories/team/app');
	await expect(page.getByRole('heading', { level: 1 })).toHaveText('team/app');
	await expect(main.getByText('This repository has no tags.')).toBeVisible();
	await expect(page.getByRole('status')).toHaveText(
		`Deleted the manifest ${which}, with 2 tags and 2 other manifests`
	);

	await main.getByRole('link', { name: 'Activity of the repository' }).click();
	const deletions = main.getByRole('listitem').filter({ hasText: 'deleted the' });
	await expect(deletions).toHaveCount(1);
	await main
		.getByText(`dev-admin deleted the manifest ${which}, with 2 tags and 2 other manifests`)
		.click();
	await expect(deletions.getByRole('listitem')).toHaveText([
		/^deleted the manifest /,
		/^deleted the manifest /,
		new RegExp(`^deleted the manifest ${shortDigest(digest)}… from team/app `),
		/^deleted the tag team\/app:(latest|v1) /,
		/^deleted the tag team\/app:(latest|v1) /
	]);
});

test('deleting a repository takes its tags and all of its manifests', async ({ page, shelter }) => {
	await shelter.createNamespace('team/');
	const digest = await shelter.push('team/app', 'v1');
	await shelter.tag('team/app', digest, ['latest']);
	await shelter.push('team/app');
	await shelter.push('team/other', 'v1');
	await signIn(page);
	await page.goto('/repositories/team/app');
	const main = page.getByRole('main');

	await main.getByRole('button', { name: 'Delete repository' }).click();
	const question = page.getByRole('dialog', { name: 'Delete the repository team/app?' });
	await expect(question.getByRole('paragraph')).toHaveText(
		"Its 2 tags and all of its manifests go, also those that no tag names. This can't be undone."
	);
	await pressIn(question, 'Delete repository');
	await expect(page).toHaveURL(/\/namespaces\/\d+$/);
	await expect(page.getByRole('heading', { level: 1 })).toContainText('team/');
	await expect(page.getByRole('heading', { level: 1 })).toBeFocused();
	await expect(main.getByRole('link', { name: 'team/other' })).toBeVisible();
	await expect(main.getByRole('link', { name: 'team/app' })).toBeHidden();
	await expect(page.getByRole('status')).toHaveText(
		'Deleted the repository team/app, with 2 tags and 2 manifests'
	);

	await page.goto('/activity');
	const deletions = main.getByRole('listitem').filter({ hasText: 'deleted the' });
	await expect(deletions).toHaveCount(1);
	await main
		.getByText('dev-admin deleted the repository team/app, with 2 tags and 2 manifests')
		.click();
	const listed = deletions.getByRole('listitem');
	await expect(listed).toHaveCount(4);
	await expect(listed.filter({ hasText: /^deleted the tag team\/app:(latest|v1) / })).toHaveCount(
		2
	);
	await expect(listed.filter({ hasText: /^deleted the manifest .* from team\/app / })).toHaveCount(
		2
	);
});

test('the entry of a delete of a repository counts at once and lists more with every page', async ({
	page,
	shelter
}) => {
	await shelter.createNamespace('team/');
	const digest = await shelter.push('team/app', 'v1');
	const more = Array.from({ length: 59 }, (_, n) => `v${n + 2}`);
	await shelter.tag('team/app', digest, more);
	await signIn(page);
	await page.goto('/repositories/team/app');
	const main = page.getByRole('main');
	await main.getByRole('button', { name: 'Delete repository' }).click();
	const question = page.getByRole('dialog', { name: 'Delete the repository team/app?' });
	await pressIn(question, 'Delete repository');
	await expect(page.getByRole('status')).toContainText('with 60 tags and 1 manifest');
	// The first page of the events, 100 of them, ends among the deletions then.
	const other = await shelter.push('team/other', 'v1');
	await shelter.tag('team/other', other, more);

	await page.goto('/activity');
	const said = 'dev-admin deleted the repository team/app, with 60 tags and 1 manifest';
	const deletions = main.getByRole('listitem').filter({ hasText: 'deleted the' });
	const listed = deletions.getByRole('listitem');
	await main.getByText(said).click();
	await expect(listed).toHaveCount(39);
	await main.getByRole('button', { name: 'Show more' }).click();
	await expect(listed).toHaveCount(61);
	await expect(listed.first()).toBeVisible();
	await expect(main.locator('summary').filter({ hasText: 'the repository' })).toHaveText(said);
});

test('a delete of a repository without its end has no counts in the activity', async ({
	page,
	shelter
}) => {
	await shelter.createNamespace('team/');
	const digest = await shelter.push('team/app', 'v1');
	await shelter.tag('team/app', digest, ['latest']);
	await signIn(page);
	await page.goto('/repositories/team/app');
	const main = page.getByRole('main');
	await main.getByRole('button', { name: 'Delete repository' }).click();
	const question = page.getByRole('dialog', { name: 'Delete the repository team/app?' });
	await pressIn(question, 'Delete repository');
	await expect(page.getByRole('status')).toContainText('Deleted the repository');

	await page.route('**/api/v1/events*', async (route) => {
		const response = await route.fetch();
		const list: RegistryEvents = await response.json();
		const events = list.events.filter(({ kind }) => kind !== 'repository.delete');
		await route.fulfill({ response, json: { ...list, events } });
	});
	await page.goto('/activity');
	const entry = main.locator('summary').filter({ hasText: 'the repository' });
	await expect(entry).toHaveText('dev-admin began to delete the repository team/app');
});

test('a delete of a repository that is refused stays in its question', async ({
	page,
	shelter,
	pageErrors
}) => {
	pageErrors.allow(/status of 403 .*\/api\/v1\/repositories\/team\/app\)$/);
	const namespace = await shelter.createNamespace('team/');
	await shelter.push('team/app', 'v1');
	const robot = await shelter.createRobot('deploy');
	await shelter.grant(namespace, robot, ['pull', 'delete']);
	const { token } = await shelter.createToken(robot, 'laptop');
	await signIn(page, token);
	await page.goto('/repositories/team/app');
	const main = page.getByRole('main');
	await main.getByRole('button', { name: 'Delete repository' }).click();
	const question = page.getByRole('dialog', { name: 'Delete the repository team/app?' });
	await expect(question).toBeVisible();

	await shelter.grant(namespace, robot, ['pull']);
	await pressIn(question, 'Delete repository');
	const refusal = question.getByRole('alert');
	await expect(refusal).toHaveText(
		'Only a principal with the permission to delete in the namespace may do this.'
	);
	await expect(question.locator('p').first()).toHaveRole('alert');
	await expect(page).toHaveURL('/repositories/team/app');

	await shelter.grant(namespace, robot, ['pull', 'delete']);
	await pressIn(question, 'Delete repository');
	await expect(page).toHaveURL(`/namespaces/${namespace.id}`);
	await expect(page.getByRole('status')).toHaveText(
		'Deleted the repository team/app, with 1 tag and 1 manifest'
	);
});

test('the question about a manifest names the index that lists it', async ({ page, shelter }) => {
	await shelter.createNamespace('team/');
	const digest = await shelter.push('team/app', 'v1-amd64');
	const index = await shelter.pushIndex('team/app', 'v1', [digest]);
	await signIn(page);
	await page.goto(`/repositories/team/app/-/manifests/${digest}`);

	await page.getByRole('button', { name: 'Delete manifest' }).click();
	const question = page.getByRole('dialog', { name: /^Delete the manifest / });
	await expect(question.getByRole('paragraph')).toHaveText([
		'Its tag v1-amd64 goes with it.',
		new RegExp(`^The index ${shortDigest(index)} will still list this manifest, `)
	]);
});

test('a viewer who may not delete gets no button for it', async ({ page, shelter }) => {
	const namespace = await shelter.createNamespace('team/');
	await shelter.push('team/app', 'v1');
	const robot = await shelter.createRobot('deploy');
	await shelter.grant(namespace, robot, ['push']);
	const { token } = await shelter.createToken(robot, 'laptop');
	await signIn(page, token);
	const main = page.getByRole('main');
	const deletes = main.getByRole('button', { name: /delete/i });

	await page.goto('/repositories/team/app');
	await expect(main.getByRole('button', { name: 'Copy pull command of v1' })).toBeVisible();
	await expect(main.getByRole('columnheader').last()).toHaveText('Pull');
	await expect(deletes).toHaveCount(0);

	await main.getByRole('link', { name: 'v1', exact: true }).click();
	await expect(main.getByRole('button', { name: 'Copy the digest' })).toBeVisible();
	await expect(deletes).toHaveCount(0);
});
