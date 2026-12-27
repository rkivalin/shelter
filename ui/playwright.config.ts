import { defineConfig } from '@playwright/test';

export default defineConfig({
	testDir: 'e2e',
	globalSetup: './e2e/setup.ts',
	fullyParallel: true,
	// Each has a browser and a shelter with a database of its own.
	workers: 4,
	forbidOnly: process.env.CI !== undefined,
	reporter: [['list'], ['html', { open: 'never' }]],
	use: {
		// The one that is installed: Playwright downloads none.
		channel: 'chrome',
		trace: 'retain-on-failure'
	}
});
