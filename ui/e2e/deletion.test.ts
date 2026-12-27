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
});
