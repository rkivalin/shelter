import { describe, expect, it } from 'vitest';
import { Clicks } from './clicks.js';

/** The clicks at `each`, as `[layer, detail, at]`, with whether they stray. */
function strays(touch: boolean, ...each: [string, number, number][]): boolean[] {
	const clicks = new Clicks();
	return each.map(([layer, detail, at]) => clicks.strays(layer, detail, at, touch));
}

describe('Clicks', () => {
	it('gives the clicks of a row to the layer that it began in', () => {
		expect(strays(false, ['page', 1, 0], ['dialog', 2, 90], ['dialog', 3, 180])).toEqual([
			false,
			true,
			true
		]);
		expect(strays(false, ['form', 1, 0], ['page', 2, 90])).toEqual([false, true]);
	});

	it('leaves a double click in one layer alone', () => {
		expect(strays(false, ['dialog', 1, 0], ['dialog', 2, 90])).toEqual([false, false]);
	});

	it('takes the first click of a row wherever it is, however soon', () => {
		expect(strays(false, ['page', 1, 0], ['dialog', 1, 90])).toEqual([false, false]);
		expect(strays(false, ['page', 1, 0], ['dialog', 2, 90], ['dialog', 1, 180])).toEqual([
			false,
			true,
			false
		]);
	});

	it('knows a double tap by its time, where the browser numbers no taps', () => {
		expect(strays(true, ['page', 1, 0], ['dialog', 1, 200], ['dialog', 1, 400])).toEqual([
			false,
			true,
			true
		]);
		expect(strays(true, ['page', 1, 0], ['dialog', 1, 600])).toEqual([false, false]);
		expect(strays(true, ['dialog', 1, 0], ['dialog', 1, 200])).toEqual([false, false]);
	});

	it('takes a press of the keyboard, which has no number', () => {
		expect(strays(false, ['page', 1, 0], ['dialog', 0, 90])).toEqual([false, false]);
	});
});
