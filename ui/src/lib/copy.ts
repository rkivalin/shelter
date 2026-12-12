/**
 * Puts `text` on the clipboard. A page served over plain HTTP from another
 * host than localhost has no clipboard API, so there the text is selected
 * in a field of its own and copied as a selection.
 */
export async function copy(text: string): Promise<void> {
	if (navigator.clipboard !== undefined && window.isSecureContext) {
		await navigator.clipboard.writeText(text);
		return;
	}
	const field = document.createElement('textarea');
	field.value = text;
	field.className = 'offscreen';
	field.setAttribute('readonly', '');
	document.body.append(field);
	try {
		field.select();
		if (!document.execCommand('copy')) {
			throw new Error('the browser refused to copy');
		}
	} finally {
		field.remove();
	}
}
