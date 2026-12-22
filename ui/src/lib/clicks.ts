// Whose a click is, when a dialog opens or closes under the pointer: the
// second click of a double click falls on whatever is there by then, such
// as the button of a question that nobody has read.

/**
 * How soon after another a tap is the second of a double tap, in
 * milliseconds. A browser numbers the clicks of a mouse, but not each one
 * numbers taps.
 */
const DOUBLE_TAP = 500;

/** The clicks on the page and on the dialogs over it, each of them a layer. */
export class Clicks {
	#layer: unknown = null;
	#at = -Infinity;

	/**
	 * Whether the click number `detail` of a row, or the press of the button
	 * that begins it, strays: the row began in another layer than `layer`,
	 * where it is at the time `at`. `touch` tells whether a finger made it.
	 */
	strays(layer: unknown, detail: number, at: number, touch: boolean): boolean {
		const follows = detail > 1 || (touch && at - this.#at < DOUBLE_TAP);
		this.#at = at;
		if (!follows) {
			this.#layer = layer;
		}
		return layer !== this.#layer;
	}
}
