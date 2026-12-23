import { describe, expect, it } from 'vitest';
import { Clicks, timeOf, type Press } from './clicks.js';

/**
 * A press that is let go at once, on the page and by a mouse if nothing else
 * is said. With `after`, the browser went to a page before it. With `shown`,
 * the dialog that it is on showed at that time. One that `goes` takes the
 * control that it is on away.
 */
type Pressed = Partial<Press> & {
	at: number;
	held?: number;
	after?: 'navigation';
	shown?: number;
	goes?: boolean;
};

/** Whether each of the presses in `all` strays, as its click does. */
function strays(...all: Pressed[]): boolean[] {
	const clicks = new Clicks();
	return all.map(({ held = 0, after, shown, goes = false, ...each }) => {
		const control = { isConnected: true };
		if (shown !== undefined) {
			clicks.shown(shown);
		}
		if (after !== undefined) {
			clicks.navigated();
		}
		const strays = clicks.press({
			dialog: null,
			control,
			x: 100,
			y: 100,
			detail: 1,
			touch: false,
			...each
		});
		expect(clicks.click(each.at + held)).toBe(strays);
		control.isConnected = !goes;
		return strays;
	});
}

/** The same with a finger, whose taps not every browser numbers. */
function straysTapped(...all: Pressed[]): boolean[] {
	return strays(...all.map((each) => ({ ...each, touch: true })));
}

const dialog = 'dialog';

describe('timeOf', () => {
	it('takes the time stamp of an event that came a while ago', () => {
		expect(timeOf(990, 1000)).toBe(990);
		expect(timeOf(1000, 1000)).toBe(1000);
		expect(timeOf(2000, 6000)).toBe(2000);
	});

	it('takes the time now for a time stamp of another clock', () => {
		expect(timeOf(1005, 1000)).toBe(1000);
		expect(timeOf(1000, 101000)).toBe(101000);
		expect(timeOf(-9.2e18, 1000)).toBe(1000);
		expect(timeOf(1.7e12, 1000)).toBe(1000);
	});
});

