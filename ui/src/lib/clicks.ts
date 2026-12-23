// Whose a click is, when a dialog opens or closes under the pointer, another
// page comes or a button goes: the second click of a double click falls on
// whatever is there by then, such as the button of a question that nobody has
// read.

/** How soon after a click another press goes on with its row, in milliseconds. */
const GAP = 500;

/**
 * How long a row lasts after its first click, in milliseconds. Whoever
 * still presses that spot by then has had the time to see what is there now.
 */
const ROW = 1500;

/**
 * How far from the first press of its row a press may be, in pixels: a hand
 * moves between two clicks, and two taps of a finger are further apart.
 */
const SPOT = 40;

/**
 * How long a dialog takes no press after it shows, in milliseconds: nobody
 * reads it and aims in that time, and a finger, or a second Enter, may be on
 * its way already when the answer to a request opens it.
 */
const SHOWN = 300;

/** How old an event may be when the page gets it, in milliseconds. */
const AGE = 5000;

/**
 * The time of an event with the time stamp `stamp` on the clock of
 * `performance.now()`, which gives `now`. Some browsers take the stamp from
 * another clock, such as the one of the display server, which may be far
 * off: the event is as good as now then.
 */
export function timeOf(stamp: number, now: number): number {
	const age = now - stamp;
	return age >= 0 && age <= AGE ? stamp : now;
}

/** The button of a mouse that goes down, or a finger that has tapped. */
export interface Press {
	/** The dialog that it is on, or `null` for the page. */
	dialog: unknown;
	/** The button, the link or the field that it is on, or `null` for none. */
	control: { readonly isConnected: boolean } | null;
	x: number;
	y: number;
	/** When it is, on the clock of `performance.now()`. */
	at: number;
	/** Its number in a row, as the browser counts. */
	detail: number;
	touch: boolean;
}

/**
 * The presses on the page and on the dialogs over it. Those that follow one
 * another on one spot are a row, which belongs to the dialog or the page that
 * it began on, and to the control there for as long as that is in the document.
 */
export class Clicks {
	#page = {};
	#first: Press | null = null;
	#owner: unknown = null;
	#begins = false;
	#since = 0;
	#last = 0;
	#shown = -Infinity;
	#strays = false;

	/** Tells that the browser goes to a page, which may be the one that it is on. */
	navigated(): void {
		this.#page = {};
	}

	/**
	 * Tells that a dialog shows at the time `at`. The row of the last press
	 * goes on from there, as whoever pressed a button may press it again until
	 * they see what it did.
	 */
	shown(at: number): void {
		this.#shown = at;
		this.#since = at;
		this.#last = at;
	}

	/**
	 * Whether a press at the time `at`, by a key too, comes before anyone has
	 * seen `dialog`, which it is on. The page is never too new for one.
	 */
	early(dialog: unknown, at: number): boolean {
		return dialog !== null && at - this.#shown < SHOWN;
	}

	/**
	 * Whether `press` strays: its row began on another dialog or page or on a
	 * control that is gone, or the dialog that it is on has only just shown.
	 */
	press(press: Press): boolean {
		const on = press.dialog ?? this.#page;
		const early = this.early(press.dialog, press.at);
		if (this.#first === null || !this.#continues(press, this.#first)) {
			this.#first = press;
			// The second tap of a double tap that came early strays as well.
			this.#owner = early ? null : on;
			this.#begins = true;
		} else {
			this.#begins = false;
		}
		const gone = this.#first.control?.isConnected === false;
		this.#strays = early || gone || on !== this.#owner;
		return this.#strays;
	}

	/** Whether the click at the time `at`, which ends the last press, strays as that did. */
	click(at: number): boolean {
		// A press may have been held: a row begins with the click.
		if (this.#begins) {
			this.#since = at;
		}
		this.#last = at;
		const strays = this.#strays;
		this.#strays = false;
		return strays;
	}

	#continues({ x, y, at, detail, touch }: Press, first: Press): boolean {
		if (at - this.#since >= ROW) {
			return false;
		}
		// A browser counts the clicks of a mouse by the system's own time for
		// a double click, but begins again when the mouse moves a little. Not
		// every browser counts taps.
		if (detail > 1 && !touch) {
			return true;
		}
		return at - this.#last < GAP && Math.hypot(x - first.x, y - first.y) <= SPOT;
	}
}

/** The presses on the UI, which its layout watches. */
export const clicks = new Clicks();
