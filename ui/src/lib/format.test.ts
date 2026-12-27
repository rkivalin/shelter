import { describe, expect, it } from 'vitest';
import {
	counted,
	formatAge,
	formatDay,
	formatSize,
	formatTime,
	formatUse,
	isDigest,
	kindOf,
	layerFormat,
	platformName,
	pullCommands,
	referrerLabel,
	sentence,
	shortDigest
} from './format.js';

const DIGEST = 'sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855';
const OCI_MANIFEST = 'application/vnd.oci.image.manifest.v1+json';
const OCI_INDEX = 'application/vnd.oci.image.index.v1+json';
const OCI_CONFIG = 'application/vnd.oci.image.config.v1+json';

describe('counted', () => {
	it('tells one from many', () => {
		expect([0, 1, 2].map((count) => counted(count, 'repository', 'repositories'))).toEqual([
			'0 repositories',
			'1 repository',
			'2 repositories'
		]);
	});
});

describe('sentence', () => {
	it('writes a message of the API as a sentence', () => {
		expect(sentence('no such repository')).toBe('No such repository.');
		expect(sentence('the session is over: sign in again')).toBe(
			'The session is over: sign in again.'
		);
		expect(sentence('Done.')).toBe('Done.');
		expect(sentence(' ')).toBe('');
	});
});

describe('formatSize', () => {
	it('writes sizes in SI units', () => {
		const sizes: [number, string][] = [
			[0, '0 B'],
			[999, '999 B'],
			[1000, '1 kB'],
			[1234, '1.2 kB'],
			[9_960, '10 kB'],
			[12_345, '12 kB'],
			[999_499, '999 kB'],
			[999_500, '1 MB'],
			[1_500_000, '1.5 MB'],
			[123_456_789, '123 MB'],
			[4_200_000_000, '4.2 GB'],
			[2e18, '2,000 PB']
		];
		for (const [bytes, written] of sizes) {
			expect(formatSize(bytes, 'en'), `${bytes}`).toBe(written);
		}
	});
});

describe('formatAge', () => {
	const now = new Date('2026-12-12T12:00:00Z');
	it('says how long ago a time was', () => {
		const ages: [string, string][] = [
			['2026-12-12T12:00:00Z', 'just now'],
			['2026-12-12T11:59:20Z', 'just now'],
			['2026-12-12T11:59:00Z', '1 minute ago'],
			['2026-12-12T11:15:00Z', '45 minutes ago'],
			['2026-12-12T10:00:00Z', '2 hours ago'],
			['2026-12-11T12:00:00Z', '1 day ago'],
			['2026-11-20T12:00:00Z', '22 days ago'],
			['2026-10-01T08:00:00Z', '2026-10-01']
		];
		for (const [at, written] of ages) {
			expect(formatAge(at, now), at).toBe(written);
		}
	});

	it('writes a time to the second in UTC', () => {
		expect(formatTime('2026-12-12T21:40:07.390508Z')).toBe('2026-12-12 21:40:07 UTC');
	});

	it('writes the day of a time in UTC', () => {
		expect(formatDay('2026-12-12T23:40:07.390508Z')).toBe('2026-12-12');
		expect(formatDay('2026-12-13T00:30:00+01:00')).toBe('2026-12-12');
	});
});

describe('formatUse', () => {
	const now = new Date('2026-12-12T12:00:00Z');
	it('says when a token was last used, no closer than the hour', () => {
		const uses: [string | null, string][] = [
			[null, 'never'],
			['2026-12-12T12:00:00Z', 'in the last hour'],
			['2026-12-12T11:01:00Z', 'in the last hour'],
			['2026-12-12T11:00:00Z', '1 hour ago'],
			['2026-12-12T09:30:00Z', '2 hours ago'],
			['2026-12-11T11:00:00Z', '1 day ago'],
			['2026-11-20T12:00:00Z', '22 days ago'],
			['2026-10-01T08:00:00Z', '2026-10-01']
		];
		for (const [at, written] of uses) {
			expect(formatUse(at, now), String(at)).toBe(written);
		}
	});
});

describe('isDigest', () => {
	it('tells a digest from a name', () => {
		expect(isDigest(DIGEST)).toBe(true);
		for (const name of ['', 'team/app', 'v1', 'sha256-e3b0c44298fc.sig', 'sha256:']) {
			expect(isDigest(name), name).toBe(false);
		}
	});
});

