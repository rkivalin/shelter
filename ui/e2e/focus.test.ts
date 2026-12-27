import { test, expect, pressIn, signIn } from './test.js';

test('Escape on a question gives the focus back to its button', async ({ page, shelter }) => {
	const namespace = await shelter.createNamespace('team/');
	await signIn(page);
	await page.goto(`/namespaces/${namespace.id}/settings`);

	const button = page.getByRole('button', { name: 'Delete namespace' });
	await button.click();
	const question = page.getByRole('dialog', { name: 'Delete the namespace team/?' });
	await expect(question.getByRole('button', { name: 'Cancel' })).toBeFocused();
	await page.keyboard.press('Escape');
	await expect(question).toBeHidden();
	await expect(button).toBeFocused();
});

test('deleting a row of a list puts the focus on the heading of the list', async ({
	page,
	shelter
}) => {
	const robot = await shelter.createRobot('deploy');
	await shelter.createToken(robot, 'laptop');
	await shelter.createToken(robot, 'server');
	await signIn(page);
	await page.goto(`/principals/${robot.id}/tokens`);

	const button = page.getByRole('button', { name: 'Delete the token laptop' });
	await button.click();
	await pressIn(page.getByRole('dialog', { name: 'Delete the token laptop?' }), 'Delete token');
	await expect(button).toBeHidden();
	await expect(page.getByRole('button', { name: 'Delete the token server' })).toBeVisible();
	await expect(page.getByRole('heading', { name: 'Tokens' })).toBeFocused();
});

test('a prefix that is taken shows at its field, which gets the focus', async ({
	page,
	shelter,
	pageErrors
}) => {
	pageErrors.allow(/status of 409 .*\/api\/v1\/namespaces\)$/);
	await shelter.createNamespace('team/');
	await signIn(page);
	await page.goto('/namespaces');

	await page.getByRole('button', { name: 'New namespace' }).click();
	const form = page.getByRole('dialog', { name: 'New namespace' });
	const field = form.getByLabel('Prefix');
	await field.fill('team/');
	await pressIn(form, 'Create namespace');
	await expect(field).toBeFocused();
	await expect(field).toHaveAttribute('aria-invalid', 'true');
	await expect(field).toHaveAccessibleDescription(/The namespace team\/ exists already/);
	await expect(field).toHaveValue('team/');
});
