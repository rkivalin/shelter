<script lang="ts">
	import { formatAge, formatTime } from '#lib/format.js';

	let { at }: { at: string } = $props();
</script>

<time datetime={at} title={formatTime(at)}>{formatAge(at)}</time>
