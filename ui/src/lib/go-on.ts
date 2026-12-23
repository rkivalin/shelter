import { goto, type BeforeNavigate } from '$app/navigation';

/** Goes on with `navigation`, which was canceled to ask whether the page may be left. */
export async function goOn(navigation: BeforeNavigate): Promise<void> {
	if (navigation.to === null) {
		return;
	}
	if (navigation.type === 'popstate') {
		history.go(navigation.delta);
	} else if (navigation.willUnload) {
		location.href = navigation.to.url.href;
	} else {
		await goto(navigation.to.url, { reset: !keepsPlace(navigation) });
	}
}

/** Whether the link that was followed leaves the page where it is, as one to another tab does. */
function keepsPlace(navigation: BeforeNavigate): boolean {
	return (
		navigation.type === 'link' &&
		(navigation.event.target as Element).closest('[data-sveltekit-reset="false"]') !== null
	);
}
