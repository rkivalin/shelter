import { ADMIN } from './shelter.js';
import { test, expect, signIn } from './test.js';

test('every kind of page shows', async ({ page, shelter }) => {
	const namespace = await shelter.createNamespace('team/');
	await shelter.createNamespace('public/', 'public');
	await shelter.push('public/app', 'v1');
	const digest = await shelter.push('team/app', 'v1');
	const robot = await shelter.createRobot('deploy');
	await shelter.grant(namespace, robot, ['push']);
	await shelter.createToken(robot, 'laptop');
	await shelter.setRules(namespace, { keep: [{ pattern: '^v' }] });

	const title = page.getByRole('heading', { level: 1 });
	const part = (name: string | RegExp) => page.getByRole('heading', { level: 2, name });
	const main = page.getByRole('main');
	const sections = page.getByRole('navigation', { name: 'Sections' });

	await test.step('signing in', async () => {
		await page.goto('/');
		await expect(title).toHaveText('Repositories');
		await page.getByRole('link', { name: 'Sign in' }).first().click();
		await expect(title).toHaveText('Sign in');
		await page.getByLabel('Name', { exact: true }).fill(ADMIN.name);
		await page.getByLabel('Password').fill(ADMIN.password);
		await page.getByRole('button', { name: 'Sign in with the password' }).click();
	});

	await test.step('the repositories', async () => {
		await expect(title).toHaveText('Repositories');
		await expect(main.getByRole('link', { name: 'team/app' })).toBeVisible();
	});

	await test.step('a repository', async () => {
		await main.getByRole('link', { name: 'team/app' }).click();
		await expect(title).toHaveText('team/app');
		await expect(part('Tags')).toBeVisible();
	});

	await test.step('a manifest', async () => {
		await main.getByRole('link', { name: 'v1', exact: true }).click();
		await expect(title).toHaveText('team/app:v1');
		await expect(main.getByText(digest, { exact: true })).toBeVisible();
		await expect(part('Image')).toBeVisible();
		await expect(main.getByText('linux/amd64')).toBeVisible();
		await main.getByText('History: 2 steps').click();
		await expect(main.getByText('COPY app /app')).toBeVisible();
		await expect(part(/^1 layer/)).toBeVisible();
	});

	await test.step('the namespaces', async () => {
		await sections.getByRole('link', { name: 'Namespaces' }).click();
		await expect(title).toHaveText('Namespaces');
	});

	await test.step('the tabs of a namespace', async () => {
		await main.getByRole('link', { name: 'team/' }).click();
		await expect(title).toHaveText('team/');
		const tabs = page.getByRole('navigation', { name: 'Parts of team/' });
		await expect(tabs.getByRole('link')).toHaveText([
			'Repositories',
			'Access',
			'Retention',
			'Settings'
		]);
		await expect(part('Repositories')).toBeVisible();
		await tabs.getByRole('link', { name: 'Access' }).click();
		await expect(part('Grants')).toBeVisible();
		await main.getByRole('button', { name: 'Edit the grant of deploy' }).click();
		const grant = page.getByRole('dialog', { name: 'Edit the grant of deploy in team/' });
		await expect(grant.getByRole('checkbox', { name: /^push/ })).toBeChecked();
		await page.keyboard.press('Escape');
		await expect(grant).toBeHidden();
		await tabs.getByRole('link', { name: 'Retention' }).click();
		await expect(part('Retention rules')).toBeVisible();
		await main.getByRole('button', { name: 'Show what they delete now' }).click();
		const deletes = page.getByRole('dialog', { name: 'What the rules of team/ delete now' });
		await expect(deletes).toBeVisible();
		await page.keyboard.press('Escape');
		await expect(deletes).toBeHidden();
		await tabs.getByRole('link', { name: 'Settings' }).click();
		await expect(part('Visibility')).toBeVisible();
		await expect(title).toHaveText('team/');
	});

	await test.step('the principals', async () => {
		await sections.getByRole('link', { name: 'Principals' }).click();
		await expect(title).toHaveText('Principals');
	});

	await test.step('the tabs of a principal', async () => {
		await main.getByRole('link', { name: 'deploy' }).click();
		await expect(title).toHaveText('deploy');
		const tabs = page.getByRole('navigation', { name: 'Parts of deploy' });
		await expect(tabs.getByRole('link')).toHaveText(['Grants', 'Tokens', 'Settings']);
		await expect(part('Grants')).toBeVisible();
		await main.getByRole('button', { name: 'Edit the grant in team/' }).click();
		const grant = page.getByRole('dialog', { name: 'Edit the grant of deploy in team/' });
		await expect(grant).toBeVisible();
		await page.keyboard.press('Escape');
		await expect(grant).toBeHidden();
		await tabs.getByRole('link', { name: 'Tokens' }).click();
		await expect(part('Tokens')).toBeVisible();
		await tabs.getByRole('link', { name: 'Settings' }).click();
		await expect(part('Delete the robot')).toBeVisible();
		await expect(title).toHaveText('deploy');
	});

	await test.step('the activity', async () => {
		await sections.getByRole('link', { name: 'Activity' }).click();
		await expect(title).toHaveText('Activity');
		await expect(main.getByText('team/app').first()).toBeVisible();
	});

	await test.step("the viewer's own page", async () => {
		const account = page.getByRole('navigation', { name: 'Account' });
		await account.getByRole('link', { name: 'Your tokens' }).click();
		await expect(title).toHaveText(ADMIN.name);
		await expect(part('Your tokens')).toBeVisible();
		await account.getByRole('link', { name: ADMIN.name }).click();
		await expect(part('Grants')).toBeVisible();
	});

	await test.step('signing out', async () => {
		await page.getByRole('button', { name: 'Sign out' }).click();
		await expect(title).toHaveText('Repositories');
		await expect(page.getByRole('status')).toHaveText('Signed out');
		await expect(page.getByRole('link', { name: 'Sign in' }).first()).toBeVisible();
	});

	await test.step('a public repository, signed out', async () => {
		await main.getByRole('link', { name: 'public/app' }).click();
		await expect(title).toHaveText('public/app');
		// The namespace is no link for a viewer who may not open it.
		const crumbs = page.getByRole('navigation', { name: 'Where this page is' });
		await expect(crumbs.getByText('public/')).toBeVisible();
		await expect(crumbs.getByRole('link')).toHaveText(['Repositories']);
	});
});

test('a page that does not exist leads back to its section', async ({ page, pageErrors }) => {
	pageErrors.allow(/status of 404 .*\/api\/v1\/repositories\/team\/none\b/);
	await signIn(page);
	await page.goto('/repositories/team/none');
	const title = page.getByRole('heading', { level: 1 });
	await expect(title).toHaveText('Not found');
	await page.getByRole('link', { name: 'All repositories' }).click();
	await expect(title).toHaveText('Repositories');
});
