import { test, expect, pressIn, signIn } from './test.js';

test('the status line says what an action did until the next one or the next page', async ({
	page,
	shelter
}) => {
	const namespace = await shelter.createNamespace('team/');
	await shelter.grant(namespace, await shelter.createRobot('build'), ['pull']);
	await shelter.grant(namespace, await shelter.createRobot('deploy'), ['push']);
	await page.clock.install();
	await signIn(page);
	await page.goto(`/namespaces/${namespace.id}/access`);
	const status = page.getByRole('status');
	await expect(page.getByRole('heading', { name: 'Grants' })).toBeVisible();
	await expect(status).toBeEmpty();

	const remove = async (name: string) => {
		await page.getByRole('button', { name: `Remove the grant of ${name}` }).click();
		const question = page.getByRole('dialog', { name: `Remove the grant of ${name} in team/?` });
		await pressIn(question, 'Remove grant');
		await expect(question).toBeHidden();
	};
	await remove('deploy');
	await expect(status).toHaveText('Removed the grant of deploy in team/');
	await page.clock.runFor('10:00');
	await expect(status).toHaveText('Removed the grant of deploy in team/');

	await remove('build');
	await expect(status).toHaveText('Removed the grant of build in team/');

	await page.getByRole('link', { name: 'Repositories' }).first().click();
	await expect(page.getByRole('heading', { level: 1 })).toHaveText('Repositories');
	await expect(status).toBeEmpty();
});

test('an action that leads to another page says there what it did', async ({ page, shelter }) => {
	const namespace = await shelter.createNamespace('team/');
	await signIn(page);
	await page.goto(`/namespaces/${namespace.id}/settings`);

	await page.getByRole('button', { name: 'Delete namespace' }).click();
	const question = page.getByRole('dialog', { name: 'Delete the namespace team/?' });
	await pressIn(question, 'Delete namespace');
	await expect(page).toHaveURL('/namespaces');
	await expect(page.getByRole('heading', { level: 1 })).toHaveText('Namespaces');
	await expect(page.getByRole('status')).toHaveText('Deleted the namespace team/');
});
