import { describe, expect, it } from 'vitest';
import { Unsaved } from './unsaved.js';

describe('Unsaved', () => {
	it('lets a page without changes be left', async () => {
		expect(await new Unsaved().mayLeave()).toBe(true);
	});

	it('asks for as long as there are changes', async () => {
		const unsaved = new Unsaved();
		let asked = 0;
		const release = unsaved.register(async () => {
			asked += 1;
			return asked > 1;
		});
		expect(await unsaved.mayLeave()).toBe(false);
		expect(await unsaved.mayLeave()).toBe(true);
		release();
		expect(await unsaved.mayLeave()).toBe(true);
		expect(asked).toBe(2);
	});

	it('keeps the changes of the next page when those of the last are taken back', async () => {
		const unsaved = new Unsaved();
		const release = unsaved.register(async () => true);
		unsaved.register(async () => false);
		release();
		expect(await unsaved.mayLeave()).toBe(false);
	});
});
