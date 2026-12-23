# Users, robots and permissions

Who may do what in a registry is data in its database, which admins edit
in the web UI or through the JSON API. The configuration names at most the
OIDC provider, the first admin and a file of robots.

## Principals

A principal is whoever a request comes from:

- A **user** is a person who signs in to the web UI through the OIDC
  provider. The first sign-in creates the user, named by its email
  address, and the name follows the address when it changes at the
  provider. To use the registry from a client, a user creates access
  tokens.
- A **robot** is a principal for a machine, such as a CI pipeline. A global
  admin creates it under Principals in the web UI, and then grants it what
  it needs under Grants on its page and creates an access token for it under
  Tokens.
- A **managed robot** comes from the principals file of the configuration,
  with a password hash ([Managed robots](#managed-robots)). It is for
  credentials that the tools that set up a host know anyway, and it is
  read-only in the web UI, except for its grants and its tokens.

A principal may be a **global admin**, who may do everything, or be
disabled, which takes away all that it may do and ends its sessions in the
web UI. A name has at most 255 characters, no colon and no control
character, and doesn't begin or end with a space.

A principal doesn't change or delete itself, so an admin can't take the
last admin from a registry by mistake.

## Signing in to the web UI

The web UI shows what is public without signing in, as an anonymous pull
gets it. A person signs in in one of three ways:

- through the OIDC provider, where there is one ([Single
  sign-on](#single-sign-on));
- with an access token, pasted into the sign-in page;
- with the name and the password of a managed robot.

A session lasts 7 days, and nothing extends it. Signing out, disabling the
principal, or deleting the access token that the session began with ends
it.

## Single sign-on

shelter signs users in through an OpenID Connect provider with the
authorization code flow and PKCE. Register the registry with the provider
as a confidential client (one with a secret) that:

- may send browsers back to `https://registry.example.com/auth/oidc/callback`,
  the URL of the registry with `/auth/oidc/callback` after it;
- asks for the scopes `openid` and `email`;
- authenticates with its secret, as Basic credentials
  (`client_secret_basic`), or in the form (`client_secret_post`) where the
  provider takes only that;
- gets ID tokens signed with a key that the provider publishes: with RSA
  (`RS256`, the default of most providers, `RS384`, `RS512`, `PS256`,
  `PS384`, `PS512`), with ECDSA (`ES256`, `ES384`, `ES512`) or with
  Ed25519 (`EdDSA`), not with the client secret (`HS256` and the like).

Then name the provider in the configuration, and put the client's
credentials in a file of their own:

```toml
[auth.oidc]
issuer = "https://auth.example.com"
credentials_file = "oidc-credentials.json"
bootstrap_admin = "admin@example.com"
```

```json
{ "client_id": "shelter", "client_secret": "the secret of the client" }
```

Under systemd, the credentials file needs a `LoadCredential=` line in a
drop-in ([Under systemd](configuration.md#under-systemd)). `issuer` is
spelled as the provider spells it, down to a slash at its end.

- shelter reads the discovery document of the provider when someone signs
  in, not when it starts, so the registry starts and serves pulls while the
  provider is away. It keeps the document, and the keys that the provider
  publishes at the `jwks_uri` that the document names, for an hour. An ID
  token signed with a key that shelter doesn't have yet, as after the
  provider rotated its keys, has it read the keys again, though not twice
  within 30 seconds.
- A user needs an email address. The provider names it in the ID token or
  in its answer to the userinfo endpoint. An account without one can't
  sign in, and neither can one whose address another principal has as its
  name: an admin deletes one of the two.
- shelter checks the signature of the ID token, and its issuer, audience,
  expiry and nonce. The answer of the userinfo endpoint isn't signed: an
  address that the provider names only there is as trustworthy as the
  connection that brought it, which an `https` issuer keeps private.
- A sign-in that fails sends the browser back to the sign-in page, which
  says what went wrong. The log has the reason
  ([Troubleshooting](monitoring.md#troubleshooting)).

The users of the provider don't need to be told to the registry first.
Each is a principal from its first sign-in, with no grants: what it may
pull is what is public, until an admin grants it more.

Deleting a user lasts until its next sign-in, which creates it again. To
keep a user out, disable it.

## The first admin

A new registry has no admin. The first one is either:

- **the user that `bootstrap_admin` names**, who becomes a global admin by
  signing in, if the provider says that the email address is verified. The
  setting applies at every sign-in: for as long as it names a user, that
  user gets the admin flag back the next time. Remove it once there is
  another admin, if the user is ever to lose the flag; or
- **a managed robot with the admin flag**, which signs in to the web UI
  with its name and its password.

A global admin then makes other principals global admins, under Settings on
their pages.

## Access tokens

An access token is how a user logs in to the registry from a client, and
how a robot logs in at all. It is `shelter_` followed by 43 characters,
so that secret scanners recognize a leaked one. It is shown once, when it is
created: copy it before you close the dialog that shows it.

- A user creates its own tokens under "Your tokens" in the web UI, with a
  name of its choice and a lifetime: 7, 30 or 90 days, a year or no expiry.
  A global admin creates the tokens of a robot under Tokens on the page of
  the robot, and may delete the token of anyone, but not create one in the
  name of a user.
- A client logs in with the name of the principal and the token as the
  password. The web UI shows the command:

  ```sh
  docker login registry.example.com --username admin@example.com
  ```

- A token signs in to the web UI too, and authenticates requests to the
  JSON API ([Automation](#automation)).
- The web UI shows when a token was last used, to the hour.

## Managed robots

The principals file holds robots with a name, a password hash and
optionally the admin flag:

```toml
[[robot]]
name = "ci"
password_hash = "$argon2id$v=19$m=19456,t=2,p=1$…"

[[robot]]
name = "admin"
password_hash = "$2y$12$…"
admin = true
```

- A hash is argon2id, in the format of a PHC string, or bcrypt, as an
  htpasswd file has it. So the users of an htpasswd file of another
  registry can carry over with their passwords. To hash a new password:

  ```sh
  htpasswd -nBC 12 ci
  printf '%s' 'the password' | argon2 "$(openssl rand -base64 12)" -id -t 2 -k 19456 -p 1 -e
  ```

- A password that matched its hash is taken for 5 minutes without hashing
  it again. Passwords are hashed a few at a time, as many as the machine
  has cores, and failed logins are limited ([Failed
  logins](#failed-logins)), so a burst of logins costs no more than that.
- shelter reads the file at the start and on a reload, and applies all of
  it at once. A file that can't be read or applied stops a start, and a
  reload that fails is logged and changes nothing.
- A robot that leaves the file stays, disabled, with its grants, and comes
  back when it returns to the file. Only a robot that has left the file
  may be deleted. Without a file, every managed robot is disabled.
- A name that a principal outside the file has already is an error, not a
  takeover of that principal.
- A password of the form of an access token is always taken for one, so a
  managed robot's password can't begin with `shelter_`.
- Every instance of a registry reads its own copy of the file, so they all
  need the same one. The hashes stay in memory and never reach the
  database.

## Namespaces

A namespace is a prefix of repository names, which ends in `/`, such as
`team/`, or the exact name of a repository, such as `tools`. The namespace
with the empty prefix is the root namespace, which takes every name.

- A repository belongs to the namespace with the longest prefix that its
  name begins with: with the namespaces `team/` and `team/web/`,
  `team/web/app` belongs to `team/web/`, and `team/api` to `team/`.
- A name that no namespace takes allows nothing, to a global admin too: a
  push to it is denied. A registry that doesn't need namespaces has the
  root namespace and nothing else.
- Creating a namespace moves the repositories that it takes into it, and
  deleting one moves them to the namespace that takes them then. From then
  on, the grants, the visibility and the retention rules of their new
  namespace count for them. A namespace can't be deleted while that would
  leave a repository without one.
- A namespace is **private** or **public**. Everyone may pull from a public
  namespace, anonymous clients included, and it shows in the web UI
  without signing in.

## Permissions

A grant gives a principal permissions in a namespace:

| Permission | What it allows                                                    |
| ---------- | ----------------------------------------------------------------- |
| `pull`     | reading manifests, blobs and the lists of tags and referrers      |
| `push`     | `pull`, pushing blobs, manifests and tags, and creating repositories |
| `delete`   | deleting manifests, tags and blobs                                |
| `admin`    | everything, and setting the visibility, the grants and the retention rules of the namespace |

- A grant keeps the fewest permissions that allow what it allows: one to
  pull and push is kept as `push`, and one with `admin` as `admin`. The
  web UI shows every permission that a grant allows.
- Only the grants of a repository's own namespace count for it. A grant in
  `team/` allows nothing in `team/web/app` once `team/web/` is a
  namespace.
- A global admin may do everything, whatever its grants are.

A grant shows in two places in the web UI: under Access on the page of its
namespace, and under Grants on the page of its principal. It can be added,
edited and removed in either.

Who manages what:

- A **global admin** creates and deletes namespaces, manages principals
  and their tokens, and does what the admin of every namespace does.
- The **admin of a namespace** sets its visibility, its grants and its
  retention rules, and sees the principals, to know whom to grant what. In
  the web UI, it sees the namespaces that it administers, and the grants
  of a principal in those namespaces alone.
- **Every principal** sees the namespaces that it has a grant in, its own
  grants and its own tokens.

## When a change takes effect

A client holds a token of the registry for 5 minutes, and the token holds
what the client was allowed when it got it. So a change of a grant or of
the visibility of a namespace, disabling a principal and deleting an
access token reach the registry within 5 minutes. Disabling a principal
ends its sessions and its use of the JSON API at once.

A change to the principals file takes effect when a reload reads it. The
sessions of a managed robot end when it leaves the file, and not when its
password changes there. `sudo shelter config-check` checks the file before a
reload ([Checking the
configuration](configuration.md#checking-the-configuration)).

## Clients

Every client of the registry logs in to `registry.example.com` with a name
and a token or a password, and pulls from a public namespace without
logging in:

```sh
docker login registry.example.com --username ci
podman login registry.example.com --username ci
helm registry login registry.example.com --username ci
oras login registry.example.com --username ci
```

In a CI pipeline, pass the token on standard input, such as with
`--password-stdin`, rather than on the command line. shelter implements
the Docker token authentication: a client gets a token from `/token` with
its credentials and sends that to the registry. Every common client does
that, and a client that sends its credentials straight to the registry is
refused.

## Failed logins

An address that sends wrong credentials 10 times in a minute gets `429`
for whatever it sends next with credentials, until the minute that began
with the first one is over. Wrong passwords for one name count too, from
every address: a name with 30 of them in a minute has every password
refused the same way. A wrong access token counts against its address
alone, so a name whose passwords are refused still logs in with a token.

- The instances of a registry count the failures together, in the
  database. While it is read-only or doesn't answer, each counts its own.
- A limit is lifted when its minute is over. Each instance also counts the
  failures that it sees in memory, so lifting a limit sooner takes both
  deleting the rows of the `login_failures` table and restarting the
  instances.
- Behind a reverse proxy, shelter has to know the address of the client,
  or every client counts as the proxy ([The address of a
  client](production.md#the-address-of-a-client)).

## Automation

The JSON API under `/api/v1` does all that the web UI does. A request
carries an access token as `Authorization: Bearer`, or the name and the
password of a managed robot as Basic credentials. Bodies are JSON, and
principals and namespaces are named by their ids, which `self` replaces
for the caller.

Create a namespace, a robot, a grant for it and a token:

```sh
api=https://registry.example.com/api/v1
auth="Authorization: Bearer $SHELTER_TOKEN"
curl -H "$auth" --json '{"prefix": "team/", "visibility": "private"}' $api/namespaces
curl -H "$auth" --json '{"name": "team-ci"}' $api/principals
curl -H "$auth" -X PUT --json '{"permissions": ["push"]}' $api/namespaces/2/grants/7
curl -H "$auth" --json '{"name": "pipeline", "expires_at": "2027-12-31T00:00:00Z"}' $api/principals/7/tokens
```

Each answers with what it created, its `id` included, and the last with
the token in `token`. An error is `{"error": "…"}`, with a status code
that says what kind it is: `404` for what doesn't exist or the caller may
not know of, `403` for what it may not do, and `409` for a change that the
state of the registry rules out, such as a name that is taken. The
[design](design.md#9-ui) lists every endpoint.