describe('shortDigest', () => {
	it('keeps the algorithm and the first digits of the hash', () => {
		expect(shortDigest(DIGEST)).toBe('sha256:e3b0c44298fc');
		expect(shortDigest('nonsense')).toBe('nonsense');
	});
});

describe('kindOf', () => {
	it('tells images, indexes and artifacts apart', () => {
		expect(kindOf(OCI_MANIFEST, OCI_CONFIG)).toBe('image');
		expect(kindOf(OCI_MANIFEST, 'application/vnd.docker.container.image.v1+json')).toBe('image');
		expect(kindOf(OCI_MANIFEST, null)).toBe('image');
		expect(kindOf(OCI_INDEX, null)).toBe('index');
		expect(kindOf(OCI_MANIFEST, 'application/vnd.cncf.helm.config.v1+json')).toBe('Helm chart');
		expect(kindOf(OCI_MANIFEST, 'application/spdx+json')).toBe('SBOM');
		expect(kindOf(OCI_MANIFEST, 'application/vnd.example+json')).toBe(
			'application/vnd.example+json'
		);
	});

	it('names the referrers of a manifest by their kind', () => {
		const signature = 'application/vnd.dev.cosign.artifact.sig.v1+json';
		expect(referrerLabel(signature, 1)).toBe('signature');
		expect(referrerLabel(signature, 3)).toBe('3 signatures');
		expect(referrerLabel('application/spdx+json', 2)).toBe('2 SBOMs');
		expect(referrerLabel('application/vnd.example', 1)).toBe('referrer');
		expect(referrerLabel(null, 2)).toBe('2 referrers');
	});
});

describe('platformName', () => {
	it('names a platform as os/architecture with its variant', () => {
		expect(platformName({ os: 'linux', architecture: 'amd64' })).toBe('linux/amd64');
		expect(platformName({ os: 'linux', architecture: 'arm64', variant: 'v8' })).toBe(
			'linux/arm64/v8'
		);
		expect(platformName({ os: 'linux', architecture: 'arm', variant: '' })).toBe('linux/arm');
		for (const odd of [
			undefined,
			null,
			'linux/amd64',
			{ os: 'linux' },
			{ os: 1, architecture: 2 }
		]) {
			expect(platformName(odd)).toBeNull();
		}
	});
});

describe('layerFormat', () => {
	it('names the format of a layer', () => {
		expect(layerFormat('application/vnd.oci.image.layer.v1.tar+gzip')).toBe('tar+gzip');
		expect(layerFormat('application/vnd.oci.image.layer.v1.tar+zstd')).toBe('tar+zstd');
		expect(layerFormat('application/vnd.docker.image.rootfs.diff.tar.gzip')).toBe('tar.gzip');
		expect(layerFormat('application/vnd.cncf.helm.chart.content.v1.tar+gzip')).toBe(
			'application/vnd.cncf.helm.chart.content.v1.tar+gzip'
		);
		expect(layerFormat(null)).toBe('unknown');
	});
});

describe('pullCommands', () => {
	it('pulls an image or an index with docker, by tag and by digest', () => {
		const image = { mediaType: OCI_MANIFEST, artifactType: OCI_CONFIG, digest: DIGEST };
		expect(pullCommands('registry.example.com', 'library/app', image, 'v1')).toEqual([
			'docker pull registry.example.com/library/app:v1',
			`docker pull registry.example.com/library/app@${DIGEST}`
		]);
		const index = { mediaType: OCI_INDEX, artifactType: null, digest: DIGEST };
		expect(pullCommands('registry.example.com', 'library/app', index, null)).toEqual([
			`docker pull registry.example.com/library/app@${DIGEST}`
		]);
	});

	it('pulls a chart with helm and other artifacts with oras', () => {
		const chart = {
			mediaType: OCI_MANIFEST,
			artifactType: 'application/vnd.cncf.helm.config.v1+json',
			digest: DIGEST
		};
		expect(pullCommands('registry.example.com', 'charts/app', chart, '1.2.0')).toEqual([
			'helm pull oci://registry.example.com/charts/app --version 1.2.0',
			`helm pull oci://registry.example.com/charts/app@${DIGEST}`
		]);
		const artifact = {
			mediaType: OCI_MANIFEST,
			artifactType: 'application/spdx+json',
			digest: DIGEST
		};
		expect(pullCommands('registry.example.com:5000', 'library/app', artifact, 'sbom')).toEqual([
			'oras pull registry.example.com:5000/library/app:sbom',
			`oras pull registry.example.com:5000/library/app@${DIGEST}`
		]);
	});
});
