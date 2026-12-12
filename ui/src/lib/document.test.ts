import { describe, expect, it } from 'vitest';
import {
	attestationOf,
	readChartConfig,
	readDocument,
	readImageConfig,
	strings
} from './document.js';

const DIGEST = 'sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855';

describe('readDocument', () => {
	it('reads the config, the layers and the annotations of an image manifest', () => {
		const document = readDocument({
			schemaVersion: 2,
			config: { mediaType: 'application/vnd.oci.image.config.v1+json', digest: DIGEST, size: 7 },
			layers: [
				{ mediaType: 'application/vnd.oci.image.layer.v1.tar+gzip', digest: DIGEST, size: 100 },
				{ digest: DIGEST, size: '100' },
				{ size: 1 },
				'layer'
			],
			annotations: { 'org.opencontainers.image.created': '2026-01-01', count: 1 }
		});
		expect(document.config?.size).toBe(7);
		expect(document.layers.map((layer) => [layer.mediaType, layer.size])).toEqual([
			['application/vnd.oci.image.layer.v1.tar+gzip', 100],
			[null, null]
		]);
		expect(document.manifests).toEqual([]);
		expect(document.annotations).toEqual({ 'org.opencontainers.image.created': '2026-01-01' });
	});

	it('reads the manifests that an index lists with their platforms', () => {
		const document = readDocument({
			manifests: [
				{ digest: DIGEST, platform: { os: 'linux', architecture: 'amd64' } },
				{ digest: DIGEST, annotations: { 'vnd.docker.reference.type': 'attestation-manifest' } }
			]
		});
		expect(document.config).toBeNull();
		expect(document.manifests[0].platform).toEqual({ os: 'linux', architecture: 'amd64' });
		expect(document.manifests[1].annotations).toEqual({
			'vnd.docker.reference.type': 'attestation-manifest'
		});
		expect(attestationOf(document.manifests[0])).toBeNull();
		expect(attestationOf(document.manifests[1])).toBe('');
		const attestation = readDocument({
			manifests: [
				{
					digest: DIGEST,
					annotations: {
						'vnd.docker.reference.type': 'attestation-manifest',
						'vnd.docker.reference.digest': 'sha256:1'
					}
				}
			]
		});
		expect(attestationOf(attestation.manifests[0])).toBe('sha256:1');
	});

	it('reads nothing from what is no manifest', () => {
		for (const value of [null, 'manifest', [], { layers: {}, manifests: 'x', config: [] }]) {
			expect(readDocument(value)).toEqual({
				config: null,
				layers: [],
				manifests: [],
				annotations: {}
			});
		}
	});
});

describe('readImageConfig', () => {
	it('reads what an image runs and how it was built', () => {
		const config = readImageConfig({
			created: '2026-01-01T00:00:00Z',
			architecture: 'arm64',
			os: 'linux',
			variant: 'v8',
			config: {
				User: 'app',
				Env: ['PATH=/usr/bin', 1],
				Entrypoint: ['/app'],
				Cmd: null,
				ExposedPorts: { '8080/tcp': {} },
				Labels: { 'org.opencontainers.image.source': 'https://example.com/app' }
			},
			history: [{ created_by: 'COPY app /app', empty_layer: false }, { empty_layer: true }, 'x']
		});
		expect(config.created).toBe('2026-01-01T00:00:00Z');
		expect(config.user).toBe('app');
		expect(config.env).toEqual(['PATH=/usr/bin']);
		expect(config.entrypoint).toEqual(['/app']);
		expect(config.cmd).toEqual([]);
		expect(config.exposedPorts).toEqual(['8080/tcp']);
		expect(config.labels).toEqual({ 'org.opencontainers.image.source': 'https://example.com/app' });
		expect(config.history.map((step) => [step.createdBy, step.emptyLayer])).toEqual([
			['COPY app /app', false],
			[null, true],
			[null, false]
		]);
	});

	it('reads the config of a chart', () => {
		const chart = readChartConfig({
			apiVersion: 'v2',
			name: 'app',
			version: '1.2.0',
			appVersion: 2,
			keywords: ['web', null]
		});
		expect(chart).toMatchObject({ name: 'app', version: '1.2.0', appVersion: null });
		expect(chart.keywords).toEqual(['web']);
	});

	it('keeps only the members of an object that are strings', () => {
		expect(strings({ a: 'b', c: 1, d: null })).toEqual({ a: 'b' });
		expect(strings(['a'])).toEqual({});
	});
});
