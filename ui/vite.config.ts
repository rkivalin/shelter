import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { loadEnv } from 'vite';
import { defineConfig } from 'vitest/config';
import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';

// SvelteKit announces every navigation to screen readers in an element that
// it hides with a style attribute. The policy allows that one attribute by
// its hash, as SvelteKit's version of it has it.
function announcerStyle(): `sha256-${string}` {
	const root = new URL(
		'node_modules/@sveltejs/kit/src/runtime/components/root.svelte',
		import.meta.url
	);
	const announcer = /id="svelte-announcer"[^>]*?\sstyle="([^"]*)"/.exec(readFileSync(root, 'utf8'));
	if (announcer === null) {
		throw new Error(`no style of the announcer in ${root.pathname}`);
	}
	return `sha256-${createHash('sha256').update(announcer[1]).digest('base64')}`;
}

export default defineConfig(({ mode }) => ({
	plugins: [
		sveltekit({
			compilerOptions: {
				runes: ({ filename }) =>
					filename.split(/[/\\]/).includes('node_modules') ? undefined : true
			},
			// Every path that no API takes gets the page of the app, which
			// shelter serves as it is from the build.
			adapter: adapter({ fallback: 'index.html' }),
			csp: {
				mode: 'hash',
				directives: {
					'default-src': ['self'],
					'script-src': ['self'],
					'style-src': ['self', 'unsafe-hashes', announcerStyle()],
					'img-src': ['self'],
					'connect-src': ['self'],
					'object-src': ['none'],
					'base-uri': ['none'],
					'form-action': ['self']
				}
			}
		})
	],
	server: {
		// `npm run dev` serves the UI and passes everything else on to a
		// shelter at SHELTER_URL, by default the one of `cargo run`.
		proxy: Object.fromEntries(
			['/api', '/auth', '/v2', '/token'].map((path) => [
				path,
				loadEnv(mode, '.', 'SHELTER_').SHELTER_URL ?? 'http://127.0.0.1:5000'
			])
		)
	},
	test: {
		expect: { requireAssertions: true },
		include: ['src/**/*.test.ts']
	}
}));
