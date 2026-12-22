# Monitoring

## Health

`/healthz` on the main listener answers `ok` for as long as shelter serves
requests, and is meant for the health checks of the reverse proxy. It says
nothing about the database or the object store. Every instance shares them,
so a proxy that took instances out for them would take them all out at
once, and a registry that could still serve pulls from a read-only database
would answer nothing. What shelter depends on shows in its metrics instead.
Health checks are neither logged nor counted.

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
- The time of a request is until the head of its answer. It includes the
  body of a request, such as the bytes of an upload, which mostly shows how
  fast the client sends, and not the body of an answer, such as a blob that
  is pulled.
- A job's metrics of its last pass are absent until it has one. The scrub
  runs an hour after the start, so an instance that restarts more often
  than that never reports one.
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

The queries write the label in quotes, so that its name can have dots,
which takes Prometheus 3 or later.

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
that the bucket refuses is answered with `403`, so that the client shows
why and doesn't try again: the alert on failing requests doesn't see it,
and the one on refused writes does.

## Logs

shelter logs to standard error, as lines for people to read:

```
2026-12-17T18:08:16.739262Z  INFO request{method=POST uri=/api/v1/namespaces version=HTTP/1.1 source=192.0.2.10}: shelter::server: finished processing request status=201 latency_ms=12.285
```

`--log-format json`, or `SHELTER_LOG_FORMAT=json` in the environment, logs
a JSON object on a line of its own for each event instead, for a log
pipeline. The fields of the event are at its top, and those of the request
that it belongs to under `span`:

```json
{"timestamp":"2026-12-17T18:08:16.739262Z","level":"INFO","message":"finished processing request","status":201,"latency_ms":12.285,"target":"shelter::server","span":{"method":"POST","source":"192.0.2.10","uri":"/api/v1/namespaces","version":"HTTP/1.1","name":"request"}}
```

Under systemd, standard error goes to the journal, and shelter gives each
entry the priority of its event: `err`, `warning` and `info` for the levels
`error`, `warn` and `info`, and `debug` for `debug` and `trace`. The journal
keeps the time and the priority of an entry itself, so a line of text has
neither a time nor a level there:

```
request{method=POST uri=/api/v1/namespaces version=HTTP/1.1 source=192.0.2.10}: shelter::server: finished processing request status=201 latency_ms=12.285
```

`journalctl` selects by the priority, such as the warnings and errors since
the host started:

```sh
journalctl -u shelter -b -p warning
```

An event of several lines, such as an error in the syntax of the
configuration, is an entry for each line, all with its priority. In the
JSON format, the message of an entry is the whole object as above, with its
`timestamp` and `level`.

- Each request is logged once its answer begins, at `info`, with its
  `status` and `latency_ms`. An answer with a status of 500 or above is
  also logged at `error`, as `response failed`. Both have the target
  `shelter::server`.
- `source` is the address of the client ([The address of a
  client](production.md#the-address-of-a-client)).
- `uri` has the whole query of a request, the code and the state that the
  OIDC provider sends a browser back with included.
- `RUST_LOG` in the environment sets what is logged, as a level and levels
  for modules: `RUST_LOG=debug`, or `RUST_LOG=info,shelter::server=warn`
  to leave out the line of each request.

## Troubleshooting

### shelter doesn't start

It logs why as an error, and exits. `sudo shelter config-check` gives the
errors of the configuration and its files without a start ([Checking the
configuration](configuration.md#checking-the-configuration)).

| The log says | What to do |
| ------------ | ---------- |
| `parsing /…/config.toml: …` | The configuration has a key that shelter doesn't know or a value that a setting doesn't take, which the message names. |
| `reading /run/credentials/shelter.service/…: No such file or directory` | The configuration names a file that the unit doesn't load: add a `LoadCredential=` line in a drop-in ([Under systemd](configuration.md#under-systemd)). |
| `… has fewer than 32 bytes` | A secret file is too short. |
| `connecting to the database: …` | The URL of the database, the network or the password. |
| `PostgreSQL 14.… is too old` | shelter needs PostgreSQL 15 or later. |
| `… permission denied for schema public` | The role of the URL doesn't own the database ([Preparing the database](install.md#preparing-the-database)). |
| `the database was migrated by a newer version of shelter` | Start the newer version, or restore the database from before it ([Upgrading](upgrading.md)). |
| `the database is read-only and its schema is not up to date` | The database is a standby, and this version has migrations that it can't apply there. Start it once the primary takes writes. |
| `proxy_protocol needs trusted_proxies` | `proxy_protocol = true` needs the addresses of the proxies. |

### Clients

- **A push is refused**, which docker reports as access to the resource
  denied, or `unauthorized`: no namespace takes the name of the repository,
  or the principal has no grant in it that allows pushing. Even a global
  admin can't push to a name that no namespace takes.
- **`denied: the registry's storage refused the upload: it may be full`**:
  the bucket refused to take a blob with `403 Forbidden`, as some stores do
  when the bucket is over its quota, and as S3 does when the access key may
  not write. The log says why the store refused, at `error`, in the `cause`
  of `the request failed`. The upload is gone, and the client has to push
  again once the bucket takes it. A store may close the connection on a
  large blob before shelter has read its answer. shelter then tries again,
  for some seconds, and when the last try finds the connection broken too,
  starts a multipart upload to find out whether the store refuses writes.
  The store's log shows that upload, refused, or started and aborted at
  once. A store that can't be reached or doesn't answer in time is not
  asked.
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

A sign-in that fails sends the browser back to `/sign-in` with a code in
`error`, and the page says what went wrong in words of its own. The log
says why: `a sign-in through the OIDC provider failed`, at `info`, with the
`code` and a `reason`; `the OIDC provider refused a sign-in`, with the
provider's `error` and `description`; or `the OIDC provider didn't answer
as it should`, at `warn`, with the `cause`.

| Code | What went wrong |
| ---- | --------------- |
| `no-provider` | The configuration names no OIDC provider. |
| `expired` | The sign-in began in another browser, or more than 10 minutes ago. |
| `mismatch` | The provider answered for another sign-in than this one. |
| `refused` | The provider refused the sign-in, as its `error` and `description` in the log say: a user it denied, or a scope it doesn't allow. |
| `provider` | The provider couldn't be reached, or its answer couldn't be used: a wrong `issuer`, a wrong client secret, an ID token for another client, or one signed with the client secret or with a key that the provider doesn't publish. |
| `no-email` | The provider names no email address for the account. |
| `disabled` | The user is disabled in the registry. |
| `name-taken` | Another principal has the email address of the account as its name. |
| `not-a-name` | The email address can't be the name of a principal. |
| `read-only` | The database is read-only, and no session can begin. |
| `failed` | shelter itself failed, as the log says at `error`. |
