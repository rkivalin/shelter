<script lang="ts">
	import { formatAge, formatTime } from '#lib/format.js';

	let {
		at,
		exact = false,
		short = formatAge
	}: {
		at: string;
		/** Whether it shows the time to the second, and not the `short` form. */
		exact?: boolean;
		/** What it shows otherwise, which is how long ago that was if nothing else is given. */
		short?: (at: string) => string;
	} = $props();
</script>

<time datetime={at} title={exact ? undefined : formatTime(at)}>
	{exact ? formatTime(at) : short(at)}
</time>