describe('Clicks', () => {
	it('takes the first press', () => {
		expect(strays({ at: 0 })).toEqual([false]);
		expect(straysTapped({ at: 3, dialog })).toEqual([false]);
	});

	it('gives a double click to the dialog or the page that it began on', () => {
		expect(
			strays({ at: 0 }, { at: 90, dialog, detail: 2 }, { at: 180, dialog, detail: 3 })
		).toEqual([false, true, true]);
		expect(strays({ at: 0, dialog: 'form' }, { at: 90, detail: 2 })).toEqual([false, true]);
	});

	it('knows a double click by its number when the system lets it be slow', () => {
		expect(strays({ at: 0 }, { at: 800, dialog, detail: 2 })).toEqual([false, true]);
	});

	it('knows a double click of a mouse that moved, which begins to count again', () => {
		expect(strays({ at: 0 }, { at: 90, x: 108, dialog })).toEqual([false, true]);
	});

	it('knows a double tap, though it has no number', () => {
		expect(straysTapped({ at: 0 }, { at: 200, x: 120, y: 80, dialog })).toEqual([false, true]);
	});

	it('leaves a row on one dialog alone', () => {
		expect(strays({ at: 0, dialog }, { at: 90, dialog, detail: 2 }, { at: 150, dialog })).toEqual([
			false,
			false,
			false
		]);
	});

	it('takes a press elsewhere at once', () => {
		// Cancel, and two boxes on the page.
		expect(
			straysTapped({ at: 0, dialog }, { at: 300, y: 200 }, { at: 600, x: 150, y: 200 })
		).toEqual([false, false, false]);
		// A button of the page, and a choice in its dialog.
		expect(straysTapped({ at: 0 }, { at: 370, x: 40, y: 220, dialog })).toEqual([false, false]);
		// The browser may number taps that are further apart than one spot.
		expect(straysTapped({ at: 0 }, { at: 200, y: 160, dialog, detail: 2 })).toEqual([false, false]);
		expect(strays({ at: 0 }, { at: 200, y: 160, dialog })).toEqual([false, false]);
	});

	it('takes a press on the same spot after a pause', () => {
		expect(straysTapped({ at: 0 }, { at: 510, dialog })).toEqual([false, false]);
		expect(strays({ at: 0 }, { at: 510, dialog })).toEqual([false, false]);
	});

	it('holds a row on one spot back for a while, and not for as long as it goes on', () => {
		const taps = [0, 350, 700, 1050, 1400, 1750, 2100].map((at) => ({
			at,
			dialog: at === 0 ? null : dialog
		}));
		const held = [false, true, true, true, true, false, false];
		expect(straysTapped(...taps)).toEqual(held);
		expect(strays(...taps.map((tap, n) => ({ ...tap, detail: n + 1 })))).toEqual(held);
	});

	it('measures from the first press of the row, and not from the last', () => {
		expect(
			straysTapped({ at: 0 }, { at: 300, x: 130, dialog }, { at: 600, x: 160, dialog })
		).toEqual([false, true, false]);
	});

	it('counts from when a button is let go', () => {
		expect(strays({ at: 0, held: 2000 }, { at: 2090, dialog })).toEqual([false, true]);
		expect(strays({ at: 0 }, { at: 90, dialog, held: 2000 })).toEqual([false, true]);
	});

	it('takes no press on a dialog that has only just shown', () => {
		// The answer to a request opens it, a while after the press.
		for (const press of [strays, straysTapped]) {
			expect(press({ at: 0 }, { at: 1000, shown: 800, dialog })).toEqual([false, true]);
			expect(press({ at: 0 }, { at: 1000, shown: 800, y: 400, dialog })).toEqual([false, true]);
			expect(press({ at: 5000, shown: 4900, dialog })).toEqual([true]);
			// One that was on its way before it showed.
			expect(press({ at: 0 }, { at: 790, shown: 800, dialog })).toEqual([false, true]);
		}
		expect(straysTapped({ at: 1000, shown: 800, dialog }, { at: 1200, dialog })).toEqual([
			true,
			true
		]);
	});

	it('takes no key on a dialog that has only just shown', () => {
		const clicks = new Clicks();
		expect(clicks.early(dialog, 100)).toBe(false);
		clicks.shown(1000);
		expect(clicks.early(dialog, 990)).toBe(true);
		expect(clicks.early(dialog, 1299)).toBe(true);
		expect(clicks.early(dialog, 1300)).toBe(false);
		expect(clicks.early(null, 1100)).toBe(false);
	});

	it('takes a press on a dialog once one can have aimed, and on the spot of the button later', () => {
		expect(straysTapped({ at: 0 }, { at: 1110, shown: 800, y: 400, dialog })).toEqual([
			false,
			false
		]);
		expect(straysTapped({ at: 0 }, { at: 1110, shown: 800, dialog })).toEqual([false, true]);
		expect(straysTapped({ at: 0 }, { at: 1310, shown: 800, dialog })).toEqual([false, false]);
	});

	it('goes on with the row of a button whose dialog took long to open', () => {
		expect(straysTapped({ at: 0 }, { at: 1750, shown: 1400, dialog })).toEqual([false, true]);
		expect(strays({ at: 0 }, { at: 1750, shown: 1400, dialog })).toEqual([false, true]);
	});

	it('takes no press on a dialog that shows again, though the row began on it', () => {
		// A click outside a form asks, and Escape goes back to the form.
		expect(strays({ at: 0, dialog }, { at: 200, shown: 100, dialog })).toEqual([false, true]);
	});

	it('takes a press on the page at once when a dialog has shown and closed', () => {
		expect(strays({ at: 1000, shown: 900, y: 400 })).toEqual([false]);
	});

	it('gives a double click to the page that it began on', () => {
		const after = 'navigation';
		expect(strays({ at: 0 }, { at: 180, detail: 2, after })).toEqual([false, true]);
		expect(strays({ at: 0 }, { at: 800, detail: 2, after })).toEqual([false, true]);
		expect(straysTapped({ at: 0 }, { at: 180, after }, { at: 360 })).toEqual([false, true, true]);
		expect(strays({ at: 0, dialog }, { at: 180, detail: 2, after })).toEqual([false, true]);
	});

	it('takes other presses on the page that the browser went to', () => {
		const after = 'navigation';
		expect(straysTapped({ at: 0 }, { at: 180, y: 160, after })).toEqual([false, false]);
		expect(strays({ at: 0 }, { at: 180, y: 160, after })).toEqual([false, false]);
		expect(strays({ at: 0 }, { at: 510, after })).toEqual([false, false]);
		// What is typed in a search goes to a page each time.
		expect(strays({ at: 0, after }, { at: 5000, after }, { at: 5090, detail: 2 })).toEqual([
			false,
			false,
			false
		]);
	});

	it('gives a double click to the control that it began on, and to none after it', () => {
		for (const press of [strays, straysTapped]) {
			// A button that takes its row out of a list, and the button of the next one.
			expect(press({ at: 0, goes: true }, { at: 200 })).toEqual([false, true]);
			expect(press({ at: 0, goes: true }, { at: 200 }, { at: 400 })).toEqual([false, true, true]);
			expect(press({ at: 0, goes: true }, { at: 200, y: 160 })).toEqual([false, false]);
			expect(press({ at: 0, goes: true }, { at: 510 })).toEqual([false, false]);
		}
	});

	it('leaves a row alone whose control stays, and one on no control', () => {
		expect(strays({ at: 0 }, { at: 200 }, { at: 300, goes: true })).toEqual([false, false, false]);
		expect(strays({ at: 0, control: null }, { at: 200, control: null })).toEqual([false, false]);
	});

	it('takes a click that ends no press', () => {
		const clicks = new Clicks();
		const press = { dialog: null, control: null, x: 0, y: 0, at: 0, detail: 1, touch: false };
		clicks.press(press);
		clicks.click(0);
		clicks.press({ ...press, dialog, at: 90 });
		expect(clicks.click(90)).toBe(true);
		expect(clicks.click(100)).toBe(false);
	});
});
