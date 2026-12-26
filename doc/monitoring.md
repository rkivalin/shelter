# Monitoring

## Health

`/healthz` on the main listener answers `ok` for as long as shelter serves
requests, and is meant for the health checks of the reverse proxy. It says
nothing about the database or the object store: what shelter depends on
shows in its metrics instead.

## Metrics

With [`metrics_listen`](configuration.md#metrics_listen) set, shelter
serves `/metrics` there in the Prometheus text format. The listener takes
plain HTTP and no credentials, so it belongs on an address that only the
monitoring reaches:

```toml
metrics_listen = "127.0.0.1:9090"
```

```yaml
scrape_configs:
  - job_name: shelter
    static_configs:
      - targets: ["127.0.0.1:9090"]
```

The [design](design.md#102-health-and-metrics) lists every metric. The
ones to watch:

| Metric | What |
| ------ | ---- |
| `shelter_http_requests_total{endpoint,method,status}` | requests answered, by the path with its parameters named, such as `/v2/{name}/blobs/{digest}` |
| `shelter_http_request_duration_seconds{endpoint,method}` | a histogram of how long requests took until their answer began |
| `shelter_blob_bytes_received_total`, `shelter_blob_bytes_sent_total` | bytes of blobs pushed and pulled |
| `shelter_storage_writes_refused_total` | uploads that failed because the bucket refused a write: it may be full |
| `shelter_rate_limited_requests_total{limit}` | requests refused for a limit: `source_failures`, `name_failures` or `anonymous` |
| `shelter_upload_slots`, `shelter_upload_slots_in_use` | `max_concurrent_uploads`, and the uploads that hold a slot now |
| `shelter_database_up`, `shelter_database_read_only` | whether the database in use answers, and whether it refuses writes |
| `shelter_database_fallback_in_use`, `shelter_database_fallback_up`, `shelter_database_fallbacks_total` | with a fallback: whether it is in use, whether it answers, and how often an instance turned to it |
| `shelter_job_passes_total{shelter_job,result}` | passes of the background jobs, `ok` or `failed` |
| `shelter_job_last_success_timestamp_seconds{shelter_job}` | when a job last passed without failing |
| `shelter_deletion_queue_length` | objects waiting to be deleted from the bucket |
| `shelter_scrub_missing_blobs`, `shelter_scrub_corrupt_blobs` | what the last scrub found wrong |
| `shelter_build_info{version}` | the version that runs |

- The jobs are named in `shelter_job`, not `job`, which Prometheus gives
  the target it scrapes: `retention`, `gc`, `janitor`, `scrub`, `deletions`
  and `events`, which runs only where the history is limited.
- When a job last succeeded, and what the last scrub found, is absent after
  a start until the job has succeeded once. So the alerts on them don't see
  a job that has failed ever since the start:
  `shelter_job_passes_total{result="failed"}` does.
- Each instance counts for itself and starts from zero. Add up the counters
  of the instances for the registry. The gauges that come from the database,
  `shelter_upload_sessions`, `shelter_deletion_queue_length` and those of
  the database itself, are the same on every instance: take one, or the
  largest, and never add them up.

## The Grafana dashboard

[examples/grafana/shelter.json](../examples/grafana/shelter.json) is a
Grafana dashboard of the metrics: requests, latency, traffic, uploads,
limits, the database and the jobs, for the registry and for each instance.
Import it in Grafana under Dashboards, New, Import. It has three
variables:

- **Data source**: a data source of the Prometheus type.
- **Job**: the job that the instances are scraped as.
- **Instance label**: the label that tells the instances apart, `instance`
  by default. Metrics that come through OpenTelemetry carry it as
  `service.instance.id`.

The queries need Prometheus 3 or later.

## Alerts

Rules worth having, in PromQL:

| Alert | Expression |
| ----- | ---------- |
| Blobs missing from the bucket | `shelter_scrub_missing_blobs > 0` |
| Blobs whose bytes changed | `shelter_scrub_corrupt_blobs > 0` |
| The database doesn't answer | `shelter_database_up == 0`, for 2 minutes |
| The database is read-only | `shelter_database_read_only == 1`, for 5 minutes |
| The fallback is in use | `shelter_database_fallback_in_use == 1`, for 5 minutes |
| The fallback wouldn't answer | `shelter_database_fallback_up == 0`, for 10 minutes |
| The database comes and goes | `increase(shelter_database_fallbacks_total[1h]) > 3` |
| An hourly job doesn't succeed | `time() - shelter_job_last_success_timestamp_seconds{shelter_job=~"retention\|gc\|janitor\|events"} > 3 * 3600` |
| Objects aren't deleted | `time() - shelter_job_last_success_timestamp_seconds{shelter_job="deletions"} > 15 * 60`, or `min_over_time(shelter_deletion_queue_length[6h]) > 0` |
| The scrub doesn't succeed | `time() - shelter_job_last_success_timestamp_seconds{shelter_job="scrub"} > 26 * 3600` |
| Uploads wait for a slot | `shelter_upload_slots_in_use >= shelter_upload_slots`, for 10 minutes |
| The bucket refuses writes | `sum(increase(shelter_storage_writes_refused_total[10m])) > 0` |
| Requests fail | `sum(rate(shelter_http_requests_total{status=~"5.."}[5m])) / sum(rate(shelter_http_requests_total[5m])) > 0.01` |
| Pulls are slow | `histogram_quantile(0.99, sum by (le) (rate(shelter_http_request_duration_seconds_bucket{endpoint="/v2/{name}/manifests/{reference}",method="GET"}[5m]))) > 1` |

While the database is read-only, the jobs wait and their last success
stops moving, so their alerts follow the one of the database. Leave
uploads out of a latency alert: their time is that of the client. A push
that the bucket refuses is answered with `403`, so the alert on failing
requests doesn't see it, and the one on refused writes does.

## Logs

shelter logs to standard error, as lines for people to read:

```
2026-12-17T18:08:16.739262Z  INFO request{method=POST uri=/api/v1/namespaces version=HTTP/1.1 source=192.0.2.10}: shelter::server: finished processing request status=201 latency_ms=12.285
```

`--log-format json`, or `SHELTER_LOG_FORMAT=json` in the environment, logs
a JSON object on a line of its own for each event instead, for a log
pipeline. The fields of the event are at its top, and those of the request
that it belongs to under `span`.

Under systemd, the log goes to the journal, each entry with the priority of
its event. This shows the warnings and errors since the host started:

```sh
journalctl -u shelter -b -p warning
```

- Each request is logged once its answer begins, at `info`, with its
  `status` and `latency_ms`. An answer with a status of 500 or above is
  also logged at `error`, as `response failed`.
- `source` is the address of the client ([The address of a
  client](production.md#the-address-of-a-client)).
- `RUST_LOG` in the environment sets what is logged ([The command line and
  the environment](configuration.md#the-command-line-and-the-environment)).

## Troubleshooting

### shelter doesn't start

It logs why as an error, and exits. `sudo shelter config-check` gives the
errors of the configuration and its files without a start ([Checking the
configuration](configuration.md#checking-the-configuration)).

| The log says | What to do |
| ------------ | ---------- |
| `reading /run/credentials/shelter.service/…: No such file or directory` | The configuration names a file that the unit doesn't load: add a `LoadCredential=` line in a drop-in ([Under systemd](configuration.md#under-systemd)). |
| `… permission denied for schema public` | The role of the URL doesn't own the database ([Preparing the database](install.md#preparing-the-database)). |
| `the database was migrated by a newer version of shelter: …` | Start the newer version again. An older one needs the database as it was before the upgrade ([Going back](upgrading.md#going-back)). |
| `the database is read-only and its schema is not up to date: …` | This version has migrations that the database can't take while it is read-only. Start it once the primary takes writes. |

### Clients

- **A push is refused**, which docker reports as access to the resource
  denied, or `unauthorized`: no namespace takes the name of the repository,
  or the principal has no grant in it that allows pushing. Even a global
  admin can't push to a name that no namespace takes.
- **`denied: the registry's storage refused the upload: it may be full`**:
  the bucket refused to take a blob, as some stores do when it is over its
  quota, and as S3 does when the access key may not write. The log says why
  the store refused, at `error`, in the `cause` of `the request failed`. The
  client has to push again once the bucket takes the blob.
- **`docker login` fails**: a user logs in with its email address as the
  name and an access token as the password, not the password of its
  account at the OIDC provider.
- **`429 Too Many Requests`**: an address or a name sent too many wrong
  credentials, or an address too many anonymous requests
  (`shelter_rate_limited_requests_total` says which). If every client gets
  it at once, shelter takes them all for the proxy:
  [`trusted_proxies`](configuration.md#trusted_proxies).
- **A large push fails with `413`** from the proxy: it limits the size of
  request bodies.
- **A client says it got an HTTP answer to an HTTPS request**: it reaches
  shelter without the TLS of the proxy.
- **Commands in the web UI name the wrong host**: they use the host of
  [`external_url`](configuration.md#external_url).
- **A change of access doesn't take effect**: clients hold their tokens for
  up to 5 minutes ([When a change takes
  effect](access.md#when-a-change-takes-effect)).
- **The web UI says that the registry is read-only for now**: the database
  in use refuses writes ([A read-only
  database](production.md#a-read-only-database)).

### Sign-in through the OIDC provider

A sign-in that fails sends the browser back to the sign-in page, which says
what went wrong. For these messages, the log says why:

| The page says | What to look for in the log |
| ------------- | -------------------------- |
| `The identity provider refused the sign-in.` | `the OIDC provider refused a sign-in`, at `info`. It has the `error` and the `description` that the provider gave, such as for a user that it denied, or a scope that it doesn't allow. |
| `The identity provider can't be reached or didn't answer as it should.` | `the OIDC provider didn't answer as it should`, at `warn`. Its `cause` says what failed: the connection, a wrong `issuer`, a wrong client secret, or an ID token for another client, or one signed with the client secret or with a key that the provider doesn't publish. Or the line of the row above, if the provider answered that it failed itself. |
| `The registry failed to sign you in.` | `the request failed`, at `error`, with its `cause`. |
